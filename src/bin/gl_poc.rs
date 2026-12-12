//! Hardware-accelerated DRM + GBM + EGL + OpenGL ES 2.0 PoC on the AMD Radeon 610M iGPU.
//!
//! Renders full-screen 60 FPS GPU shaders (domain-warped aurora backdrop, glass cards,
//! SDF neon-bloom circular gauges, glowing live oscilloscope waveform, and reactive
//! 32-core heatmap) directly to HDMI-A-3 without touching KWin or the RTX 3060.
//!
//! Usage:
//!   systemctl --user stop monolith
//!   ./target/release/gl_poc [SECONDS]      # default 20s (0 = run until Ctrl-C)
//!   systemctl --user start monolith

use drm::control::{
    connector, framebuffer, Device as ControlDevice, Event, ModeTypeFlags, PageFlipFlags,
};
use drm::Device;
use libloading::{Library, Symbol};
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_uint, c_void, CString};
use std::fs::{self, File, OpenOptions};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static RUNNING: AtomicBool = AtomicBool::new(true);

extern "C" fn handle_signal(_: c_int) {
    RUNNING.store(false, Ordering::SeqCst);
}

struct Card(File);
impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl Device for Card {}
impl ControlDevice for Card {}

// --- Minimal DRM_IOCTL_MODE_ADDFB for GBM BOs ---
#[repr(C)]
struct DrmModeFbCmd {
    fb_id: u32,
    width: u32,
    height: u32,
    pitch: u32,
    bpp: u32,
    depth: u32,
    handle: u32,
}
// _IOWR('d', 0xAE, struct drm_mode_fb_cmd) on x86_64
const DRM_IOCTL_MODE_ADDFB: libc::Ioctl = 0xC01C_64AE_u32 as libc::Ioctl;

// --- GBM / EGL / GLES2 FFI constants & signatures ---
const GBM_FORMAT_XRGB8888: u32 = 0x3432_5258; // 'XR24'
const GBM_BO_USE_SCANOUT: u32 = 1 << 0;
const GBM_BO_USE_RENDERING: u32 = 1 << 2;

const EGL_PLATFORM_GBM_KHR: u32 = 0x31D7;
const EGL_OPENGL_ES_API: u32 = 0x30A0;
const EGL_SURFACE_TYPE: i32 = 0x3033;
const EGL_WINDOW_BIT: i32 = 0x0004;
const EGL_RENDERABLE_TYPE: i32 = 0x3040;
const EGL_OPENGL_ES2_BIT: i32 = 0x0004;
const EGL_RED_SIZE: i32 = 0x3024;
const EGL_GREEN_SIZE: i32 = 0x3023;
const EGL_BLUE_SIZE: i32 = 0x3022;
const EGL_NATIVE_VISUAL_ID: i32 = 0x302E;
const EGL_CONTEXT_CLIENT_VERSION: i32 = 0x3098;
const EGL_NONE: i32 = 0x3038;

const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_TRIANGLES: u32 = 0x0004;

#[repr(C)]
union GbmBoHandle {
    ptr: *mut c_void,
    u32_: u32,
    u64_: u64,
}

const VERT_SRC: &str = r#"
attribute vec2 a_pos;
varying vec2 v_uv;
void main() {
    // 180-degree rotation for inverted portrait mount (done at zero cost in vertex shader)
    vec2 p = a_pos;
    v_uv = vec2(1.0 - (p.x * 0.5 + 0.5), 1.0 - (p.y * 0.5 + 0.5));
    gl_Position = vec4(p, 0.0, 1.0);
}
"#;

const FRAG_SRC: &str = r#"
precision highp float;
varying vec2 v_uv;

uniform float u_time;
uniform vec2  u_res;
uniform float u_cpu;
uniform float u_gpu;
uniform float u_mem;
uniform float u_bright;
uniform float u_cores[32];
uniform float u_wave[64];

