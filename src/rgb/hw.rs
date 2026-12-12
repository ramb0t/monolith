//! Direct Linux hidraw + i2c-dev drivers for lumen's RGB hardware.
//!
//! 1. Gigabyte B850M AORUS PRO WIFI7 (ITE IT5711, USB 048d:5711, HID usage page 0xFF89 / report 0xCC)
//! 2. 2× ENE SMBus DDR5 DRAM sticks (0x71, 0x73 on SMBus PIIX4 adapter port 0 at 0b00)
//!
//! Wire protocols match OpenRGB commit 74cbdcc:
//! - GigabyteRGBFusion2USBController.{h,cpp} + GigabyteFusion2USB_Devices.cpp
//! - ENESMBusController.{h,cpp} + ENESMBusInterface_i2c_smbus.cpp

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::thread;
use std::time::Duration;

pub type Rgb = [u8; 3];

// ---------------------------------------------------------------------------
// Linux hidraw & i2c-dev ioctl constants (x86_64)
// ---------------------------------------------------------------------------

const FUSION2_REPORT_ID: u8 = 0xCC;
const FUSION2_BUF_SIZE: usize = 64;

const HIDIOCSFEATURE_64: libc::Ioctl =
    ((3u64 << 30) | ((FUSION2_BUF_SIZE as u64) << 16) | ((b'H' as u64) << 8) | 0x06) as libc::Ioctl;
const HIDIOCGFEATURE_64: libc::Ioctl =
    ((3u64 << 30) | ((FUSION2_BUF_SIZE as u64) << 16) | ((b'H' as u64) << 8) | 0x07) as libc::Ioctl;

const HDR_D_LED1_ARGB: u8 = 0x58;
const HDR_D_LED2_ARGB: u8 = 0x59;
const HDR_D_LED3_ARGB: u8 = 0x62;

// b860_wifi7_layout single-LED indices (0-based LED1..LED11)
const LED_ACCENT: u8 = 2; // LED3
const LED_12V: u8 = 4;    // LED5
const LED_LOGO: u8 = 9;   // LED10

const I2C_SLAVE: libc::Ioctl = 0x0703 as libc::Ioctl;
const I2C_SMBUS: libc::Ioctl = 0x0720 as libc::Ioctl;
const I2C_SMBUS_READ: u8 = 1;
const I2C_SMBUS_WRITE: u8 = 0;
const I2C_SMBUS_BYTE_DATA: u32 = 2;
const I2C_SMBUS_WORD_DATA: u32 = 3;
const I2C_SMBUS_BLOCK_DATA: u32 = 5;

const ENE_REG_DEVICE_NAME: u16 = 0x1000;
const ENE_REG_MICRON_CHECK: u16 = 0x1030;
const ENE_REG_CONFIG_TABLE: u16 = 0x1C00;
const ENE_REG_COLORS_DIRECT: u16 = 0x8000;
const ENE_REG_DIRECT: u16 = 0x8020;
const ENE_REG_APPLY: u16 = 0x80A0;
const ENE_REG_COLORS_DIRECT_V2: u16 = 0x8100;

#[repr(C)]
union SmbusData {
    byte: u8,
    word: u16,
    block: [u8; 34],
}

#[repr(C)]
struct SmbusIoctl {
    read_write: u8,
    command: u8,
    size: u32,
    data: *mut SmbusData,
}

fn open_rw(path: &Path) -> Result<libc::c_int, String> {
    let cpath = CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(format!(
            "open({}) failed: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(fd)
}

fn led_count_enum(c: usize) -> u8 {
    match c {
        0..=32 => 0,
        33..=64 => 1,
        65..=256 => 2,
        257..=512 => 3,
        _ => 4,
    }
}

fn decode_cal_offsets(val: u32) -> [usize; 3] {
    let default = [1, 0, 2]; // GRB
    if val == 0 {
        return default;
    }
    let bo_b = (val & 0xFF) as usize;
    let bo_g = ((val >> 8) & 0xFF) as usize;
    let bo_r = ((val >> 16) & 0xFF) as usize;
    if bo_r < 3 && bo_g < 3 && bo_b < 3 && bo_r != bo_g && bo_r != bo_b && bo_g != bo_b {
        [bo_r, bo_g, bo_b]
    } else {
        default
    }
}

// ---------------------------------------------------------------------------
// Gigabyte IT5711 (B850M AORUS PRO WIFI7)
// ---------------------------------------------------------------------------

pub struct It5711 {
    fd: libc::c_int,
    pub path: String,
    pub fw_ver: String,
    pub dled_counts: [usize; 3],
    cal_offsets: [[usize; 3]; 4],
    last_strips: [Vec<Rgb>; 3],
    last_singles: [Option<Rgb>; 3], // Accent, Logo, 12V
}

impl Drop for It5711 {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe { libc::close(self.fd) };
            self.fd = -1;
        }
    }
}

