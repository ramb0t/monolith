//! Background RGB worker thread & Unix socket IPC for Monolith.
//!
//! Runs completely decoupled from the 60 FPS DRM render loop so HID/SMBus ioctls
//! never stall display vsync. Shares live sensor snapshots from `sensors.rs`,
//! blacks out on screen lock / suspend / shutdown, and exposes a lightweight
//! line-based IPC socket at `$XDG_RUNTIME_DIR/monolith-rgb.sock` for the `rgb` CLI.

pub mod engine;
pub mod hw;

use crate::config::RgbConfig;
use chrono::Timelike;
use engine::{
    is_static_profile, is_valid_profile, profile_description, render_frame, rgb_hex, Phases,
    PROFILE_ORDER,
};
use hw::Hardware;
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, Default)]
pub struct RgbTelemetry {
    pub cpu_temp_c: f32,
    pub gpu_temp_c: f32,
    pub cpu_pct: f32,
    pub gpu_pct: f32,
    pub valid: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedState {
    profile: String,
    prev_profile: String,
    brightness: f32,
}

#[derive(Debug, Clone)]
struct PreviewOverride {
    expires: Instant,
    profile: String,
    hour: Option<f32>,
    cpu_c: Option<f32>,
    gpu_c: Option<f32>,
    load: Option<f32>,
}

struct SharedState {
    profile: String,
    prev_profile: String,
    brightness: f32,
    preview: Option<PreviewOverride>,
    force_flush: bool,
    // Last rendered summary for `rgb status`
    phase: String,
    effective_brightness: f32,
    swatches: Vec<(String, String)>,
    devices: Vec<String>,
    ema_cpu_c: f32,
    ema_gpu_c: f32,
    ema_cpu_load: f32,
    ema_gpu_load: f32,
}

pub fn socket_path() -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    PathBuf::from(base).join("monolith-rgb.sock")
}

fn state_path() -> PathBuf {
    let base = std::env::var("XDG_STATE_HOME").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        format!("{home}/.local/state")
    });
    PathBuf::from(base).join("monolith").join("rgb.toml")
}

fn load_state(default_profile: &str) -> PersistedState {
    if let Ok(text) = fs::read_to_string(state_path()) {
        if let Ok(mut st) = toml::from_str::<PersistedState>(&text) {
            if !is_valid_profile(&st.profile) {
                st.profile = default_profile.into();
            }
            if !is_valid_profile(&st.prev_profile) || st.prev_profile == "off" {
                st.prev_profile = "ambient".into();
            }
            st.brightness = st.brightness.clamp(0.1, 1.5);
            return st;
        }
    }
    PersistedState {
        profile: default_profile.into(),
        prev_profile: if default_profile == "off" {
            "ambient".into()
        } else {
            default_profile.into()
        },
        brightness: 1.0,
    }
}

fn save_state(profile: &str, prev_profile: &str, brightness: f32) {
    let p = state_path();
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let st = PersistedState {
        profile: profile.into(),
        prev_profile: prev_profile.into(),
        brightness: (brightness * 1000.0).round() / 1000.0,
    };
    if let Ok(text) = toml::to_string_pretty(&st) {
        let tmp = p.with_extension("toml.tmp");
        if fs::write(&tmp, text).is_ok() {
            let _ = fs::rename(tmp, p);
        }
    }
}

