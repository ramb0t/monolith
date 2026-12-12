# Changelog

All notable changes to Monolith are documented in this file.
Versioning follows [Semantic Versioning](https://semver.org/).

## [0.3.0] - 2026-12-12

### Added
- Standalone minimal udev rule (`60-monolith-rgb.rules`) for `IT5711` (`048d:5711`) and AMD PIIX4 port 0 SMBus so `openrgb` / `openrgb-udev-rules` are no longer required.
- Tracked `10-drm-devices.conf` KWin GPU isolation drop-in in the repo.
- Idempotent `./install.sh` and `./uninstall.sh` scripts (with `--no-build`, `--no-kwin`, `--no-udev`, and `--purge` flags).
- **Cooling, Memory & Drive thermal telemetry**:
  - Dedicated **COOLING** card with four 240° animated radial arc gauges (`PUMP`, `RAD`, `CASE`, `VRM`) plus VRM MOS temperature (`temp5`), readable at a distance via effort-graded teal → amber → coral arcs, outer glow halos, live tip dots, scale ticks, center duty `%`, and secondary RPM readouts.
  - Hardware PWM duty-cycle polling (`pwm1`–`pwm6` paired automatically with each configured `fan*` hwmon channel, with automatic max-RPM fallback when PWM sysfs is unavailable) and full-ring coral fault alerting on AIO pump failure (`< 400 RPM`).
  - Auto-discovered DDR5 DIMM temperatures (`spd5118`) in the **MEM** card header, NVMe Composite drive temperatures (`nvme0`/`nvme1`) in the **DISK** card header, `k10temp` CCD0/CCD1 die temperatures in the **CPU** card, and NVML GPU fan % in the **GPU** card.
- **New `monolith` RGB profile**: Matches the display's obsidian & emerald-teal theme (`#1e8c7a` ↔ `#2ed4b0`) at idle with orbital drift and subtle circadian brightness, shifting per-zone (DRAM+VRM = CPU, bottom fans = GPU, rad/rear = blend) through display amber (`#f2b242`) and coral (`#f05c56`) under thermal/utilization load.
- **Smoother, higher-frequency sparklines**:
  - Increased history sampling 4× from 1 Hz to **4 Hz** (`history_push_ms = 250`, `history_size = 240` for a 60 s window).
  - Replaced polygonal sparklines with overshoot-free monotone cubic Hermite (Fritsch–Carlson) curves, seamless de Casteljau sub-pixel oscilloscope scrolling (`graph_fps = 8`, ~0.9 px/frame), eased autoscale ceilings, and flat-series skip optimization.

### Improved & Fixed
- **Smoother, glitch-free chassis RGB animations**:
  - Replaced stateless `t / period` phase calculations with monotonic `Phases` accumulators (`drift`, `breath`, `cpu`, `gpu`) so load changes never cause phase-whip jumps.
  - Switched telemetry smoothing to a time-normalized EMA (`tau ≈ 2.5 s`) invariant to `update_hz`, and bumped defaults to `update_hz = 12.0` and `dram_min_interval_s = 0.25`.
  - Kept onboard IT5711 single LEDs steady and added a 4-LSB deadband (except pure-black edges) in `It5711::write_single` to avoid unnecessary `0xCC 0x28` `ApplyEffect` packets that briefly glitch ARGB strips.
  - Added 3× retry with 30 ms settle delay when verifying ENE DDR5 DRAM signatures over SMBus during startup/resume contention.
- **Recalibrated GPU & DRAM telemetry response**:
  - Tuned `[rgb]` GPU thermal range to `42–66 °C` (`ambient_gpu_start_c = 54 °C`) to match real RTX 3060 under-fan thermals, and blended 25% utilization into `telemetry` color stops so burst loads react immediately while residual heat stays visible.
  - Replaced warm-white DRAM tip blending in `telemetry` mode with a saturated depth gradient so hot DRAM LEDs reach deep crimson alongside the CPU block.
  - Gently lowered on-screen GPU thermal tinting to `64 °C` warn / `76 °C` hot while keeping CPU, VRM, DDR5, and NVMe at real safety thresholds.

## [0.2.0] - 2026-12-12

### Added
- **Integrated chassis RGB daemon (`[rgb]`)** running on a decoupled background thread with zero extra Cargo dependencies:
  - Direct Linux `hidraw` driver for Gigabyte B850M AORUS PRO WIFI7 (`IT5711`, `048d:5711`): `D_LED1`, `D_LED2`, `D_LED3`, plus onboard `Accent`, `Logo`, and `12V`.
  - Direct `i2c-dev` SMBus driver for ENE DDR5 DRAM (`0x71`, `0x73`) with `AUDA0-` signature verification and Micron safety skip.
  - Circadian, thermal/load-reactive, and fixed lighting profiles (`ambient`, `telemetry`, `comfy`, `focus`, `night`, `off`) with state persistence in `~/.local/state/monolith/rgb.toml`.
  - Lightweight native `rgb` CLI (`src/bin/rgb.rs`) communicating over `$XDG_RUNTIME_DIR/monolith-rgb.sock`.
- **Suspend/resume & lock-screen power management**:
  - Watches `org.freedesktop.ScreenSaver.ActiveChanged` (session D-Bus) and `org.freedesktop.login1.Manager.PrepareForSleep` (system D-Bus) via `libdbus-1.so.3` to DPMS-off `HDMI-A-3`, black out chassis RGB, and pause polling while locked or suspended.
  - Automatic USB HID / SMBus re-open on resume and HDMI wake retry.
- **Zero-interference CPU scheduling**: Pinned `monolith.service` to a single CCD1 core (`CPUAffinity=15 31`, off CCD0's 96 MB 3D V-Cache) with `Nice=15` and `CPUSchedulingPolicy=batch`.
- **Radeon 610M OpenGL ES 2.0 PoC** (`src/bin/gl_poc.rs` + `docs/igpu-gles-notes.md`): 60 FPS full-screen hardware shader experiment over DRM + GBM + EGL.
- `--version` / `-V` flags on `monolith` and `rgb`.

### Optimized & Fixed
- **Per-band dirty rendering & double-buffer dirty-row blitting**: Adaptive **30 FPS idle / 60 FPS active** animations with persistent DRM dumb-buffer `mmap` and strictly forward write-combining row blits (~1.3% of 1 core steady-state, ~38 MB RSS).
- **RGB efficiency & fault isolation**:
  - Replaced `rgb-ipc` 40 ms busy-poll loop with `poll(2)` (zero idle wakeups) and added a `Condvar` to wake `monolith-rgb` instantly on CLI commands while skipping redraws on static profiles (`focus`, `night`, `off`).
  - Coalesced contiguous dirty ENE DRAM LEDs into single SMBus block writes (up to 8× fewer I2C transactions).
  - Isolated transient SMBus NACK errors per device so a DRAM bus glitch never tears down or resets the healthy IT5711 HID controller.
  - Fixed `rgb brightness +N / -N` percentage delta parsing and ensured `rgb-ipc` joins cleanly on shutdown to remove the Unix socket.
  - Added `dbus_threads_init_default()` before opening D-Bus connections from concurrent watcher threads.

## [0.1.0] - 2026-12-12

### Added
- Initial native Rust DRM/KMS telemetry display for 8.8" portrait (`480×1920@60Hz`) internal HDMI panels connected to the AMD Radeon 610M iGPU (`HDMI-A-3`), isolated from KDE Plasma / KWin via `KWIN_DRM_DEVICES`.
- Zero-subprocess Linux sensor poller (`/proc/stat` total + 32 cores, `cpufreq`, cached `k10temp`/`amdgpu`/`it8628` hwmon, `/proc/meminfo`, `/proc/net/dev`, `statvfs`, physical-disk-only `/proc/diskstats`, and dynamic `libnvidia-ml.so.1` FFI).
- `tiny-skia` vector renderer with embedded JetBrains Mono fonts, cached `fontdue` glyphs, 4×8 CCD0/CCD1 core heatmap, rounded gradient bars, thermal-reactive temperatures, and gradient-filled auto-scaling sparklines.
- `--preview` PNG export and `--bench` frame timing modes.
