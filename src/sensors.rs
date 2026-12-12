use crate::config::SensorsConfig;
use libloading::{Library, Symbol};
use std::collections::VecDeque;
use std::ffi::CString;
use std::fs;
use std::os::raw::{c_int, c_uint, c_ulonglong, c_void};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct SensorSnapshot {
    pub cpu_pct: f32,
    pub cpu_temp: Option<f32>,
    pub cpu_ccd_temps: [Option<f32>; 2],
    pub cpu_freq_ghz: f32,
    pub cpu_power_w: Option<f32>,
    pub cpu_fan_rpm: Option<u32>,
    pub cpu_fan_pct: Option<f32>,
    pub pump_rpm: Option<u32>,
    pub pump_pct: Option<f32>,
    pub vrm_fan_rpm: Option<u32>,
    pub vrm_fan_pct: Option<f32>,
    pub case_fan_rpm: Option<u32>,
    pub case_fan_pct: Option<f32>,
    pub vrm_temp: Option<f32>,
    pub cpu_cores: [f32; 32],

    pub gpu_pct: f32,
    pub gpu_temp: Option<f32>,
    pub gpu_power_w: Option<f32>,
    pub gpu_fan_pct: Option<u32>,
    pub gpu_vram_used_gb: f32,
    pub gpu_vram_total_gb: f32,
    pub gpu_vram_pct: f32,

    pub mem_used_gb: f32,
    pub mem_total_gb: f32,
    pub mem_pct: f32,
    pub mem_temps: Vec<f32>,

    pub net_rx_bps: f32,
    pub net_tx_bps: f32,

    pub disk_used_gb: f32,
    pub disk_total_gb: f32,
    pub disk_pct: f32,
    pub disk_read_mbs: f32,
    pub disk_write_mbs: f32,
    pub drive_temps: Vec<f32>,

    pub hist_cpu: VecDeque<f32>,
    pub hist_gpu: VecDeque<f32>,
    pub hist_mem: VecDeque<f32>,
    pub hist_net_rx: VecDeque<f32>,
    pub hist_net_tx: VecDeque<f32>,
    pub hist_disk_r: VecDeque<f32>,
    pub hist_disk_w: VecDeque<f32>,
}

impl SensorSnapshot {
    pub fn new(history_size: usize) -> Self {
        let mut s = Self {
            cpu_pct: 0.0,
            cpu_temp: None,
            cpu_ccd_temps: [None, None],
            cpu_freq_ghz: 0.0,
            cpu_power_w: None,
            cpu_fan_rpm: None,
            cpu_fan_pct: None,
            pump_rpm: None,
            pump_pct: None,
            vrm_fan_rpm: None,
            vrm_fan_pct: None,
            case_fan_rpm: None,
            case_fan_pct: None,
            vrm_temp: None,
            cpu_cores: [0.0; 32],
            gpu_pct: 0.0,
            gpu_temp: None,
            gpu_power_w: None,
            gpu_fan_pct: None,
            gpu_vram_used_gb: 0.0,
            gpu_vram_total_gb: 0.0,
            gpu_vram_pct: 0.0,
            mem_used_gb: 0.0,
            mem_total_gb: 0.0,
            mem_pct: 0.0,
            mem_temps: Vec::new(),
            net_rx_bps: 0.0,
            net_tx_bps: 0.0,
            disk_used_gb: 0.0,
            disk_total_gb: 0.0,
            disk_pct: 0.0,
            disk_read_mbs: 0.0,
            disk_write_mbs: 0.0,
            drive_temps: Vec::new(),
            hist_cpu: VecDeque::with_capacity(history_size),
            hist_gpu: VecDeque::with_capacity(history_size),
            hist_mem: VecDeque::with_capacity(history_size),
            hist_net_rx: VecDeque::with_capacity(history_size),
            hist_net_tx: VecDeque::with_capacity(history_size),
            hist_disk_r: VecDeque::with_capacity(history_size),
            hist_disk_w: VecDeque::with_capacity(history_size),
        };
        for _ in 0..history_size {
            s.hist_cpu.push_back(f32::NAN);
            s.hist_gpu.push_back(f32::NAN);
            s.hist_mem.push_back(f32::NAN);
            s.hist_net_rx.push_back(f32::NAN);
            s.hist_net_tx.push_back(f32::NAN);
            s.hist_disk_r.push_back(f32::NAN);
            s.hist_disk_w.push_back(f32::NAN);
        }
        s
    }