pub fn spawn_rgb_worker(
    cfg: RgbConfig,
    telemetry: Arc<Mutex<RgbTelemetry>>,
    screen_locked: Arc<AtomicBool>,
    suspended: Arc<AtomicBool>,
    running: &'static AtomicBool,
) -> Option<JoinHandle<()>> {
    if !cfg.enabled {
        return None;
    }

    let persisted = load_state(&cfg.default_profile);
    let state = Arc::new((
        Mutex::new(SharedState {
            profile: persisted.profile,
            prev_profile: persisted.prev_profile,
            brightness: persisted.brightness,
            preview: None,
            force_flush: true,
            phase: String::new(),
            effective_brightness: 0.0,
            swatches: Vec::new(),
            devices: Vec::new(),
            ema_cpu_c: 50.0,
            ema_gpu_c: 44.0,
            ema_cpu_load: 0.0,
            ema_gpu_load: 0.0,
        }),
        Condvar::new(),
    ));

    // IPC listener thread (joined by worker_loop on shutdown so the socket is removed cleanly)
    let ipc_state = Arc::clone(&state);
    let ipc_tel = Arc::clone(&telemetry);
    let ipc_handle = thread::Builder::new()
        .name("rgb-ipc".into())
        .spawn(move || serve_ipc(ipc_state, ipc_tel, running))
        .ok();

    // Hardware worker thread
    thread::Builder::new()
        .name("monolith-rgb".into())
        .spawn(move || {
            worker_loop(cfg, state, telemetry, screen_locked, suspended, running);
            if let Some(h) = ipc_handle {
                let _ = h.join();
            }
        })
        .ok()
}