// Fast smooth 2D hash / value noise for atmospheric aurora backdrop
float hash(vec2 p) {
    p = fract(p * vec2(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

float noise(vec2 p) {
    vec2 i = floor(p);
    vec2 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    float a = hash(i);
    float b = hash(i + vec2(1.0, 0.0));
    float c = hash(i + vec2(0.0, 1.0));
    float d = hash(i + vec2(1.0, 1.0));
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

float fbm(vec2 p) {
    float v = 0.0;
    float a = 0.5;
    mat2 rot = mat2(0.8, 0.6, -0.6, 0.8);
    for (int i = 0; i < 4; i++) {
        v += a * noise(p);
        p = rot * p * 2.02;
        a *= 0.5;
    }
    return v;
}

float sdRoundedBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

// Glowing swept arc gauge SDF centered at `c`
vec3 drawGauge(vec2 px, vec2 c, float radius, float thick, float val, vec3 accent, float pulse) {
    vec2 d = px - c;
    float r = length(d);
    float ang = atan(d.y, d.x); // -pi..pi, 0 = right, +pi/2 = down
    // Map 270-degree sweep starting from bottom-left (135 deg) clockwise to bottom-right (45 deg)
    float a = mod(ang - 2.3561945 + 6.2831853, 6.2831853);
    float sweep = 4.712389; // 270 deg
    float in_track = step(a, sweep);
    float frac = clamp(val, 0.01, 1.0) * sweep;

    float ring_d = abs(r - radius) - thick * 0.5;
    float track_mask = smoothstep(1.5, -1.0, ring_d) * in_track;

    // Active arc with soft rounded tip glow
    float arc_mask = smoothstep(1.5, -1.0, ring_d) * smoothstep(frac + 0.04, frac - 0.02, a) * in_track;
    float glow = exp(-max(ring_d, 0.0) * 0.14) * smoothstep(frac + 0.12, frac - 0.06, a) * in_track;

    // Glowing tip orb
    float tip_a = 2.3561945 + frac;
    vec2 tip_p = c + vec2(cos(tip_a), sin(tip_a)) * radius;
    float tip_d = length(px - tip_p);
    float tip_glow = exp(-tip_d * 0.18) * (0.85 + 0.15 * pulse);

    // Subtle concentric inner radar ring
    float inner_d = abs(r - (radius - 28.0)) - 0.7;
    float inner_ring = smoothstep(1.2, 0.0, inner_d) * 0.18;

    vec3 col = vec3(0.05, 0.11, 0.10) * track_mask;
    col += accent * arc_mask * 1.15;
    col += accent * glow * 0.42;
    col += mix(accent, vec3(1.0), 0.55) * tip_glow * 0.9;
    col += accent * inner_ring;
    return col;
}

void main() {
    vec2 px = vec2(v_uv.x * u_res.x, (1.0 - v_uv.y) * u_res.y);
    float t = u_time;

    // 1. Live atmospheric domain-warped obsidian/teal aurora backdrop
    vec2 np = vec2(px.x / u_res.x * 2.2, px.y / u_res.y * 5.0);
    float speed = 0.16 + 0.35 * max(u_cpu, u_gpu);
    vec2 q = vec2(fbm(np + vec2(t * speed * 0.4, -t * speed * 0.25)),
                  fbm(np + vec2(5.2, 1.3) + vec2(-t * speed * 0.3, t * speed * 0.35)));
    float aur = fbm(np + 2.4 * q + vec2(0.0, -t * speed * 0.2));
    float energy = 0.45 + 0.55 * max(u_cpu, u_gpu);

    vec3 teal = vec3(0.18, 0.83, 0.69);
    vec3 cyan = vec3(0.24, 0.92, 0.88);
    vec3 amber = vec3(0.95, 0.68, 0.24);
    vec3 col = vec3(0.014, 0.022, 0.024);
    col += teal * pow(aur, 2.3) * 0.26 * energy;
    col += cyan * pow(max(0.0, aur - 0.45), 2.0) * 0.30 * energy;

    // Subtle moving vertical light ribbon
    float rib = exp(-abs(px.x - u_res.x * (0.5 + 0.28 * sin(t * 0.45 + px.y * 0.002))) * 0.012);
    col += teal * rib * 0.09;

    // 2. Frosted glassmorphism cards with crisp glowing rims
    float card_d = 1e6;
    card_d = min(card_d, sdRoundedBox(px - vec2(240.0, 290.0),  vec2(226.0, 250.0), 18.0)); // CPU gauge + cores
    card_d = min(card_d, sdRoundedBox(px - vec2(240.0, 760.0),  vec2(226.0, 195.0), 18.0)); // GPU gauge
    card_d = min(card_d, sdRoundedBox(px - vec2(240.0, 1185.0), vec2(226.0, 205.0), 18.0)); // Glowing oscilloscope
    card_d = min(card_d, sdRoundedBox(px - vec2(240.0, 1650.0), vec2(226.0, 235.0), 18.0)); // 32-core live matrix

    float in_card = smoothstep(1.0, -1.0, card_d);
    float rim = exp(-abs(card_d) * 0.65);
    float rim_glow = exp(-abs(card_d) * 0.14) * 0.16;
    // Frosted glass darken + inner top specular sheen
    col = mix(col, col * 0.42 + vec3(0.015, 0.032, 0.030), in_card * 0.82);
    col += teal * rim * 0.45 + cyan * rim_glow;

    // 3. Glowing neon arc gauges (CPU top card, GPU second card)
    float pulse = 0.5 + 0.5 * sin(t * 3.2);
    vec3 cpu_tint = mix(teal, amber, smoothstep(0.65, 0.95, u_cpu));
    vec3 gpu_tint = mix(cyan, amber, smoothstep(0.65, 0.95, u_gpu));
    col += drawGauge(px, vec2(240.0, 275.0), 135.0, 16.0, u_cpu, cpu_tint, pulse);
    col += drawGauge(px, vec2(240.0, 755.0), 120.0, 15.0, u_gpu, gpu_tint, pulse);

    // Subtle animated MEM ring inside CPU gauge
    col += drawGauge(px, vec2(240.0, 275.0), 92.0, 7.0, u_mem, vec3(0.14, 0.58, 0.52), pulse);

    // 4. 60 FPS GPU-bloomed oscilloscope waveform (card 3: y=1010..1360)
    if (px.x >= 28.0 && px.x <= 452.0 && px.y >= 1010.0 && px.y <= 1360.0) {
        float gx = (px.x - 28.0) / 424.0;
        float gy = (1350.0 - px.y) / 320.0; // 0 bottom .. 1 top

        // Subtle oscilloscope grid
        float grid_x = smoothstep(0.96, 1.0, cos(gx * 8.0 * 6.2831853));
        float grid_y = smoothstep(0.96, 1.0, cos(gy * 4.0 * 6.2831853));
        col += teal * max(grid_x, grid_y) * 0.06;

        // Interpolate live history wave + smooth 60 FPS animated harmonic carrier
        float fi = clamp(gx * 63.0, 0.0, 62.999);
        int idx = int(fi);
        float frac = fract(fi);
        float w0 = u_wave[idx];
        float w1 = u_wave[idx + 1];
        float y_live = mix(w0, w1, frac);
        // Subtle secondary harmonic wave so 60 FPS motion is unmistakably visible even at idle
        float y_harm = 0.14 + 0.08 * sin(gx * 10.0 - t * 3.8) * (0.5 + 0.5 * sin(gx * 3.14159))
                     + 0.05 * cos(gx * 21.0 + t * 2.4);
        float y_sig = clamp(max(y_live, y_harm), 0.03, 0.96);

        float dist = abs(gy - y_sig) * 320.0;
        // Core neon beam + wide optical bloom
        float core = exp(-dist * 0.65);
        float bloom = exp(-dist * 0.09) * 0.45;
        // Translucent area fill below curve
        float fill = smoothstep(y_sig + 0.01, y_sig - 0.01, gy) * (0.28 * pow(max(gy / max(y_sig, 0.01), 0.0), 1.6));
        col += teal * fill + teal * bloom + mix(teal, vec3(1.0), 0.65) * core;
    }

    // 5. 32-core glowing 4x8 CCD matrix (card 4: y=1445..1855)
    if (px.x >= 26.0 && px.x <= 454.0 && px.y >= 1455.0 && px.y <= 1845.0) {
        vec2 gp = px - vec2(26.0, 1455.0);
        float cw = 428.0 / 8.0;
        float ch = 390.0 / 4.0;
        int col_i = int(clamp(floor(gp.x / cw), 0.0, 7.0));
        int row_i = int(clamp(floor(gp.y / ch), 0.0, 3.0));
        int core_idx = row_i * 8 + col_i;
        float load = clamp(u_cores[core_idx], 0.0, 1.0);

        vec2 cell_center = vec2((float(col_i) + 0.5) * cw, (float(row_i) + 0.5) * ch);
        vec2 lp = gp - cell_center;
        float box_d = sdRoundedBox(lp, vec2(cw * 0.41, ch * 0.37), 7.0);
        float in_box = smoothstep(1.0, -1.0, box_d);

        // Vertical fill height inside each cell + glow
        float cell_y = clamp((ch * 0.37 - lp.y) / (ch * 0.74), 0.0, 1.0);
        float fill_m = smoothstep(load + 0.04, load - 0.02, cell_y) * in_box;
        vec3 c_col = mix(teal, amber, smoothstep(0.6, 0.95, load));
        float cell_glow = exp(-max(box_d, 0.0) * 0.18) * load * 0.45;

        col += vec3(0.03, 0.07, 0.07) * in_box;
        col += c_col * fill_m * (0.55 + 0.65 * cell_y);
        col += c_col * cell_glow;
    }

    // Subtle CRT/glass vignette + software brightness
    vec2 vc = v_uv - 0.5;
    col *= 1.0 - dot(vc, vc) * 0.25;
    col *= u_bright;
    gl_FragColor = vec4(clamp(col, 0.0, 1.0), 1.0);
}
"#;

#[derive(Default, Clone, Copy)]
struct CpuTicks {
    active: u64,
    total: u64,
}

struct QuickSensors {
    prev_tot: CpuTicks,
    prev_cores: [CpuTicks; 32],
    primed: bool,
    cpu: f32,
    cores: [f32; 32],
    mem: f32,
    gpu: f32,
    wave: [f32; 64],
    nvml_lib: Option<Library>,
    nvml_dev: *mut c_void,
    fn_util: Option<unsafe extern "C" fn(*mut c_void, *mut [u32; 2]) -> c_int>,
}

impl QuickSensors {
    fn new() -> Self {
        let mut s = Self {
            prev_tot: CpuTicks::default(),
            prev_cores: [CpuTicks::default(); 32],
            primed: false,
            cpu: 0.05,
            cores: [0.0; 32],
            mem: 0.3,
            gpu: 0.1,
            wave: [0.05; 64],
            nvml_lib: None,
            nvml_dev: std::ptr::null_mut(),
            fn_util: None,
        };
        unsafe {
            if let Ok(lib) = Library::new("libnvidia-ml.so.1") {
                type FnInit = unsafe extern "C" fn() -> c_int;
                type FnHandle = unsafe extern "C" fn(c_uint, *mut *mut c_void) -> c_int;
                type FnUtil = unsafe extern "C" fn(*mut c_void, *mut [u32; 2]) -> c_int;
                if let (Ok(init), Ok(handle), Ok(util)) = (
                    lib.get::<FnInit>(b"nvmlInit_v2\0"),
                    lib.get::<FnHandle>(b"nvmlDeviceGetHandleByIndex_v2\0"),
                    lib.get::<FnUtil>(b"nvmlDeviceGetUtilizationRates\0"),
                ) {
                    if init() == 0 {
                        let mut dev = std::ptr::null_mut();
                        if handle(0, &mut dev) == 0 && !dev.is_null() {
                            s.nvml_dev = dev;
                            s.fn_util = Some(*util);
                            s.nvml_lib = Some(lib);
                        }
                    }
                }
            }
        }
        s
    }

    fn poll(&mut self) {
        if let Ok(text) = fs::read_to_string("/proc/stat") {
            for line in text.lines() {
                if !line.starts_with("cpu") {
                    break;
                }
                let mut it = line.split_whitespace();
                let Some(lbl) = it.next() else { continue };
                let mut n = [0u64; 8];
                for slot in &mut n {
                    *slot = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                }
                let idle = n[3] + n[4];
                let active = n[0] + n[1] + n[2] + n[5] + n[6] + n[7];
                let cur = CpuTicks { active, total: active + idle };
                if lbl == "cpu" {
                    if self.primed {
                        let dt = cur.total.saturating_sub(self.prev_tot.total);
                        if dt > 0 {
                            self.cpu = (cur.active.saturating_sub(self.prev_tot.active) as f64 / dt as f64) as f32;
                        }
                    }
                    self.prev_tot = cur;
                } else if let Ok(idx) = lbl[3..].parse::<usize>() {
                    if idx < 32 {
                        if self.primed {
                            let dt = cur.total.saturating_sub(self.prev_cores[idx].total);
                            if dt > 0 {
                                self.cores[idx] =
                                    (cur.active.saturating_sub(self.prev_cores[idx].active) as f64 / dt as f64) as f32;
                            }
                        }
                        self.prev_cores[idx] = cur;
                    }
                }
            }
            self.primed = true;
        }
        if let Ok(text) = fs::read_to_string("/proc/meminfo") {
            let (mut tot, mut avail) = (0u64, 0u64);
            for line in text.lines() {
                if let Some(r) = line.strip_prefix("MemTotal:") {
                    tot = r.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
                } else if let Some(r) = line.strip_prefix("MemAvailable:") {
                    avail = r.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
                    break;
                }
            }
            if tot > 0 {
                self.mem = (tot.saturating_sub(avail) as f64 / tot as f64) as f32;
            }
        }
        if let Some(f) = self.fn_util {
            let mut u = [0u32; 2];
            if unsafe { f(self.nvml_dev, &mut u) } == 0 {
                self.gpu = (u[0] as f32 / 100.0).clamp(0.0, 1.0);
            }
        }
        self.wave.copy_within(1..64, 0);
        self.wave[63] = self.cpu.max(self.gpu * 0.8);
    }
}

fn read_self_rss_mb() -> f64 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmRSS:"))
                .and_then(|r| r.split_whitespace().next())
                .and_then(|v| v.parse::<f64>().ok())
                .map(|kb| kb / 1024.0)
        })
        .unwrap_or(0.0)
}

fn read_self_cpu_s() -> f64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    (ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 * 1e-6)
        + (ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 * 1e-6)
}