    pub fn push_history(&mut self) {
        push_ring(&mut self.hist_cpu, self.cpu_pct);
        push_ring(&mut self.hist_gpu, self.gpu_pct);
        push_ring(&mut self.hist_mem, self.mem_pct);
        push_ring(&mut self.hist_net_rx, self.net_rx_bps);
        push_ring(&mut self.hist_net_tx, self.net_tx_bps);
        push_ring(&mut self.hist_disk_r, self.disk_read_mbs);
        push_ring(&mut self.hist_disk_w, self.disk_write_mbs);
    }
}

fn push_ring(q: &mut VecDeque<f32>, v: f32) {
    if !q.is_empty() {
        q.pop_front();
    }
    q.push_back(v);
}

// --- Dynamic NVML wrapper (zero C headers required) ---

#[repr(C)]
struct NvmlUtilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
struct NvmlMemory {
    total: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

type NvmlDevice = *mut c_void;
type FnInit = unsafe extern "C" fn() -> c_int;
type FnShutdown = unsafe extern "C" fn() -> c_int;
type FnGetHandle = unsafe extern "C" fn(c_uint, *mut NvmlDevice) -> c_int;
type FnGetUtil = unsafe extern "C" fn(NvmlDevice, *mut NvmlUtilization) -> c_int;
type FnGetTemp = unsafe extern "C" fn(NvmlDevice, c_uint, *mut c_uint) -> c_int;
type FnGetPower = unsafe extern "C" fn(NvmlDevice, *mut c_uint) -> c_int;
type FnGetFan = unsafe extern "C" fn(NvmlDevice, *mut c_uint) -> c_int;
type FnGetMem = unsafe extern "C" fn(NvmlDevice, *mut NvmlMemory) -> c_int;

struct Nvml {
    _lib: Library,
    dev: NvmlDevice,
    fn_shutdown: FnShutdown,
    fn_util: FnGetUtil,
    fn_temp: FnGetTemp,
    fn_power: FnGetPower,
    fn_fan: Option<FnGetFan>,
    fn_mem: FnGetMem,
}

impl Nvml {
    fn open() -> Option<Self> {
        unsafe {
            let lib = Library::new("libnvidia-ml.so.1")
                .or_else(|_| Library::new("libnvidia-ml.so"))
                .ok()?;
            let fn_init: Symbol<FnInit> = lib.get(b"nvmlInit_v2\0").ok()?;
            if fn_init() != 0 {
                return None;
            }
            let fn_shutdown: FnShutdown = *lib.get::<FnShutdown>(b"nvmlShutdown\0").ok()?;
            let fn_handle: Symbol<FnGetHandle> = lib.get(b"nvmlDeviceGetHandleByIndex_v2\0").ok()?;
            let mut dev: NvmlDevice = std::ptr::null_mut();
            if fn_handle(0, &mut dev) != 0 || dev.is_null() {
                fn_shutdown();
                return None;
            }
            let fn_util: FnGetUtil = *lib.get::<FnGetUtil>(b"nvmlDeviceGetUtilizationRates\0").ok()?;
            let fn_temp: FnGetTemp = *lib.get::<FnGetTemp>(b"nvmlDeviceGetTemperature\0").ok()?;
            let fn_power: FnGetPower = *lib.get::<FnGetPower>(b"nvmlDeviceGetPowerUsage\0").ok()?;
            let fn_fan: Option<FnGetFan> = lib
                .get::<FnGetFan>(b"nvmlDeviceGetFanSpeed\0")
                .ok()
                .map(|s| *s);
            let fn_mem: FnGetMem = *lib.get::<FnGetMem>(b"nvmlDeviceGetMemoryInfo\0").ok()?;
            Some(Self {
                _lib: lib,
                dev,
                fn_shutdown,
                fn_util,
                fn_temp,
                fn_power,
                fn_fan,
                fn_mem,
            })
        }
    }

