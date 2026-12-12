mod config;
mod drm_out;
mod render;
mod rgb;
mod screen_lock;
mod sensors;

use chrono::Timelike;
use config::Config;
use drm_out::DrmDisplay;
use render::{AnimState, DirtyFlags, Renderer};
use rgb::RgbTelemetry;
use sensors::{SensorPoller, SensorSnapshot};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static RUNNING: AtomicBool = AtomicBool::new(true);

extern "C" fn handle_signal(_: libc::c_int) {
    RUNNING.store(false, Ordering::SeqCst);
}

fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
    }
}

fn main() {
    install_signal_handlers();

    let mut config_path = PathBuf::from("config.toml");
    let mut preview_path: Option<PathBuf> = None;
    let mut bench_frames: Option<u32> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" | "-c" => {
                if let Some(p) = args.next() {
                    config_path = PathBuf::from(p);
                }
            }
            "--preview" => {
                preview_path = Some(PathBuf::from(
                    args.next().unwrap_or_else(|| "/tmp/monolith-preview.png".into()),
                ));
            }
            "--bench" => {
                bench_frames = Some(
                    args.next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(60),
                );
            }
            "--version" | "-V" => {
                println!("monolith {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!(
                    "monolith {} — low-overhead DRM/KMS hardware telemetry & RGB daemon",
                    env!("CARGO_PKG_VERSION")
                );
                println!("  -c, --config PATH     path to config.toml (default: ./config.toml)");
                println!("      --preview PATH    render live sensor preview to PNG and exit");
                println!("      --bench N         benchmark N rendered frames and exit");
                println!("  -V, --version         print version and exit");
                return;
            }
            other => {
                eprintln!("monolith: unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }

    let cfg = Config::load(&config_path);
    let mut poller = SensorPoller::new(cfg.sensors.clone());
    let mut snap = SensorSnapshot::new(cfg.sensors.history_size);
    let mut anim = AnimState::new();
    let mut renderer = Renderer::new(&cfg.sensors);

    // Offline preview mode: collect ~2.5s of real sensor data & history, write PNG, exit.
    if let Some(out) = preview_path {
        poller.poll(&mut snap);
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(260));
            poller.poll(&mut snap);
        }
        anim.graph_scroll = 1.0;
        anim.step(&snap, 1.0);
        renderer.render(&anim, &snap);
        if let Err(e) = renderer.pixmap().save_png(&out) {
            eprintln!("monolith: failed to save preview {}: {e}", out.display());
            std::process::exit(1);
        }
        println!("wrote preview {}", out.display());
        return;
    }

    // Benchmark mode: measure per-frame render cost & process RSS
    if let Some(n) = bench_frames {
        poller.poll(&mut snap);
        std::thread::sleep(Duration::from_millis(250));
        poller.poll(&mut snap);
        anim.step(&snap, 0.033);
        let t0 = Instant::now();
        for _ in 0..n {
            anim.step(&snap, 0.033);
            renderer.render(&anim, &snap);
        }
        let elapsed = t0.elapsed();
        let ms_per_frame = elapsed.as_secs_f64() * 1000.0 / n as f64;
        let rss_mb = read_self_rss_mb().unwrap_or(0.0);
        println!(
            "bench: {n} frames in {:.1} ms ({:.2} ms/frame), RSS = {:.1} MB",
            elapsed.as_secs_f64() * 1000.0,
            ms_per_frame,
            rss_mb
        );
        return;
    }

    // Live DRM/KMS mode
    let mut display = match DrmDisplay::open(
        &cfg.display.drm_device,
        &cfg.display.connector,
        cfg.display.rotation,
        cfg.display.brightness,
    ) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("monolith: {e}");
            std::process::exit(1);
        }
    };

    let poll_interval = Duration::from_millis(cfg.sensors.poll_ms);
    let hist_period_s = (cfg.sensors.history_push_ms as f32 / 1000.0).max(0.1);
    let active_frame_interval = Duration::from_secs_f64(1.0 / cfg.display.fps as f64);
    let idle_frame_interval = Duration::from_secs_f64(1.0 / cfg.display.fps_idle as f64);
    let graph_interval = if cfg.display.graph_fps > 0 {
        Some(Duration::from_secs_f64(1.0 / cfg.display.graph_fps as f64))
    } else {
        None
    };

    // Prime sensors immediately so the first visible frame has live data
    poller.poll(&mut snap);
    std::thread::sleep(Duration::from_millis(120));
    poller.poll(&mut snap);
    anim.graph_scroll = if graph_interval.is_some() { 0.0 } else { 1.0 };
    anim.step(&snap, 1.0);
    renderer.render(&anim, &snap);
    // Blit initial full frame to back slot (remaining dirty=1 syncs other slot on next flip)
    let (pm, dirty) = renderer.pixmap_and_dirty_mut();
    if let Err(e) = display.present_dirty(pm, dirty) {
        eprintln!("monolith: initial present failed: {e}");
        std::process::exit(1);
    }

    let screen_locked = Arc::new(AtomicBool::new(false));
    let suspended = Arc::new(AtomicBool::new(false));
    if cfg.display.blank_on_lock || (cfg.rgb.enabled && cfg.rgb.blank_on_lock) {
        screen_lock::spawn_lock_watcher(Arc::clone(&screen_locked), &RUNNING);
    }
    screen_lock::spawn_sleep_watcher(Arc::clone(&suspended), &RUNNING);

    let rgb_telemetry = Arc::new(Mutex::new(RgbTelemetry {
        cpu_temp_c: snap.cpu_temp.unwrap_or(50.0),
        gpu_temp_c: snap.gpu_temp.unwrap_or(44.0),
        cpu_pct: snap.cpu_pct,
        gpu_pct: snap.gpu_pct,
        valid: true,
    }));
    let rgb_handle = rgb::spawn_rgb_worker(
        cfg.rgb.clone(),
        Arc::clone(&rgb_telemetry),
        Arc::clone(&screen_locked),
        Arc::clone(&suspended),
        &RUNNING,
    );

    let mut is_blanked = false;
    let mut last_poll = Instant::now();
    let mut last_hist_push = last_poll;
    let mut last_graph_frame = last_poll;
    let mut last_frame = last_poll;
    let mut last_sec = chrono::Local::now().second();

    while RUNNING.load(Ordering::Relaxed) {
        let should_blank = suspended.load(Ordering::Relaxed)
            || (cfg.display.blank_on_lock && screen_locked.load(Ordering::Relaxed));
        if should_blank {
            if !is_blanked {
                eprintln!("monolith: screen locked/suspended, DPMS off & pausing");
                display.blank_and_off();
                is_blanked = true;
            }
            std::thread::sleep(Duration::from_millis(250));
            continue;
        } else if is_blanked {
            eprintln!("monolith: screen unlocked/resumed, waking display");
            // Retry briefly in case HDMI link training is still settling after suspend
            let mut wake_err = None;
            for attempt in 0..4 {
                match display.wake_up() {
                    Ok(()) => {
                        wake_err = None;
                        break;
                    }
                    Err(e) => {
                        wake_err = Some(e);
                        if attempt < 3 && RUNNING.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(250));
                        }
                    }
                }
            }
            if let Some(e) = wake_err {
                eprintln!("monolith: {e}");
                std::process::exit(1);
            }
            is_blanked = false;
            poller.poll(&mut snap);
            if let Ok(mut t) = rgb_telemetry.lock() {
                t.cpu_temp_c = snap.cpu_temp.unwrap_or(t.cpu_temp_c);
                t.gpu_temp_c = snap.gpu_temp.unwrap_or(t.gpu_temp_c);
                t.cpu_pct = snap.cpu_pct;
                t.gpu_pct = snap.gpu_pct;
                t.valid = true;
            }
            anim.graph_scroll = if graph_interval.is_some() { 0.0 } else { 1.0 };
            anim.step(&snap, 1.0);
            renderer.render(&anim, &snap);
            let (pm, dirty) = renderer.pixmap_and_dirty_mut();
            if let Err(e) = display.present_dirty(pm, dirty) {
                eprintln!("monolith: wake present failed: {e}");
                std::process::exit(1);
            }
            last_poll = Instant::now();
            last_hist_push = last_poll;
            last_graph_frame = last_poll;
            last_frame = last_poll;
            last_sec = chrono::Local::now().second();
            continue;
        }

        let now = Instant::now();
        let mut flags = DirtyFlags::default();

        if now.duration_since(last_poll) >= poll_interval {
            flags.poll = poller.poll(&mut snap);
            if flags.poll.history {
                last_hist_push = now;
                last_graph_frame = now;
                anim.graph_scroll = if graph_interval.is_some() { 0.0 } else { 1.0 };
            }
            if let Ok(mut t) = rgb_telemetry.lock() {
                t.cpu_temp_c = snap.cpu_temp.unwrap_or(t.cpu_temp_c);
                t.gpu_temp_c = snap.gpu_temp.unwrap_or(t.gpu_temp_c);
                t.cpu_pct = snap.cpu_pct;
                t.gpu_pct = snap.gpu_pct;
                t.valid = true;
            }
            last_poll = now;
        } else if let Some(g_int) = graph_interval {
            if now.duration_since(last_graph_frame) >= g_int {
                anim.graph_scroll =
                    (now.duration_since(last_hist_push).as_secs_f32() / hist_period_s).clamp(0.0, 1.0);
                flags.graph_scroll = true;
                last_graph_frame = now;
            }
        }

        let sec = chrono::Local::now().second();
        if sec != last_sec {
            last_sec = sec;
            flags.clock = true;
        }

        let dt = now.duration_since(last_frame).as_secs_f32().clamp(0.001, 0.25);
        flags.anim = anim.step(&snap, dt);

        if flags.any() {
            renderer.render_dirty(&anim, &snap, flags);
            let (pm, dirty) = renderer.pixmap_and_dirty_mut();
            if let Err(e) = display.present_dirty(pm, dirty) {
                eprintln!("monolith: present failed: {e}");
                std::process::exit(1);
            }
            last_frame = Instant::now();
        }

        // Adaptive FPS: boost to full 60 FPS under CPU/GPU load, 30 FPS when idle, sleep when settled
        let busy = snap.cpu_pct >= cfg.display.active_threshold
            || snap.gpu_pct >= cfg.display.active_threshold;
        let frame_interval = if busy {
            active_frame_interval
        } else {
            idle_frame_interval
        };

        let next_poll = last_poll + poll_interval;
        let mut wake_at = if flags.anim.any() {
            (last_frame + frame_interval).min(next_poll)
        } else {
            next_poll.min(Instant::now() + Duration::from_millis(100))
        };
        if let Some(g_int) = graph_interval {
            wake_at = wake_at.min(last_graph_frame + g_int);
        }
        let now2 = Instant::now();
        if wake_at > now2 {
            std::thread::sleep(wake_at - now2);
        }
    }

    eprintln!("monolith: shutting down, blanking display");
    display.blank_and_off();
    if let Some(h) = rgb_handle {
        let _ = h.join();
    }
}

fn read_self_rss_mb() -> Option<f64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: f64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb / 1024.0);
        }
    }
    None
}