impl It5711 {
    pub fn find_device() -> Option<String> {
        let mut entries: Vec<_> = fs::read_dir("/sys/class/hidraw")
            .ok()?
            .filter_map(|e| e.ok())
            .collect();
        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let p = entry.path();
            let uevent = match fs::read_to_string(p.join("device/uevent")) {
                Ok(s) => s,
                Err(_) => continue,
            };
            if !uevent.to_ascii_uppercase().contains("0000048D:00005711") {
                continue;
            }
            let rdesc = match fs::read(p.join("device/report_descriptor")) {
                Ok(b) => b,
                Err(_) => continue,
            };
            // Usage Page 0xFF89 (06 89 ff) + Report ID 0xCC (85 cc)
            let has_up = rdesc.windows(3).any(|w| w == [0x06, 0x89, 0xFF]);
            let has_rid = rdesc.windows(2).any(|w| w == [0x85, 0xCC]);
            if has_up && has_rid {
                if let Some(name) = entry.file_name().to_str() {
                    return Some(format!("/dev/{name}"));
                }
            }
        }
        None
    }

    fn send_feature(&self, buf: &mut [u8; FUSION2_BUF_SIZE]) -> Result<(), String> {
        let rc = unsafe { libc::ioctl(self.fd, HIDIOCSFEATURE_64, buf.as_mut_ptr()) };
        if rc < 0 {
            return Err(format!(
                "HIDIOCSFEATURE failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    fn get_feature(&self) -> Result<[u8; FUSION2_BUF_SIZE], String> {
        let mut buf = [0u8; FUSION2_BUF_SIZE];
        buf[0] = FUSION2_REPORT_ID;
        let rc = unsafe { libc::ioctl(self.fd, HIDIOCGFEATURE_64, buf.as_mut_ptr()) };
        if rc < 0 {
            return Err(format!(
                "HIDIOCGFEATURE failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(buf)
    }

    fn send_cc(&self, a: u8, b: u8, c: u8) -> Result<(), String> {
        let mut buf = [0u8; FUSION2_BUF_SIZE];
        buf[0] = FUSION2_REPORT_ID;
        buf[1] = a;
        buf[2] = b;
        buf[3] = c;
        self.send_feature(&mut buf)
    }

    pub fn open(dled1: usize, dled2: usize, dled3: usize) -> Result<Self, String> {
        let dev_path = Self::find_device().ok_or_else(|| "IT5711 (048d:5711) not found".to_string())?;
        let fd = open_rw(Path::new(&dev_path))?;

        let mut dev = Self {
            fd,
            path: dev_path,
            fw_ver: String::new(),
            dled_counts: [dled1, dled2, dled3],
            cal_offsets: [[1, 0, 2]; 4],
            last_strips: [Vec::new(), Vec::new(), Vec::new()],
            last_singles: [None; 3],
        };

        // Read hardware info (0x60) & IT5711 calibration (0x61)
        dev.send_cc(0x60, 0x00, 0x00)?;
        let rep = dev.get_feature()?;
        let fw = u32::from_le_bytes([rep[4], rep[5], rep[6], rep[7]]);
        dev.fw_ver = format!(
            "{}.{}.{}.{}",
            fw & 0xFF,
            (fw >> 8) & 0xFF,
            (fw >> 16) & 0xFF,
            (fw >> 24) & 0xFF
        );
        let support_cmd_flag = rep[11];
        let cal0 = u32::from_le_bytes([rep[44], rep[45], rep[46], rep[47]]);
        let cal1 = u32::from_le_bytes([rep[48], rep[49], rep[50], rep[51]]);

        dev.send_cc(0x61, 0x00, 0x00)?;
        let rep2 = dev.get_feature()?;
        let cal2 = u32::from_le_bytes([rep2[4], rep2[5], rep2[6], rep2[7]]);
        let cal3 = u32::from_le_bytes([rep2[8], rep2[9], rep2[10], rep2[11]]);

        dev.cal_offsets = [
            decode_cal_offsets(cal0),
            decode_cal_offsets(cal1),
            decode_cal_offsets(cal2),
            decode_cal_offsets(cal3),
        ];

        // Match OpenRGB constructor + SetupZones
        if support_cmd_flag >= 0x02 {
            dev.send_cc(0x48, 0x00, 0x00)?; // EnableLampArray(false)
        }
        for reg in 0x20..=0x27 {
            dev.send_cc(reg, 0x00, 0x00)?;
        }
        for reg in 0x90..=0x92 {
            dev.send_cc(reg, 0x00, 0x00)?;
        }
        dev.send_cc(0x28, 0xFF, 0x07)?; // ApplyEffect(fast_apply=true)
        dev.send_cc(0x31, 0x00, 0x00)?; // EnableBeat(false)

        let e0 = led_count_enum(dled1);
        let e1 = led_count_enum(dled2);
        let e2 = led_count_enum(dled3);
        let e3 = led_count_enum(0);
        dev.send_cc(0x34, (e1 << 4) | e0, (e3 << 4) | e2)?;

        // Disable built-in strip effects so direct ARGB packets take over
        dev.send_cc(0x32, 0x01 | 0x02 | 0x08 | 0x10, 0x00)?;
        thread::sleep(Duration::from_millis(50));

        eprintln!(
            "monolith-rgb: opened IT5711 at {} (fw {}, dled=[{},{},{}])",
            dev.path, dev.fw_ver, dled1, dled2, dled3
        );
        Ok(dev)
    }

    pub fn invalidate_cache(&mut self) {
        for s in &mut self.last_strips {
            s.clear();
        }
        self.last_singles = [None; 3];
    }

    fn write_strip(&mut self, strip_idx: usize, hdr_argb: u8, colors: &[Rgb]) -> Result<(), String> {
        if colors.is_empty() || self.last_strips[strip_idx].as_slice() == colors {
            return Ok(());
        }
        let [bo_r, bo_g, bo_b] = self.cal_offsets[strip_idx];
        let mut idx = 0usize;
        while idx < colors.len() {
            let chunk = (colors.len() - idx).min(19);
            let mut buf = [0u8; FUSION2_BUF_SIZE];
            buf[0] = FUSION2_REPORT_ID;
            buf[1] = hdr_argb;
            let boff = (idx * 3) as u16;
            buf[2..4].copy_from_slice(&boff.to_le_bytes());
            buf[4] = (chunk * 3) as u8;
            for i in 0..chunk {
                let [r, g, b] = colors[idx + i];
                let off = 5 + i * 3;
                buf[off + bo_r] = r;
                buf[off + bo_g] = g;
                buf[off + bo_b] = b;
            }
            self.send_feature(&mut buf)?;
            idx += chunk;
        }
        self.last_strips[strip_idx].clear();
        self.last_strips[strip_idx].extend_from_slice(colors);
        Ok(())
    }

    fn write_single(&mut self, slot: usize, led_idx: u8, color: Rgb) -> Result<u32, String> {
        if let Some(prev) = self.last_singles[slot] {
            if prev == color {
                return Ok(0);
            }
            // Ignore tiny 1-3 LSB jitter on onboard single LEDs so we don't trigger
            // IT5711 0xCC 0x28 ApplyEffect unnecessarily (which can briefly glitch ARGB strips).
            // Always apply transitions to/from pure black immediately.
            let is_black_edge = color == [0, 0, 0] || prev == [0, 0, 0];
            let max_diff = prev[0].abs_diff(color[0])
                .max(prev[1].abs_diff(color[1]))
                .max(prev[2].abs_diff(color[2]));
            if !is_black_edge && max_diff < 4 {
                return Ok(0);
            }
        }
        let [r, g, b] = color;
        let mut buf = [0u8; FUSION2_BUF_SIZE];
        buf[0] = FUSION2_REPORT_ID;
        buf[1] = if led_idx < 8 {
            0x20 + led_idx
        } else {
            0x90 + (led_idx - 8)
        };
        let zone0: u32 = 1u32 << led_idx;
        buf[2..6].copy_from_slice(&zone0.to_le_bytes());
        buf[11] = 1;   // EFFECT_STATIC
        buf[12] = 255; // max_brightness
        let c0: u32 = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        buf[14..18].copy_from_slice(&c0.to_le_bytes());
        self.send_feature(&mut buf)?;
        self.last_singles[slot] = Some(color);
        Ok(zone0)
    }

    pub fn update(
        &mut self,
        dled1: &[Rgb],
        dled2: &[Rgb],
        dled3: &[Rgb],
        accent: Rgb,
        logo: Rgb,
        rgb12v: Rgb,
    ) -> Result<(), String> {
        self.write_strip(0, HDR_D_LED1_ARGB, dled1)?;
        self.write_strip(1, HDR_D_LED2_ARGB, dled2)?;
        self.write_strip(2, HDR_D_LED3_ARGB, dled3)?;

        let mut mask = 0u32;
        mask |= self.write_single(0, LED_ACCENT, accent)?;
        mask |= self.write_single(1, LED_LOGO, logo)?;
        mask |= self.write_single(2, LED_12V, rgb12v)?;

        if mask != 0 {
            let mut buf = [0u8; FUSION2_BUF_SIZE];
            buf[0] = FUSION2_REPORT_ID;
            buf[1] = 0x28;
            buf[2..6].copy_from_slice(&mask.to_le_bytes());
            self.send_feature(&mut buf)?;
        }
        Ok(())
    }

    pub fn blackout(&mut self) -> Result<(), String> {
        let z1 = vec![[0u8; 3]; self.dled_counts[0]];
        let z2 = vec![[0u8; 3]; self.dled_counts[1]];
        let z3 = vec![[0u8; 3]; self.dled_counts[2]];
        self.invalidate_cache();
        self.update(&z1, &z2, &z3, [0, 0, 0], [0, 0, 0], [0, 0, 0])
    }
}

// ---------------------------------------------------------------------------
// ENE SMBus DDR5 DRAM (0x71 / 0x73 on SMBus PIIX4 port 0)
// ---------------------------------------------------------------------------

pub struct EneDram {
    fd: libc::c_int,
    pub bus_path: String,
    pub addr: u8,
    pub version: String,
    pub led_count: usize,
    direct_reg: u16,
    last_leds: Vec<Rgb>,
}

impl Drop for EneDram {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe { libc::close(self.fd) };
            self.fd = -1;
        }
    }
}

impl EneDram {
    pub fn find_bus(adapter_name: &str) -> Option<String> {
        let mut entries: Vec<_> = fs::read_dir("/sys/bus/i2c/devices")
            .ok()?
            .filter_map(|e| e.ok())
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let fname = entry.file_name();
            let s = match fname.to_str() {
                Some(s) if s.starts_with("i2c-") && s[4..].chars().all(|c| c.is_ascii_digit()) => s,
                _ => continue,
            };
            if let Ok(name) = fs::read_to_string(entry.path().join("name")) {
                if name.trim() == adapter_name {
                    return Some(format!("/dev/{s}"));
                }
            }
        }
        None
    }

    fn smbus(&self, rw: u8, cmd: u8, size: u32, data: &mut SmbusData) -> Result<(), String> {
        let mut req = SmbusIoctl {
            read_write: rw,
            command: cmd,
            size,
            data: data as *mut SmbusData,
        };
        let rc = unsafe { libc::ioctl(self.fd, I2C_SMBUS, &mut req) };
        if rc < 0 {
            return Err(format!(
                "I2C_SMBUS({} 0x{:02x}) failed: {}",
                self.bus_path,
                self.addr,
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    fn select_reg(&self, reg: u16) -> Result<(), String> {
        let mut d = SmbusData {
            word: reg.swap_bytes(),
        };
        self.smbus(I2C_SMBUS_WRITE, 0x00, I2C_SMBUS_WORD_DATA, &mut d)
    }

    fn reg_read(&self, reg: u16) -> Result<u8, String> {
        self.select_reg(reg)?;
        let mut d = SmbusData { byte: 0 };
        self.smbus(I2C_SMBUS_READ, 0x81, I2C_SMBUS_BYTE_DATA, &mut d)?;
        Ok(unsafe { d.byte })
    }

    fn reg_write(&self, reg: u16, val: u8) -> Result<(), String> {
        self.select_reg(reg)?;
        let mut d = SmbusData { byte: val };
        self.smbus(I2C_SMBUS_WRITE, 0x01, I2C_SMBUS_BYTE_DATA, &mut d)
    }

    fn reg_write_block(&self, reg: u16, payload: &[u8]) -> Result<(), String> {
        self.select_reg(reg)?;
        let mut d = SmbusData { block: [0u8; 34] };
        unsafe {
            d.block[0] = payload.len() as u8;
            d.block[1..1 + payload.len()].copy_from_slice(payload);
        }
        self.smbus(I2C_SMBUS_WRITE, 0x03, I2C_SMBUS_BLOCK_DATA, &mut d)
    }

    pub fn open(bus_path: &str, addr: u8) -> Result<Self, String> {
        let fd = open_rw(Path::new(bus_path))?;
        let rc = unsafe { libc::ioctl(fd, I2C_SLAVE, addr as libc::c_ulong) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(format!("I2C_SLAVE({bus_path}, 0x{addr:02x}) failed: {err}"));
        }

        let mut dev = Self {
            fd,
            bus_path: bus_path.to_string(),
            addr,
            version: String::new(),
            led_count: 0,
            direct_reg: ENE_REG_COLORS_DIRECT,
            last_leds: Vec::new(),
        };

        // Safety check: confirm ENE signature before writing a single byte.
        // Retry up to 3 times with a short settle pause in case SMBus was momentarily
        // busy (e.g. right after blackout/restart or concurrent spd5118 thermal read).
        let mut ver = String::new();
        let mut verified = false;
        for attempt in 0..3 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(30));
            }
            let mut raw = [0u8; 16];
            let mut ok = true;
            for (i, b) in raw.iter_mut().enumerate() {
                match dev.reg_read(ENE_REG_DEVICE_NAME + i as u16) {
                    Ok(v) => *b = v,
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            let nul = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
            ver = String::from_utf8_lossy(&raw[..nul]).trim().to_string();
            if ["AUDA0-", "AUMA0-", "DIMM_LED-", "LED-"]
                .iter()
                .any(|p| ver.starts_with(p))
            {
                verified = true;
                break;
            }
        }
        if !verified {
            return Err(format!(
                "refusing non-ENE device at {bus_path} 0x{addr:02x} (got {ver:?})"
            ));
        }

        let mut micron = [0u8; 6];
        for (i, b) in micron.iter_mut().enumerate() {
            *b = dev.reg_read(ENE_REG_MICRON_CHECK + i as u16)?;
        }
        if &micron == b"Micron" {
            return Err(format!("skipping Micron device at {bus_path} 0x{addr:02x}"));
        }

        let led_cnt = dev.reg_read(ENE_REG_CONFIG_TABLE + 0x02)? as usize;
        if !(1..=16).contains(&led_cnt) {
            return Err(format!(
                "unexpected ENE LED count {led_cnt} at {bus_path} 0x{addr:02x}"
            ));
        }

        let is_v2 = matches!(
            ver.as_str(),
            "AUDA0-E6K5-0101"
                | "AUMA0-E6K5-0104"
                | "AUMA0-E6K5-0105"
                | "AUMA0-E6K5-0106"
                | "AUMA0-E6K5-0107"
        );
        dev.version = ver;
        dev.led_count = led_cnt;
        dev.direct_reg = if is_v2 {
            ENE_REG_COLORS_DIRECT_V2
        } else {
            ENE_REG_COLORS_DIRECT
        };

        // Enter Direct mode
        dev.reg_write(ENE_REG_DIRECT, 0x01)?;
        dev.reg_write(ENE_REG_APPLY, 0x01)?;

        eprintln!(
            "monolith-rgb: opened ENE DRAM '{}' at {} 0x{:02x} ({} LEDs, direct=0x{:04x})",
            dev.version, dev.bus_path, dev.addr, dev.led_count, dev.direct_reg
        );
        Ok(dev)
    }

    pub fn invalidate_cache(&mut self) {
        self.last_leds.clear();
    }

    pub fn update(&mut self, colors: &[Rgb]) -> Result<(), String> {
        let n = self.led_count.min(colors.len());
        if self.last_leds.len() != n {
            self.last_leds.clear();
        }
        // Coalesce contiguous dirty LEDs into single SMBus block writes (up to 10 LEDs = 30 B <= 32 B max)
        let mut i = 0usize;
        let mut payload = [0u8; 30];
        while i < n {
            if self.last_leds.get(i) == Some(&colors[i]) {
                i += 1;
                continue;
            }
            let start = i;
            let mut len = 0usize;
            while i < n && len + 3 <= payload.len() && self.last_leds.get(i) != Some(&colors[i]) {
                let c = colors[i];
                // ENE DRAM wire order is (R, B, G)
                payload[len] = c[0];
                payload[len + 1] = c[2];
                payload[len + 2] = c[1];
                len += 3;
                i += 1;
            }
            self.reg_write_block(self.direct_reg + (3 * start) as u16, &payload[..len])?;
        }
        self.last_leds.clear();
        self.last_leds.extend_from_slice(&colors[..n]);
        Ok(())
    }

    pub fn blackout(&mut self) -> Result<(), String> {
        let zeros = vec![[0u8; 3]; self.led_count];
        self.invalidate_cache();
        self.update(&zeros)
    }
}

// ---------------------------------------------------------------------------
// Hardware bundle
// ---------------------------------------------------------------------------

pub struct Hardware {
    pub drams: Vec<EneDram>,
    pub mb: Option<It5711>,
}

impl Hardware {
    pub fn open(smbus_adapter: &str, dram_addrs: &[u8], dled1: usize, dled2: usize, dled3: usize) -> Self {
        let mut drams = Vec::new();
        if let Some(bus) = EneDram::find_bus(smbus_adapter) {
            for &addr in dram_addrs {
                match EneDram::open(&bus, addr) {
                    Ok(d) => drams.push(d),
                    Err(e) => eprintln!("monolith-rgb: {e}"),
                }
            }
        } else {
            eprintln!("monolith-rgb: SMBus adapter '{smbus_adapter}' not found");
        }

        let mb = match It5711::open(dled1, dled2, dled3) {
            Ok(m) => Some(m),
            Err(e) => {
                eprintln!("monolith-rgb: {e}");
                None
            }
        };

        Self { drams, mb }
    }

    pub fn reopen_drams(&mut self, smbus_adapter: &str, dram_addrs: &[u8]) {
        self.drams.clear();
        if let Some(bus) = EneDram::find_bus(smbus_adapter) {
            for &addr in dram_addrs {
                match EneDram::open(&bus, addr) {
                    Ok(d) => self.drams.push(d),
                    Err(e) => eprintln!("monolith-rgb: {e}"),
                }
            }
        }
    }

    pub fn reopen_mb(&mut self, dled1: usize, dled2: usize, dled3: usize) {
        self.mb = None;
        match It5711::open(dled1, dled2, dled3) {
            Ok(m) => self.mb = Some(m),
            Err(e) => eprintln!("monolith-rgb: {e}"),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.drams.is_empty() && self.mb.is_none()
    }

    pub fn blackout(&mut self) {
        for d in &mut self.drams {
            let _ = d.blackout();
        }
        if let Some(mb) = &mut self.mb {
            let _ = mb.blackout();
        }
    }

    pub fn describe(&self) -> Vec<String> {
        let mut out = Vec::new();
        for d in &self.drams {
            out.push(format!("ENE DRAM 0x{:02x} ({} LEDs)", d.addr, d.led_count));
        }
        if let Some(mb) = &self.mb {
            let total: usize = mb.dled_counts.iter().sum::<usize>() + 3;
            out.push(format!("B850M AORUS PRO WIFI7 ({total} LEDs)"));
        }
        out
    }
}