    fn poll(&self, snap: &mut SensorSnapshot) {
        unsafe {
            let mut u = NvmlUtilization { gpu: 0, memory: 0 };
            if (self.fn_util)(self.dev, &mut u) == 0 {
                snap.gpu_pct = (u.gpu as f32).clamp(0.0, 100.0);
            }
            let mut t: c_uint = 0;
            if (self.fn_temp)(self.dev, 0, &mut t) == 0 {
                snap.gpu_temp = Some(t as f32);
            }
            let mut mw: c_uint = 0;
            if (self.fn_power)(self.dev, &mut mw) == 0 {
                snap.gpu_power_w = Some(mw as f32 / 1000.0);
            }
            if let Some(fn_fan) = self.fn_fan {
                let mut fan: c_uint = 0;
                if fn_fan(self.dev, &mut fan) == 0 {
                    snap.gpu_fan_pct = Some(fan);
                }
            }
            let mut m = NvmlMemory {
                total: 0,
                free: 0,
                used: 0,
            };
            if (self.fn_mem)(self.dev, &mut m) == 0 && m.total > 0 {
                snap.gpu_vram_used_gb = m.used as f32 / 1_073_741_824.0;
                snap.gpu_vram_total_gb = m.total as f32 / 1_073_741_824.0;
                snap.gpu_vram_pct = (m.used as f64 / m.total as f64 * 100.0) as f32;
            }
        }
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            (self.fn_shutdown)();
        }
    }
}

#[derive(Default, Clone, Copy)]
struct CpuTicks {
    active: u64,
    total: u64,
}

struct FanChannel {
    rpm_path: PathBuf,
    pwm_path: Option<PathBuf>,
    fallback_max_rpm: f32,
}

impl FanChannel {
    fn new(rpm_path: PathBuf, fallback_max_rpm: f32) -> Self {
        let pwm_path = find_pwm_for_fan(&rpm_path);
        Self {
            rpm_path,
            pwm_path,
            fallback_max_rpm,
        }
    }

    fn read(&self) -> (Option<u32>, Option<f32>) {
        let rpm = read_u64(&self.rpm_path).map(|v| v as u32);
        let pct = match rpm {
            Some(0) => Some(0.0),
            _ => {
                if let Some(pwm_raw) = self.pwm_path.as_deref().and_then(read_u64) {
                    Some((pwm_raw.min(255) as f32 / 255.0) * 100.0)
                } else {
                    rpm.map(|r| (r as f32 / self.fallback_max_rpm * 100.0).clamp(0.0, 100.0))
                }
            }
        };
        (rpm, pct)
    }
}

pub struct SensorPoller {
    cfg: SensorsConfig,
    nvml: Option<Nvml>,

    cpu_temp_path: Option<PathBuf>,
    cpu_ccd_paths: [Option<PathBuf>; 2],
    cpu_power_path: Option<PathBuf>,
    cpu_fan: Option<FanChannel>,
    pump_fan: Option<FanChannel>,
    vrm_fan: Option<FanChannel>,
    case_fans: Vec<FanChannel>,
    vrm_temp_path: Option<PathBuf>,
    mem_temp_paths: Vec<PathBuf>,
    drive_temp_paths: Vec<PathBuf>,
    cpufreq_paths: Vec<PathBuf>,

    prev_total: CpuTicks,
    prev_cores: [CpuTicks; 32],
    cpu_primed: bool,

    prev_net_rx: u64,
    prev_net_tx: u64,
    prev_net_ts: Option<Instant>,

    prev_disk_r_sec: u64,
    prev_disk_w_sec: u64,
    prev_disk_ts: Option<Instant>,