fn worker_loop(
    cfg: RgbConfig,
    state_pair: Arc<(Mutex<SharedState>, Condvar)>,
    telemetry: Arc<Mutex<RgbTelemetry>>,
    screen_locked: Arc<AtomicBool>,
    suspended: Arc<AtomicBool>,
    running: &'static AtomicBool,
) {
    let (state, state_cv) = &*state_pair;
    let dram_addrs: Vec<u8> = cfg.dram_addresses.iter().map(|&a| a as u8).collect();
    let mut hw = Hardware::open(&cfg.smbus_adapter, &dram_addrs, cfg.dled1, cfg.dled2, cfg.dled3);
    {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.devices = hw.describe();
        eprintln!(
            "monolith-rgb: active (profile={}, brightness={:.0}%, devices={})",
            st.profile,
            st.brightness * 100.0,
            st.devices.len()
        );
    }

    let mut last_tick = Instant::now();
    let tick = Duration::from_secs_f32(1.0 / cfg.update_hz.clamp(1.0, 30.0));
    let dram_min_dt = Duration::from_secs_f32(cfg.dram_min_interval_s.clamp(0.1, 5.0));
    let mut last_dram_write = Instant::now() - dram_min_dt;
    let mut last_reopen = Instant::now();
    let mut was_blanked = false;
    let mut was_suspended = false;
    let mut static_settled = false;
    let mut dram_err_streak = 0u8;
    let mut mb_err_streak = 0u8;
    let mut ema_init = false;
    let mut ema_cpu_c = 50.0f32;
    let mut ema_gpu_c = 44.0f32;
    let mut ema_cpu_l = 0.0f32;
    let mut ema_gpu_l = 0.0f32;
    let mut phases = Phases::default();

    while running.load(Ordering::Relaxed) {
        let loop_start = Instant::now();
        let is_susp = suspended.load(Ordering::Relaxed);
        let is_lock = cfg.blank_on_lock && screen_locked.load(Ordering::Relaxed);
        let blank_now = is_susp || is_lock;

        if blank_now {
            if !was_blanked {
                eprintln!(
                    "monolith-rgb: {} — turning RGB off",
                    if is_susp { "suspending" } else { "screen locked" }
                );
                hw.blackout();
                was_blanked = true;
                static_settled = false;
            }
            if is_susp {
                was_suspended = true;
            }
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            let _ = state_cv.wait_timeout(st, Duration::from_millis(250));
            continue;
        } else if was_blanked {
            if was_suspended {
                eprintln!("monolith-rgb: resumed from suspend — re-opening RGB hardware");
                // Give USB HID / SMBus a moment to finish waking up
                for _ in 0..15 {
                    if !running.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                hw = Hardware::open(&cfg.smbus_adapter, &dram_addrs, cfg.dled1, cfg.dled2, cfg.dled3);
                dram_err_streak = 0;
                mb_err_streak = 0;
                if let Ok(mut st) = state.lock() {
                    st.devices = hw.describe();
                    st.force_flush = true;
                }
                was_suspended = false;
            } else {
                eprintln!("monolith-rgb: screen unlocked — restoring RGB");
                if let Ok(mut st) = state.lock() {
                    st.force_flush = true;
                }
            }
            was_blanked = false;
            static_settled = false;
        }

        // Retry hardware open periodically if nothing opened initially
        if hw.is_empty() {
            if loop_start.duration_since(last_reopen) >= Duration::from_secs(5) {
                last_reopen = loop_start;
                hw = Hardware::open(&cfg.smbus_adapter, &dram_addrs, cfg.dled1, cfg.dled2, cfg.dled3);
                if !hw.is_empty() {
                    if let Ok(mut st) = state.lock() {
                        st.devices = hw.describe();
                        st.force_flush = true;
                    }
                }
            }
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            let _ = state_cv.wait_timeout(st, Duration::from_millis(250));
            continue;
        }

        // Sample shared telemetry & smooth with time-normalized EMA (tau ~ 2.5s)
        let dt_s = loop_start.duration_since(last_tick).as_secs_f32().clamp(0.001, 0.5);
        last_tick = loop_start;

        let tel = *telemetry.lock().unwrap_or_else(|e| e.into_inner());
        if tel.valid {
            let tau = (0.45 / cfg.ema_alpha.clamp(0.02, 1.0)).clamp(0.5, 10.0);
            let a = 1.0 - (-dt_s / tau).exp();
            if !ema_init {
                ema_cpu_c = tel.cpu_temp_c;
                ema_gpu_c = tel.gpu_temp_c;
                ema_cpu_l = (tel.cpu_pct / 100.0).clamp(0.0, 1.0);
                ema_gpu_l = (tel.gpu_pct / 100.0).clamp(0.0, 1.0);
                ema_init = true;
            } else {
                ema_cpu_c += (tel.cpu_temp_c - ema_cpu_c) * a;
                ema_gpu_c += (tel.gpu_temp_c - ema_gpu_c) * a;
                ema_cpu_l += ((tel.cpu_pct / 100.0).clamp(0.0, 1.0) - ema_cpu_l) * a;
                ema_gpu_l += ((tel.gpu_pct / 100.0).clamp(0.0, 1.0) - ema_gpu_l) * a;
            }
        }

        let now_local = chrono::Local::now();
        let mut hour = now_local.hour() as f32
            + now_local.minute() as f32 / 60.0
            + now_local.second() as f32 / 3600.0;
        let mut cpu_c = ema_cpu_c;
        let mut gpu_c = ema_gpu_c;
        let mut cpu_l = ema_cpu_l;
        let mut gpu_l = ema_gpu_l;

        let (profile, brightness, force_flush, preview_active) = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.ema_cpu_c = ema_cpu_c;
            st.ema_gpu_c = ema_gpu_c;
            st.ema_cpu_load = ema_cpu_l;
            st.ema_gpu_load = ema_gpu_l;

            let mut prof = st.profile.clone();
            let mut expired = false;
            let mut in_preview = false;
            if let Some(prev) = &st.preview {
                if loop_start >= prev.expires {
                    expired = true;
                } else {
                    in_preview = true;
                    prof = prev.profile.clone();
                    if let Some(h) = prev.hour { hour = h; }
                    if let Some(c) = prev.cpu_c { cpu_c = c; }
                    if let Some(g) = prev.gpu_c { gpu_c = g; }
                    if let Some(l) = prev.load {
                        cpu_l = l;
                        gpu_l = l;
                    }
                }
            }
            if expired {
                st.preview = None;
                st.force_flush = true;
            }
            let ff = st.force_flush;
            st.force_flush = false;
            (prof, st.brightness, ff, in_preview)
        };

        // Static profiles (focus / night / off) only need hardware writes when changed
        let is_static = !preview_active && is_static_profile(&profile);
        if force_flush {
            static_settled = false;
        }
        if is_static && static_settled {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.force_flush && st.preview.is_none() {
                let _ = state_cv.wait_timeout(st, Duration::from_millis(500));
            }
            continue;
        }

        // Advance monotonic phase accumulators (immune to phase-whip when load fluctuates)
        let max_load = cpu_l.max(gpu_l);
        let breath_period = 10.0 + (5.5 - 10.0) * max_load;
        let cpu_period = 8.0 + (2.8 - 8.0) * cpu_l;
        let gpu_period = 8.0 + (2.8 - 8.0) * gpu_l;
        phases.drift = (phases.drift + TAU * dt_s / 45.0).rem_euclid(TAU);
        phases.breath = (phases.breath + TAU * dt_s / breath_period).rem_euclid(TAU);
        phases.cpu = (phases.cpu + TAU * dt_s / cpu_period).rem_euclid(TAU);
        phases.gpu = (phases.gpu + TAU * dt_s / gpu_period).rem_euclid(TAU);

        let dram_counts: Vec<usize> = hw.drams.iter().map(|d| d.led_count).collect();
        let frame = render_frame(
            &cfg,
            &profile,
            brightness,
            phases,
            hour,
            cpu_c,
            gpu_c,
            cpu_l,
            gpu_l,
            &dram_counts,
        );

        // Update status metadata
        if let Ok(mut st) = state.lock() {
            if st.phase != frame.phase {
                st.phase = frame.phase;
            }
            st.effective_brightness = frame.effective_brightness;
            st.swatches.clear();
            if let Some(c) = frame.swatch_a {
                st.swatches.push((frame.swatch_a_label.into(), rgb_hex(c)));
            }
            if let Some(c) = frame.swatch_b {
                st.swatches.push((frame.swatch_b_label.into(), rgb_hex(c)));
            }
        }

        // Push to hardware with per-device fault isolation (transient SMBus NACKs never reset IT5711)
        if force_flush || loop_start.duration_since(last_dram_write) >= dram_min_dt {
            let mut any_dram_err = false;
            for (d, cols) in hw.drams.iter_mut().zip(frame.drams.iter()) {
                if force_flush {
                    d.invalidate_cache();
                }
                if let Err(e) = d.update(cols) {
                    eprintln!("monolith-rgb: {e}");
                    any_dram_err = true;
                }
            }
            if any_dram_err {
                dram_err_streak = dram_err_streak.saturating_add(1);
                if dram_err_streak >= 3 {
                    eprintln!("monolith-rgb: reopening ENE DRAM after {dram_err_streak} consecutive errors");
                    hw.reopen_drams(&cfg.smbus_adapter, &dram_addrs);
                    dram_err_streak = 0;
                    if let Ok(mut st) = state.lock() {
                        st.devices = hw.describe();
                        st.force_flush = true;
                    }
                }
            } else {
                dram_err_streak = 0;
            }
            last_dram_write = loop_start;
        }

        if let Some(mb) = &mut hw.mb {
            if force_flush {
                mb.invalidate_cache();
            }
            if let Err(e) = mb.update(
                &frame.dled1,
                &frame.dled2,
                &frame.dled3,
                frame.accent,
                frame.logo,
                frame.rgb12v,
            ) {
                eprintln!("monolith-rgb: {e}");
                mb_err_streak = mb_err_streak.saturating_add(1);
                if mb_err_streak >= 3 {
                    eprintln!("monolith-rgb: reopening IT5711 after {mb_err_streak} consecutive errors");
                    hw.reopen_mb(cfg.dled1, cfg.dled2, cfg.dled3);
                    mb_err_streak = 0;
                    if let Ok(mut st) = state.lock() {
                        st.devices = hw.describe();
                        st.force_flush = true;
                    }
                }
            } else {
                mb_err_streak = 0;
            }
        }

        if is_static && dram_err_streak == 0 && mb_err_streak == 0 {
            static_settled = true;
        }

        // Sleep on Condvar so CLI commands wake the worker immediately (<1 ms) instead of waiting a tick
        let wait_dur = if is_static && static_settled {
            Duration::from_millis(500)
        } else {
            tick.saturating_sub(loop_start.elapsed())
        };
        if wait_dur > Duration::ZERO && running.load(Ordering::Relaxed) {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.force_flush {
                let _ = state_cv.wait_timeout(st, wait_dur);
            }
        }
    }

    eprintln!("monolith-rgb: shutting down, turning RGB off");
    hw.blackout();
}