fn read_igpu_busy() -> u32 {
    fs::read_to_string("/sys/class/drm/card0/device/gpu_busy_percent")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

fn read_ppt_w() -> f32 {
    for e in fs::read_dir("/sys/class/hwmon").into_iter().flatten().flatten() {
        if fs::read_to_string(e.path().join("name")).ok().as_deref().map(str::trim) == Some("amdgpu") {
            if let Ok(raw) = fs::read_to_string(e.path().join("power1_input"))
                .ok()
                .unwrap_or_default()
                .trim()
                .parse::<u64>()
            {
                return if raw > 1_000_000 { raw as f32 / 1e6 } else { raw as f32 / 1e3 };
            }
        }
    }
    0.0
}

fn main() {
    unsafe {
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
    }

    let run_secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(20);

    let dev_path = "/dev/dri/by-path/pci-0000:11:00.0-card";
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_CLOEXEC)
        .open(dev_path)
        .expect("open AMD iGPU DRM device");
    let card = Card(file);

    let res = card.resource_handles().expect("drm resource_handles");
    let (conn, conn_info) = res
        .connectors()
        .iter()
        .filter_map(|&ch| card.get_connector(ch, true).ok().map(|i| (ch, i)))
        .find(|(_, i)| i.state() == connector::State::Connected)
        .expect("connected HDMI-A-3");
    let mode = conn_info
        .modes()
        .iter()
        .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
        .or_else(|| conn_info.modes().first())
        .copied()
        .expect("display mode");
    let crtc = conn_info
        .current_encoder()
        .and_then(|e| card.get_encoder(e).ok())
        .and_then(|e| e.crtc())
        .or_else(|| {
            conn_info.encoders().iter().find_map(|&eh| {
                card.get_encoder(eh)
                    .ok()
                    .and_then(|e| res.filter_crtcs(e.possible_crtcs()).into_iter().next())
            })
        })
        .expect("CRTC");
    let (mw, mh) = (mode.size().0 as u32, mode.size().1 as u32);

    // --- Load libgbm, libEGL, libGLESv2 dynamically ---
    unsafe {
        let lib_gbm = Library::new("libgbm.so.1").expect("libgbm.so.1");
        let lib_egl = Library::new("libEGL.so.1").expect("libEGL.so.1");
        let lib_gl = Library::new("libGLESv2.so.2").expect("libGLESv2.so.2");

        let gbm_create_device: Symbol<unsafe extern "C" fn(c_int) -> *mut c_void> =
            lib_gbm.get(b"gbm_create_device\0").unwrap();
        let gbm_surface_create: Symbol<unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32) -> *mut c_void> =
            lib_gbm.get(b"gbm_surface_create\0").unwrap();
        let gbm_surface_lock_front_buffer: Symbol<unsafe extern "C" fn(*mut c_void) -> *mut c_void> =
            lib_gbm.get(b"gbm_surface_lock_front_buffer\0").unwrap();
        let gbm_surface_release_buffer: Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void)> =
            lib_gbm.get(b"gbm_surface_release_buffer\0").unwrap();
        let gbm_bo_get_handle: Symbol<unsafe extern "C" fn(*mut c_void) -> GbmBoHandle> =
            lib_gbm.get(b"gbm_bo_get_handle\0").unwrap();
        let gbm_bo_get_stride: Symbol<unsafe extern "C" fn(*mut c_void) -> u32> =
            lib_gbm.get(b"gbm_bo_get_stride\0").unwrap();

        let egl_get_platform_display: Symbol<unsafe extern "C" fn(u32, *mut c_void, *const isize) -> *mut c_void> =
            lib_egl.get(b"eglGetPlatformDisplay\0").unwrap();
        let egl_initialize: Symbol<unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> u32> =
            lib_egl.get(b"eglInitialize\0").unwrap();
        let egl_bind_api: Symbol<unsafe extern "C" fn(u32) -> u32> =
            lib_egl.get(b"eglBindAPI\0").unwrap();
        let egl_choose_config: Symbol<unsafe extern "C" fn(*mut c_void, *const i32, *mut *mut c_void, i32, *mut i32) -> u32> =
            lib_egl.get(b"eglChooseConfig\0").unwrap();
        let egl_get_config_attrib: Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void, i32, *mut i32) -> u32> =
            lib_egl.get(b"eglGetConfigAttrib\0").unwrap();
        let egl_create_context: Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const i32) -> *mut c_void> =
            lib_egl.get(b"eglCreateContext\0").unwrap();
        let egl_create_window_surface: Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const i32) -> *mut c_void> =
            lib_egl.get(b"eglCreateWindowSurface\0").unwrap();
        let egl_make_current: Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32> =
            lib_egl.get(b"eglMakeCurrent\0").unwrap();
        let egl_swap_buffers: Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32> =
            lib_egl.get(b"eglSwapBuffers\0").unwrap();

        let gl_viewport: Symbol<unsafe extern "C" fn(i32, i32, i32, i32)> =
            lib_gl.get(b"glViewport\0").unwrap();
        let gl_create_shader: Symbol<unsafe extern "C" fn(u32) -> u32> =
            lib_gl.get(b"glCreateShader\0").unwrap();
        let gl_shader_source: Symbol<unsafe extern "C" fn(u32, i32, *const *const c_char, *const i32)> =
            lib_gl.get(b"glShaderSource\0").unwrap();
        let gl_compile_shader: Symbol<unsafe extern "C" fn(u32)> =
            lib_gl.get(b"glCompileShader\0").unwrap();
        let gl_get_shader_iv: Symbol<unsafe extern "C" fn(u32, u32, *mut i32)> =
            lib_gl.get(b"glGetShaderiv\0").unwrap();
        let gl_get_shader_info_log: Symbol<unsafe extern "C" fn(u32, i32, *mut i32, *mut c_char)> =
            lib_gl.get(b"glGetShaderInfoLog\0").unwrap();
        let gl_create_program: Symbol<unsafe extern "C" fn() -> u32> =
            lib_gl.get(b"glCreateProgram\0").unwrap();
        let gl_attach_shader: Symbol<unsafe extern "C" fn(u32, u32)> =
            lib_gl.get(b"glAttachShader\0").unwrap();
        let gl_link_program: Symbol<unsafe extern "C" fn(u32)> =
            lib_gl.get(b"glLinkProgram\0").unwrap();
        let gl_get_program_iv: Symbol<unsafe extern "C" fn(u32, u32, *mut i32)> =
            lib_gl.get(b"glGetProgramiv\0").unwrap();
        let gl_use_program: Symbol<unsafe extern "C" fn(u32)> =
            lib_gl.get(b"glUseProgram\0").unwrap();
        let gl_get_attrib_loc: Symbol<unsafe extern "C" fn(u32, *const c_char) -> i32> =
            lib_gl.get(b"glGetAttribLocation\0").unwrap();
        let gl_get_uniform_loc: Symbol<unsafe extern "C" fn(u32, *const c_char) -> i32> =
            lib_gl.get(b"glGetUniformLocation\0").unwrap();
        let gl_enable_vtx_attrib: Symbol<unsafe extern "C" fn(u32)> =
            lib_gl.get(b"glEnableVertexAttribArray\0").unwrap();
        let gl_vtx_attrib_ptr: Symbol<unsafe extern "C" fn(u32, i32, u32, u8, i32, *const c_void)> =
            lib_gl.get(b"glVertexAttribPointer\0").unwrap();
        let gl_uniform1f: Symbol<unsafe extern "C" fn(i32, f32)> =
            lib_gl.get(b"glUniform1f\0").unwrap();
        let gl_uniform2f: Symbol<unsafe extern "C" fn(i32, f32, f32)> =
            lib_gl.get(b"glUniform2f\0").unwrap();
        let gl_uniform1fv: Symbol<unsafe extern "C" fn(i32, i32, *const f32)> =
            lib_gl.get(b"glUniform1fv\0").unwrap();
        let gl_draw_arrays: Symbol<unsafe extern "C" fn(u32, i32, i32)> =
            lib_gl.get(b"glDrawArrays\0").unwrap();
        let gl_get_string: Symbol<unsafe extern "C" fn(u32) -> *const c_char> =
            lib_gl.get(b"glGetString\0").unwrap();

        let gbm_dev = gbm_create_device(card.as_fd().as_raw_fd());
        assert!(!gbm_dev.is_null(), "gbm_create_device failed");
        let gbm_surf = gbm_surface_create(
            gbm_dev,
            mw,
            mh,
            GBM_FORMAT_XRGB8888,
            GBM_BO_USE_SCANOUT | GBM_BO_USE_RENDERING,
        );
        assert!(!gbm_surf.is_null(), "gbm_surface_create failed");

        let egl_dpy = egl_get_platform_display(EGL_PLATFORM_GBM_KHR, gbm_dev, std::ptr::null());
        assert!(!egl_dpy.is_null(), "eglGetPlatformDisplay failed");
        let (mut maj, mut min) = (0, 0);
        assert_ne!(egl_initialize(egl_dpy, &mut maj, &mut min), 0, "eglInitialize failed");
        assert_ne!(egl_bind_api(EGL_OPENGL_ES_API), 0, "eglBindAPI failed");

        let cfg_attribs = [
            EGL_SURFACE_TYPE, EGL_WINDOW_BIT,
            EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
            EGL_RED_SIZE, 8,
            EGL_GREEN_SIZE, 8,
            EGL_BLUE_SIZE, 8,
            EGL_NONE,
        ];
        let mut cfgs = [std::ptr::null_mut::<c_void>(); 64];
        let mut n_cfgs = 0;
        assert_ne!(
            egl_choose_config(egl_dpy, cfg_attribs.as_ptr(), cfgs.as_mut_ptr(), 64, &mut n_cfgs),
            0
        );
        let mut chosen_cfg = cfgs[0];
        for &c in &cfgs[..n_cfgs as usize] {
            let mut vis = 0;
            egl_get_config_attrib(egl_dpy, c, EGL_NATIVE_VISUAL_ID, &mut vis);
            if vis as u32 == GBM_FORMAT_XRGB8888 {
                chosen_cfg = c;
                break;
            }
        }
        let ctx_attribs = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
        let egl_ctx = egl_create_context(egl_dpy, chosen_cfg, std::ptr::null_mut(), ctx_attribs.as_ptr());
        assert!(!egl_ctx.is_null(), "eglCreateContext failed");
        let egl_surf = egl_create_window_surface(egl_dpy, chosen_cfg, gbm_surf, std::ptr::null());
        assert!(!egl_surf.is_null(), "eglCreateWindowSurface failed");
        assert_ne!(egl_make_current(egl_dpy, egl_surf, egl_surf, egl_ctx), 0, "eglMakeCurrent failed");

        let renderer_str = std::ffi::CStr::from_ptr(gl_get_string(0x1F01)).to_string_lossy();
        eprintln!("gl_poc: EGL {maj}.{min}, GL_RENDERER = {renderer_str}, mode = {mw}x{mh}@{}Hz", mode.vrefresh());

        let compile = |kind: u32, src: &str| -> u32 {
            let sh = gl_create_shader(kind);
            let cs = CString::new(src).unwrap();
            let ptr = cs.as_ptr();
            gl_shader_source(sh, 1, &ptr, std::ptr::null());
            gl_compile_shader(sh);
            let mut ok = 0;
            gl_get_shader_iv(sh, GL_COMPILE_STATUS, &mut ok);
            if ok == 0 {
                let mut buf = [0i8; 2048];
                let mut len = 0;
                gl_get_shader_info_log(sh, 2048, &mut len, buf.as_mut_ptr());
                let msg = std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy();
                panic!("shader compile failed: {msg}");
            }
            sh
        };

        let vs = compile(GL_VERTEX_SHADER, VERT_SRC);
        let fs = compile(GL_FRAGMENT_SHADER, FRAG_SRC);
        let prog = gl_create_program();
        gl_attach_shader(prog, vs);
        gl_attach_shader(prog, fs);
        gl_link_program(prog);
        let mut linked = 0;
        gl_get_program_iv(prog, GL_LINK_STATUS, &mut linked);
        assert_ne!(linked, 0, "shader link failed");
        gl_use_program(prog);

        let loc_pos = gl_get_attrib_loc(prog, b"a_pos\0".as_ptr().cast()) as u32;
        let loc_time = gl_get_uniform_loc(prog, b"u_time\0".as_ptr().cast());
        let loc_res = gl_get_uniform_loc(prog, b"u_res\0".as_ptr().cast());
        let loc_cpu = gl_get_uniform_loc(prog, b"u_cpu\0".as_ptr().cast());
        let loc_gpu = gl_get_uniform_loc(prog, b"u_gpu\0".as_ptr().cast());
        let loc_mem = gl_get_uniform_loc(prog, b"u_mem\0".as_ptr().cast());
        let loc_bright = gl_get_uniform_loc(prog, b"u_bright\0".as_ptr().cast());
        let loc_cores = gl_get_uniform_loc(prog, b"u_cores\0".as_ptr().cast());
        let loc_wave = gl_get_uniform_loc(prog, b"u_wave\0".as_ptr().cast());

        // Single oversized full-screen triangle
        let verts: [f32; 6] = [-1.0, -1.0, 3.0, -1.0, -1.0, 3.0];
        gl_enable_vtx_attrib(loc_pos);
        gl_vtx_attrib_ptr(loc_pos, 2, 0x1406 /* GL_FLOAT */, 0, 0, verts.as_ptr().cast());
        gl_viewport(0, 0, mw as i32, mh as i32);

        let mut sensors = QuickSensors::new();
        sensors.poll();
        let mut s_cpu = 0.05f32;
        let mut s_gpu = 0.05f32;
        let mut s_mem = 0.30f32;
        let mut s_cores = [0.0f32; 32];

        let mut fb_cache: HashMap<usize, framebuffer::Handle> = HashMap::new();
        let mut prev_bo: *mut c_void = std::ptr::null_mut();
        let mut first = true;

        let t0 = Instant::now();
        let mut last_poll = Instant::now();
        let mut last_report = Instant::now();
        let mut report_frames = 0u32;
        let mut report_cpu0 = read_self_cpu_s();
        let mut total_frames = 0u64;

        while RUNNING.load(Ordering::Relaxed) {
            let elapsed = t0.elapsed().as_secs_f32();
            if run_secs > 0 && elapsed >= run_secs as f32 {
                break;
            }
            if last_poll.elapsed() >= Duration::from_millis(250) {
                sensors.poll();
                last_poll = Instant::now();
            }

            // Smooth 60 FPS exponential easing
            s_cpu += (sensors.cpu - s_cpu) * 0.14;
            s_gpu += (sensors.gpu - s_gpu) * 0.14;
            s_mem += (sensors.mem - s_mem) * 0.14;
            for i in 0..32 {
                s_cores[i] += (sensors.cores[i] - s_cores[i]) * 0.14;
            }

            gl_uniform1f(loc_time, elapsed);
            gl_uniform2f(loc_res, mw as f32, mh as f32);
            gl_uniform1f(loc_cpu, s_cpu);
            gl_uniform1f(loc_gpu, s_gpu);
            gl_uniform1f(loc_mem, s_mem);
            gl_uniform1f(loc_bright, 0.90);
            gl_uniform1fv(loc_cores, 32, s_cores.as_ptr());
            gl_uniform1fv(loc_wave, 64, sensors.wave.as_ptr());

            gl_draw_arrays(GL_TRIANGLES, 0, 3);
            assert_ne!(egl_swap_buffers(egl_dpy, egl_surf), 0, "eglSwapBuffers failed");

            let bo = gbm_surface_lock_front_buffer(gbm_surf);
            assert!(!bo.is_null(), "gbm_surface_lock_front_buffer failed");

            let fb = *fb_cache.entry(bo as usize).or_insert_with(|| {
                let mut cmd = DrmModeFbCmd {
                    fb_id: 0,
                    width: mw,
                    height: mh,
                    pitch: gbm_bo_get_stride(bo),
                    bpp: 32,
                    depth: 24,
                    handle: gbm_bo_get_handle(bo).u32_,
                };
                let rc = libc::ioctl(card.as_fd().as_raw_fd(), DRM_IOCTL_MODE_ADDFB, &mut cmd);
                assert_eq!(rc, 0, "DRM_IOCTL_MODE_ADDFB failed: {}", std::io::Error::last_os_error());
                std::mem::transmute::<u32, framebuffer::Handle>(cmd.fb_id)
            });

            if first {
                card.set_crtc(crtc, Some(fb), (0, 0), &[conn], Some(mode))
                    .expect("initial set_crtc");
                first = false;
            } else {
                card.page_flip(crtc, fb, PageFlipFlags::EVENT, None)
                    .expect("page_flip");
                let mut pfd = libc::pollfd {
                    fd: card.as_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                if libc::poll(&mut pfd, 1, 500) > 0 {
                    if let Ok(evs) = card.receive_events() {
                        for ev in evs {
                            if matches!(ev, Event::PageFlip(_)) {
                                break;
                            }
                        }
                    }
                }
                if !prev_bo.is_null() {
                    gbm_surface_release_buffer(gbm_surf, prev_bo);
                }
            }
            prev_bo = bo;
            report_frames += 1;
            total_frames += 1;

            if last_report.elapsed() >= Duration::from_secs(5) {
                let dt = last_report.elapsed().as_secs_f64();
                let cpu_now = read_self_cpu_s();
                let cpu_pct = (cpu_now - report_cpu0) / dt * 100.0;
                eprintln!(
                    "gl_poc: {:.1} FPS | CPU: {:.2}% (1 core) | RSS: {:.1} MB | iGPU busy: {}% | SoC PPT: {:.0} W",
                    report_frames as f64 / dt,
                    cpu_pct,
                    read_self_rss_mb(),
                    read_igpu_busy(),
                    read_ppt_w(),
                );
                report_frames = 0;
                report_cpu0 = cpu_now;
                last_report = Instant::now();
            }
        }

        if !prev_bo.is_null() {
            gbm_surface_release_buffer(gbm_surf, prev_bo);
        }
        for (_, fb) in fb_cache {
            let _ = card.destroy_framebuffer(fb);
        }
        eprintln!(
            "gl_poc: finished {total_frames} frames in {:.1}s (avg {:.1} FPS), final RSS = {:.1} MB",
            t0.elapsed().as_secs_f64(),
            total_frames as f64 / t0.elapsed().as_secs_f64(),
            read_self_rss_mb()
        );
    }
}