    last_med_poll: Option<Instant>,
    last_slow_poll: Option<Instant>,
    last_hist_push: Option<Instant>,
    stat_buf: String,
    mem_buf: String,
    net_buf: String,
    disk_buf: String,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct PollFlags {
    pub fast: bool,
    pub med: bool,
    pub slow: bool,
    pub history: bool,
}

impl SensorPoller {
    pub fn new(cfg: SensorsConfig) -> Self {
        let nvml = Nvml::open();
        let cpu_temp_path = find_hwmon_file(&["k10temp", "zenpower", "coretemp"], "temp1_input");
        let cpu_ccd_paths = [
            find_hwmon_file(&["k10temp"], "temp3_input"),
            find_hwmon_file(&["k10temp"], "temp4_input"),
        ];
        let cpu_power_path = find_hwmon_file(&["amdgpu"], "power1_input");
        let cpu_fan = find_hwmon_channel(&cfg.cpu_fan, "fan").map(|p| FanChannel::new(p, 2000.0));
        let pump_fan = find_hwmon_channel(&cfg.pump_fan, "fan").map(|p| FanChannel::new(p, 3000.0));
        let vrm_fan = find_hwmon_channel(&cfg.vrm_fan, "fan").map(|p| FanChannel::new(p, 3000.0));
        let case_fans: Vec<FanChannel> = cfg
            .case_fans
            .iter()
            .filter_map(|s| find_hwmon_channel(s, "fan"))
            .map(|p| FanChannel::new(p, 1800.0))
            .collect();
        let vrm_temp_path = find_hwmon_channel(&cfg.vrm_temp, "temp");
        let mem_temp_paths = find_all_hwmon_files("spd5118", "temp1_input");
        let drive_temp_paths = find_nvme_temp_paths();
        let cpufreq_paths = find_cpufreq_paths();

        Self {
            cfg,
            nvml,
            cpu_temp_path,
            cpu_ccd_paths,
            cpu_power_path,
            cpu_fan,
            pump_fan,
            vrm_fan,
            case_fans,
            vrm_temp_path,
            mem_temp_paths,
            drive_temp_paths,
            cpufreq_paths,
            prev_total: CpuTicks::default(),
            prev_cores: [CpuTicks::default(); 32],
            cpu_primed: false,
            prev_net_rx: 0,
            prev_net_tx: 0,
            prev_net_ts: None,
            prev_disk_r_sec: 0,
            prev_disk_w_sec: 0,
            prev_disk_ts: None,
            last_med_poll: None,
            last_slow_poll: None,
            last_hist_push: None,
            stat_buf: String::with_capacity(8192),
            mem_buf: String::with_capacity(4096),
            net_buf: String::with_capacity(2048),
            disk_buf: String::with_capacity(4096),
        }
    }

    pub fn poll(&mut self, snap: &mut SensorSnapshot) -> PollFlags {
        let now = Instant::now();
        let mut flags = PollFlags {
            fast: true,
            med: false,
            slow: false,
            history: false,
        };
        self.poll_cpu(snap);
        if let Some(ref nvml) = self.nvml {
            nvml.poll(snap);
        }
        self.poll_net(snap, now);
        self.poll_disk_io(snap, now);

        // Medium-rate sensors at ~1 Hz (avoids opening 32 cpufreq sysfs files every 250 ms)
        if self.last_med_poll.map_or(true, |t| now.duration_since(t).as_secs_f32() >= 0.95) {
            self.poll_cpu_freq(snap);
            self.poll_hwmon(snap);
            self.poll_mem(snap);
            self.last_med_poll = Some(now);
            flags.med = true;
        }

        // Disk capacity only needs ~3 s polling
        if self.last_slow_poll.map_or(true, |t| now.duration_since(t).as_secs_f32() >= 2.9) {
            self.poll_disk_usage(snap);
            self.last_slow_poll = Some(now);
            flags.slow = true;
        }

        // Push sparkline history at configured interval (default 250 ms = 4 Hz)
        let hist_thresh_s = (self.cfg.history_push_ms as f32 / 1000.0) * 0.90;
        if self.last_hist_push.map_or(true, |t| now.duration_since(t).as_secs_f32() >= hist_thresh_s) {
            if self.cpu_primed {
                snap.push_history();
                flags.history = true;
            }
            self.last_hist_push = Some(now);
        }
        flags
    }

    fn poll_cpu(&mut self, snap: &mut SensorSnapshot) {
        use std::io::Read;
        self.stat_buf.clear();
        let Ok(mut f) = fs::File::open("/proc/stat") else {
            return;
        };
        if f.read_to_string(&mut self.stat_buf).is_err() {
            return;
        }
        for line in self.stat_buf.lines() {
            if !line.starts_with("cpu") {
                break;
            }
            let mut it = line.split_whitespace();
            let Some(label) = it.next() else { continue };
            let mut nums = [0u64; 8];
            for slot in &mut nums {
                *slot = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            }
            // user, nice, system, idle, iowait, irq, softirq, steal
            let idle = nums[3] + nums[4];
            let active = nums[0] + nums[1] + nums[2] + nums[5] + nums[6] + nums[7];
            let cur = CpuTicks {
                active,
                total: active + idle,
            };

            if label == "cpu" {
                if self.cpu_primed {
                    let dt = cur.total.saturating_sub(self.prev_total.total);
                    let da = cur.active.saturating_sub(self.prev_total.active);
                    if dt > 0 {
                        snap.cpu_pct = ((da as f64 / dt as f64) * 100.0) as f32;
                    }
                }
                self.prev_total = cur;
            } else if let Ok(idx) = label[3..].parse::<usize>() {
                if idx < 32 {
                    if self.cpu_primed {
                        let dt = cur.total.saturating_sub(self.prev_cores[idx].total);
                        let da = cur.active.saturating_sub(self.prev_cores[idx].active);
                        if dt > 0 {
                            snap.cpu_cores[idx] = ((da as f64 / dt as f64) * 100.0) as f32;
                        }
                    }
                    self.prev_cores[idx] = cur;
                }
            }
        }
        self.cpu_primed = true;
    }