// ---------------------------------------------------------------------------
// Lightweight line-based Unix socket IPC (poll-driven, zero idle wakeups)
// ---------------------------------------------------------------------------

fn serve_ipc(
    state_pair: Arc<(Mutex<SharedState>, Condvar)>,
    telemetry: Arc<Mutex<RgbTelemetry>>,
    running: &'static AtomicBool,
) {
    let sock = socket_path();
    let _ = fs::remove_file(&sock);
    let listener = match UnixListener::bind(&sock) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("monolith-rgb: failed to bind {}: {e}", sock.display());
            return;
        }
    };
    let _ = fs::set_permissions(&sock, fs::Permissions::from_mode(0o600));
    let _ = listener.set_nonblocking(true);

    let mut pfd = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };

    while running.load(Ordering::Relaxed) {
        pfd.revents = 0;
        let rc = unsafe { libc::poll(&mut pfd, 1, 500) };
        if rc <= 0 {
            continue;
        }
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let mut line = String::new();
                    if let Ok(mut reader) = stream.try_clone().map(BufReader::new) {
                        if reader.read_line(&mut line).is_ok() {
                            let resp = handle_cmd(line.trim(), &state_pair, &telemetry);
                            let _ = stream.write_all(resp.as_bytes());
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    }
    let _ = fs::remove_file(&sock);
}

fn handle_cmd(
    line: &str,
    state_pair: &Arc<(Mutex<SharedState>, Condvar)>,
    telemetry: &Arc<Mutex<RgbTelemetry>>,
) -> String {
    let (state, state_cv) = &**state_pair;
    let parts: Vec<&str> = line.split_whitespace().collect();
    let cmd = parts.first().copied().unwrap_or("status");

    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let mut notify_worker = false;
    let resp = match cmd {
        "status" => {
            let tel = *telemetry.lock().unwrap_or_else(|e| e.into_inner());
            let now = chrono::Local::now().format("%H:%M").to_string();
            let mut out = String::new();
            out.push_str("OK\n");
            out.push_str(&format!("profile={}\n", st.profile));
            if let Some(p) = &st.preview {
                out.push_str(&format!("preview={}\n", p.profile));
            }
            out.push_str(&format!("brightness={:.3}\n", st.brightness));
            out.push_str(&format!("time={now}\n"));
            out.push_str(&format!("cpu_temp_c={:.1}\n", tel.cpu_temp_c));
            out.push_str(&format!("gpu_temp_c={:.1}\n", tel.gpu_temp_c));
            out.push_str(&format!("cpu_load_pct={:.1}\n", tel.cpu_pct));
            out.push_str(&format!("gpu_load_pct={:.1}\n", tel.gpu_pct));
            out.push_str(&format!("phase={}\n", st.phase));
            out.push_str(&format!("effective_brightness={:.3}\n", st.effective_brightness));
            for (k, v) in &st.swatches {
                out.push_str(&format!("swatch={k}:{v}\n"));
            }
            for d in &st.devices {
                out.push_str(&format!("device={d}\n"));
            }
            out
        }
        "list" => {
            let mut out = String::from("OK\n");
            for name in PROFILE_ORDER {
                let active = if st.profile == name { "*" } else { " " };
                out.push_str(&format!("{active}|{name}|{}\n", profile_description(name)));
            }
            out
        }
        "set" => {
            let Some(&p) = parts.get(1) else {
                return "ERR missing profile name\n".into();
            };
            if !is_valid_profile(p) {
                return format!(
                    "ERR unknown profile '{p}' (choose: {})\n",
                    PROFILE_ORDER.join(", ")
                );
            }
            if st.profile != "off" {
                st.prev_profile = st.profile.clone();
            }
            st.profile = p.into();
            if p != "off" {
                st.prev_profile = p.into();
            }
            st.preview = None;
            st.force_flush = true;
            notify_worker = true;
            save_state(&st.profile, &st.prev_profile, st.brightness);
            format!("OK {} {:.0}\n", st.profile, st.brightness * 100.0)
        }
        "toggle" => {
            if st.profile == "off" {
                st.profile = if st.prev_profile != "off" {
                    st.prev_profile.clone()
                } else {
                    "ambient".into()
                };
            } else {
                st.prev_profile = st.profile.clone();
                st.profile = "off".into();
            }
            st.preview = None;
            st.force_flush = true;
            notify_worker = true;
            save_state(&st.profile, &st.prev_profile, st.brightness);
            format!("OK {} {:.0}\n", st.profile, st.brightness * 100.0)
        }
        "next" => {
            let idx = PROFILE_ORDER
                .iter()
                .position(|&p| p == st.profile)
                .map(|i| (i + 1) % PROFILE_ORDER.len())
                .unwrap_or(0);
            if st.profile != "off" {
                st.prev_profile = st.profile.clone();
            }
            st.profile = PROFILE_ORDER[idx].into();
            if st.profile != "off" {
                st.prev_profile = st.profile.clone();
            }
            st.preview = None;
            st.force_flush = true;
            notify_worker = true;
            save_state(&st.profile, &st.prev_profile, st.brightness);
            format!("OK {} {:.0}\n", st.profile, st.brightness * 100.0)
        }
        "brightness" => {
            let Some(&arg) = parts.get(1) else {
                return "ERR usage: brightness <10-150|delta>\n".into();
            };
            let cleaned = arg.trim_end_matches('%');
            if cleaned.starts_with('+') || cleaned.starts_with('-') {
                let Ok(mut d) = cleaned.parse::<f32>() else {
                    return "ERR invalid delta\n".into();
                };
                if d.abs() > 2.0 {
                    d /= 100.0;
                }
                st.brightness = (st.brightness + d).clamp(0.1, 1.5);
            } else {
                let Ok(mut v) = cleaned.parse::<f32>() else {
                    return "ERR invalid brightness\n".into();
                };
                if v > 2.0 {
                    v /= 100.0;
                }
                st.brightness = v.clamp(0.1, 1.5);
            }
            st.force_flush = true;
            notify_worker = true;
            save_state(&st.profile, &st.prev_profile, st.brightness);
            format!("OK {} {:.0}\n", st.profile, st.brightness * 100.0)
        }
        "preview" => {
            // preview <profile> [seconds=8] [hour=H] [cpu=C] [gpu=G] [load=L]
            let prof = parts.get(1).copied().unwrap_or("ambient");
            if !is_valid_profile(prof) {
                return format!("ERR unknown profile '{prof}'\n");
            }
            let mut secs = 8.0f32;
            let mut hour = None;
            let mut cpu_c = None;
            let mut gpu_c = None;
            let mut load = None;
            for tok in parts.iter().skip(2) {
                if let Some((k, v)) = tok.split_once('=') {
                    if let Ok(val) = v.parse::<f32>() {
                        match k {
                            "seconds" => secs = val.clamp(1.0, 60.0),
                            "hour" => hour = Some(val),
                            "cpu" => cpu_c = Some(val),
                            "gpu" => gpu_c = Some(val),
                            "load" => load = Some(val.clamp(0.0, 1.0)),
                            _ => {}
                        }
                    }
                }
            }
            st.preview = Some(PreviewOverride {
                expires: Instant::now() + Duration::from_secs_f32(secs),
                profile: prof.into(),
                hour,
                cpu_c,
                gpu_c,
                load,
            });
            st.force_flush = true;
            notify_worker = true;
            format!("OK preview {prof} {secs:.0}\n")
        }
        _ => format!("ERR unknown command '{cmd}'\n"),
    };
    drop(st);
    if notify_worker {
        state_cv.notify_all();
    }
    resp
}