    fn poll_cpu_freq(&self, snap: &mut SensorSnapshot) {
        if !self.cpufreq_paths.is_empty() {
            let mut sum_khz: u64 = 0;
            let mut count: u64 = 0;
            for p in &self.cpufreq_paths {
                if let Some(v) = read_u64(p) {
                    sum_khz += v;
                    count += 1;
                }
            }
            if count > 0 {
                snap.cpu_freq_ghz = (sum_khz as f64 / count as f64 / 1_000_000.0) as f32;
                return;
            }
        }
        if let Ok(text) = fs::read_to_string("/proc/cpuinfo") {
            let mut sum = 0.0f64;
            let mut count = 0u64;
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("cpu MHz") {
                    if let Some((_, val)) = rest.split_once(':') {
                        if let Ok(mhz) = val.trim().parse::<f64>() {
                            sum += mhz;
                            count += 1;
                        }
                    }
                }
            }
            if count > 0 {
                snap.cpu_freq_ghz = (sum / count as f64 / 1000.0) as f32;
            }
        }
    }

    fn poll_hwmon(&self, snap: &mut SensorSnapshot) {
        if let Some(ref p) = self.cpu_temp_path {
            snap.cpu_temp = read_u64(p).map(|v| v as f32 / 1000.0);
        }
        for i in 0..2 {
            if let Some(ref p) = self.cpu_ccd_paths[i] {
                snap.cpu_ccd_temps[i] = read_u64(p).map(|v| v as f32 / 1000.0);
            }
        }
        if let Some(ref p) = self.cpu_power_path {
            snap.cpu_power_w = read_u64(p).map(|raw| {
                if raw > 1_000_000 {
                    raw as f32 / 1_000_000.0
                } else {
                    raw as f32 / 1000.0
                }
            });
        }
        if let Some(ref ch) = self.cpu_fan {
            let (rpm, pct) = ch.read();
            snap.cpu_fan_rpm = rpm;
            snap.cpu_fan_pct = pct;
        }
        if let Some(ref ch) = self.pump_fan {
            let (rpm, pct) = ch.read();
            snap.pump_rpm = rpm;
            snap.pump_pct = pct;
        }
        if let Some(ref ch) = self.vrm_fan {
            let (rpm, pct) = ch.read();
            snap.vrm_fan_rpm = rpm;
            snap.vrm_fan_pct = pct;
        }
        if !self.case_fans.is_empty() {
            let mut rpm_sum = 0u64;
            let mut rpm_count = 0u64;
            let mut pct_sum = 0.0f32;
            let mut pct_count = 0u32;
            for ch in &self.case_fans {
                let (rpm, pct) = ch.read();
                if let Some(v) = rpm {
                    if v > 0 {
                        rpm_sum += v as u64;
                        rpm_count += 1;
                        if let Some(p) = pct {
                            pct_sum += p;
                            pct_count += 1;
                        }
                    }
                }
            }
            snap.case_fan_rpm = if rpm_count > 0 {
                Some((rpm_sum / rpm_count) as u32)
            } else {
                Some(0)
            };
            snap.case_fan_pct = if pct_count > 0 {
                Some(pct_sum / pct_count as f32)
            } else {
                Some(0.0)
            };
        }
        if let Some(ref p) = self.vrm_temp_path {
            snap.vrm_temp = read_u64(p).map(|v| v as f32 / 1000.0);
        }
        if !self.mem_temp_paths.is_empty() {
            snap.mem_temps.clear();
            for p in &self.mem_temp_paths {
                if let Some(v) = read_u64(p) {
                    snap.mem_temps.push(v as f32 / 1000.0);
                }
            }
        }
        if !self.drive_temp_paths.is_empty() {
            snap.drive_temps.clear();
            for p in &self.drive_temp_paths {
                if let Some(v) = read_u64(p) {
                    snap.drive_temps.push(v as f32 / 1000.0);
                }
            }
        }
    }

    fn poll_mem(&mut self, snap: &mut SensorSnapshot) {
        use std::io::Read;
        self.mem_buf.clear();
        let Ok(mut f) = fs::File::open("/proc/meminfo") else {
            return;
        };
        if f.read_to_string(&mut self.mem_buf).is_err() {
            return;
        }
        let mut total_kb = 0u64;
        let mut avail_kb = 0u64;
        for line in self.mem_buf.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                avail_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
                break;
            }
        }
        if total_kb > 0 {
            let used_kb = total_kb.saturating_sub(avail_kb);
            snap.mem_total_gb = total_kb as f32 / 1_048_576.0;
            snap.mem_used_gb = used_kb as f32 / 1_048_576.0;
            snap.mem_pct = (used_kb as f64 / total_kb as f64 * 100.0) as f32;
        }
    }

    fn poll_net(&mut self, snap: &mut SensorSnapshot, now: Instant) {
        use std::io::Read;
        if self.cfg.eth_interface.is_empty() {
            return;
        }
        self.net_buf.clear();
        let Ok(mut f) = fs::File::open("/proc/net/dev") else {
            return;
        };
        if f.read_to_string(&mut self.net_buf).is_err() {
            return;
        }
        for line in self.net_buf.lines().skip(2) {
            let Some((iface, rest)) = line.split_once(':') else {
                continue;
            };
            if iface.trim() != self.cfg.eth_interface {
                continue;
            }
            let mut cols = rest.split_whitespace();
            let rx: u64 = cols.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            // tx_bytes is column index 8 (0-based after ':')
            let tx: u64 = cols.nth(7).and_then(|s| s.parse().ok()).unwrap_or(0);
            if let Some(prev_ts) = self.prev_net_ts {
                let dt = now.duration_since(prev_ts).as_secs_f64();
                if dt > 0.05 {
                    snap.net_rx_bps = (rx.saturating_sub(self.prev_net_rx) as f64 / dt) as f32;
                    snap.net_tx_bps = (tx.saturating_sub(self.prev_net_tx) as f64 / dt) as f32;
                }
            }
            self.prev_net_rx = rx;
            self.prev_net_tx = tx;
            self.prev_net_ts = Some(now);
            break;
        }
    }

    fn poll_disk_usage(&self, snap: &mut SensorSnapshot) {
        let Ok(cpath) = CString::new(self.cfg.disk_mount.as_str()) else {
            return;
        };
        unsafe {
            let mut st: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(cpath.as_ptr(), &mut st) == 0 && st.f_blocks > 0 {
                let bs = st.f_frsize as f64;
                let total = st.f_blocks as f64 * bs;
                let free = st.f_bfree as f64 * bs;
                let avail = st.f_bavail as f64 * bs;
                let used = total - free;
                snap.disk_total_gb = (total / 1_000_000_000.0) as f32;
                snap.disk_used_gb = (used / 1_000_000_000.0) as f32;
                let denom = used + avail;
                if denom > 0.0 {
                    snap.disk_pct = (used / denom * 100.0) as f32;
                }
            }
        }
    }

    fn poll_disk_io(&mut self, snap: &mut SensorSnapshot, now: Instant) {
        use std::io::Read;
        self.disk_buf.clear();
        let Ok(mut f) = fs::File::open("/proc/diskstats") else {
            return;
        };
        if f.read_to_string(&mut self.disk_buf).is_err() {
            return;
        }
        let mut r_sec = 0u64;
        let mut w_sec = 0u64;
        for line in self.disk_buf.lines() {
            let mut it = line.split_whitespace();
            let _maj = it.next();
            let _min = it.next();
            let Some(name) = it.next() else { continue };
            if !is_physical_whole_disk(name) {
                continue;
            }
            // fields after name: 0=reads, 1=merged, 2=sectors_read, 3=ms_read, 4=writes, 5=merged, 6=sectors_written
            let sr = it.nth(2).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let sw = it.nth(3).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            r_sec += sr;
            w_sec += sw;
        }
        if let Some(prev_ts) = self.prev_disk_ts {
            let dt = now.duration_since(prev_ts).as_secs_f64();
            if dt > 0.05 {
                snap.disk_read_mbs =
                    (r_sec.saturating_sub(self.prev_disk_r_sec) as f64 * 512.0 / dt / 1_048_576.0) as f32;
                snap.disk_write_mbs =
                    (w_sec.saturating_sub(self.prev_disk_w_sec) as f64 * 512.0 / dt / 1_048_576.0) as f32;
            }
        }
        self.prev_disk_r_sec = r_sec;
        self.prev_disk_w_sec = w_sec;
        self.prev_disk_ts = Some(now);
    }
}

/// Match whole physical disks only (excludes dm-*, zram*, loop*, and partitions like nvme1n1p3 / sda1).
fn is_physical_whole_disk(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix("nvme") {
        // nvme<digits>n<digits> with no trailing 'p<digits>'
        let Some((ctrl, ns)) = rest.split_once('n') else {
            return false;
        };
        return !ctrl.is_empty()
            && ctrl.bytes().all(|b| b.is_ascii_digit())
            && !ns.is_empty()
            && ns.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(rest) = name.strip_prefix("mmcblk") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    for prefix in ["sd", "hd", "vd", "xvd"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase());
        }
    }
    false
}

fn read_u64(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse::<u64>().ok()
}

fn find_cpufreq_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/devices/system/cpu/cpufreq") else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path().join("scaling_cur_freq");
        if p.exists() {
            out.push(p);
        }
    }
    out
}

fn find_hwmon_file(chips: &[&str], filename: &str) -> Option<PathBuf> {
    let entries = fs::read_dir("/sys/class/hwmon").ok()?;
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for chip_want in chips {
        for dir in &dirs {
            let Ok(name) = fs::read_to_string(dir.join("name")) else {
                continue;
            };
            if name.trim() == *chip_want {
                let candidate = dir.join(filename);
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn find_all_hwmon_files(chip_want: &str, filename: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return out;
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        let Ok(name) = fs::read_to_string(dir.join("name")) else {
            continue;
        };
        if name.trim() == chip_want {
            let candidate = dir.join(filename);
            if candidate.exists() {
                out.push(candidate);
            }
        }
    }
    out
}

/// Discover NVMe Composite temp inputs ordered by controller name (nvme0, nvme1, ...).
fn find_nvme_temp_paths() -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for dir in entries.flatten().map(|e| e.path()) {
        let Ok(name) = fs::read_to_string(dir.join("name")) else {
            continue;
        };
        if name.trim() != "nvme" {
            continue;
        }
        let candidate = dir.join("temp1_input");
        if !candidate.exists() {
            continue;
        }
        // Sort by nvme controller directory name (e.g. "nvme0", "nvme1") so nvme0 is always first
        let key = fs::read_link(dir.join("device"))
            .ok()
            .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| dir.to_string_lossy().into_owned());
        found.push((key, candidate));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found.into_iter().map(|(_, p)| p).collect()
}

fn find_pwm_for_fan(fan_input: &Path) -> Option<PathBuf> {
    let fname = fan_input.file_name()?.to_str()?;
    let idx = fname.strip_prefix("fan")?.strip_suffix("_input")?;
    let pwm = fan_input.parent()?.join(format!("pwm{idx}"));
    if pwm.exists() {
        Some(pwm)
    } else {
        None
    }
}

fn find_hwmon_channel(spec: &str, prefix: &str) -> Option<PathBuf> {
    if spec.is_empty() {
        return None;
    }
    let (want_chip, want_chan) = spec.split_once('/').map_or((None, None), |(c, f)| (Some(c), Some(f)));
    let entries = fs::read_dir("/sys/class/hwmon").ok()?;
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        let Ok(chip) = fs::read_to_string(dir.join("name")) else {
            continue;
        };
        let chip = chip.trim();
        if let Some(wc) = want_chip {
            if chip != wc {
                continue;
            }
        }
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        let mut inputs: Vec<PathBuf> = files
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.starts_with(prefix) && n.ends_with("_input"))
            })
            .collect();
        inputs.sort();
        for inp in inputs {
            let fname = inp.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let base = fname.trim_end_matches("_input");
            let label = fs::read_to_string(dir.join(format!("{base}_label")))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| base.to_string());
            if let Some(wf) = want_chan {
                if label == wf || base == wf {
                    return Some(inp);
                }
            } else if prefix == "fan"
                && (label.to_ascii_lowercase().contains("cpu")
                    || label.to_ascii_lowercase().contains("proc"))
            {
                return Some(inp);
            }
        }
    }
    None
}
