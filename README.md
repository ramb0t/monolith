# Monolith

Low-overhead native Rust **DRM/KMS hardware telemetry display** and **chassis RGB daemon** for Linux.

Designed to drive an internal 8.8" `480×1920@60Hz` HDMI case display on an otherwise idle AMD iGPU (`HDMI-A-3`) **completely isolated from KDE Plasma / KWin** — so no windows, popups, games, or mouse cursors ever reach the case screen — while simultaneously driving motherboard ARGB and DDR5 DRAM lighting over native `hidraw` and `i2c-dev` with no browser, no Python runtime, and no OpenRGB daemon.

See [CHANGELOG.md](CHANGELOG.md) for release history (current: **v0.2.0**).

---

## Features & Footprint

- **True OS-level display isolation**: Pins `kwin_wayland` strictly to the discrete GPU (`RTX 3060`) so the AMD iGPU (`HDMI-A-3`) is invisible to the desktop and never incurs cross-GPU compositing blits.
- **Silky 30→60 FPS vector telemetry**:
  - Pre-rendered obsidian/teal card layout (`tiny-skia` + embedded JetBrains Mono via cached `fontdue` glyphs).
  - Per-band dirty rendering + double-buffered persistently-`mmap`ed `XRGB8888` dumb buffers with strictly forward write-combining row blits and tear-free vsynced page flips.
  - Adaptive framerate: smooth **30 FPS** when idle, boosts to **60 FPS** under CPU/GPU load, sleeps completely when settled.
  - Displays live clock, CPU % / temp / clock / PPT watts / fan RPM / 4×8 CCD0+CCD1 per-core heatmap / sparkline, GPU % / temp / watts / VRAM / sparkline, Memory GiB + %, Ethernet ↓/↑ sparklines, and Root disk usage + physical-disk-only Read/Write MB/s (excludes `dm-*` / `zram*` double-counting).
- **Integrated chassis RGB (`[rgb]`, optional)**:
  - Runs on a decoupled background thread (`monolith-rgb`) with `Condvar` wakeup and `poll(2)`-driven Unix socket IPC — never blocks display vsync and does zero work on static profiles.
  - **Gigabyte B850M AORUS PRO WIFI7 (`IT5711`, `048d:5711`)** over `hidraw`: `D_LED1` (24 LEDs, bottom intake fans), `D_LED3` (24 LEDs: `0–11` CPU waterblock/VRM, `12–23` top rad + rear exhaust), plus onboard `Accent`, `Logo`, `12V`.
  - **2× ENE DDR5 DRAM** (`0x71`, `0x73` on `SMBus PIIX4 adapter port 0 at 0b00`, 8 LEDs each) with `AUDA0-` signature check, Micron safety guard, coalesced SMBus block writes, and per-device fault isolation.
- **Zero-interference scheduling & power**:
  - Pinned to a single CCD1 core (`CPUAffinity=15 31`, leaving CCD0’s 96 MB 3D V-Cache untouched) at `Nice=15` / `SCHED_BATCH`.
  - Watches `org.freedesktop.ScreenSaver.ActiveChanged` + `org.freedesktop.login1.Manager.PrepareForSleep` via `libdbus-1` to DPMS-off `HDMI-A-3`, turn off chassis RGB, and pause polling on screen lock, suspend, or exit.
- **Measured footprint**: **~38 MB RSS** total, **~0.3–1.5% of 1 CCD1 core** (~0.02–0.05% total system CPU), **0% RTX 3060 render/VRAM overhead**.

---

## Architecture

```text
  RTX 3060 (card1) ──▶ KWin Wayland ──▶ DP-4 & DP-5 (desktop monitors)

  AMD 610M (card0) ──▶ monolith (CCD1 core 15/31, Nice 15, SCHED_BATCH)
                         ├── DRM/KMS double-buffered dumb buffers ──▶ HDMI-A-3 (480×1920@60Hz)
                         ├── Native sensors (/proc, /sys/hwmon, libnvidia-ml.so.1)
                         ├── D-Bus watchers (ScreenSaver lock + logind PrepareForSleep)
                         └── RGB worker + poll() Unix socket IPC ($XDG_RUNTIME_DIR/monolith-rgb.sock)
                               ├── /dev/hidraw* (Gigabyte IT5711)
                               └── /dev/i2c-*   (ENE DDR5 DRAM)
```

---

## Build & Install

### 1. Build binaries
No C `-devel` headers are required — DRM ioctls are pure Rust, and `libnvidia-ml.so.1` / `libdbus-1.so.3` are loaded dynamically at runtime.

```bash
cargo build --release --bin monolith --bin rgb
ln -sf ~/Dev/Personal/monolith/target/release/rgb ~/.local/bin/rgb
```

Verify version, benchmark, or render an offline PNG preview without touching the live service:

```bash
./target/release/monolith --version
./target/release/monolith --preview /tmp/monolith-preview.png
./target/release/monolith --bench 120
```

### 2. Isolate the AMD iGPU from KDE Plasma (KWin)
Create `~/.config/systemd/user/plasma-kwin_wayland.service.d/10-drm-devices.conf`:

```ini
# KWIN_DRM_DEVICES splits on ':', so symlink the stable by-path PCI device to a
# colon-free runtime path before launching kwin_wayland.
[Service]
ExecStartPre=/usr/bin/ln -sfn /dev/dri/by-path/pci-0000:01:00.0-card %t/kwin-drm-nvidia
Environment=KWIN_DRM_DEVICES=%t/kwin-drm-nvidia
```

*(Adjust `pci-0000:01:00.0-card` if your discrete GPU sits at a different PCI address; check `ls -la /dev/dri/by-path/`.)*

### 3. Install & enable the systemd user service

```bash
cp monolith.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable monolith.service
```

Log out and back in (or reboot) so KWin releases `card0` and `monolith.service` starts automatically.

> **RGB permissions:** Unprivileged access to `/dev/hidraw*` and `/dev/i2c-*` uses the `uaccess` ACLs provided by `openrgb-udev-rules` (standard Fedora package).

---

## Configuration (`config.toml`)

All runtime settings live in [`config.toml`](config.toml). Restart the service after editing:

```bash
systemctl --user restart monolith
```

| Section | Key | Default | Description |
|---|---|---|---|
| `[display]` | `drm_device` | `pci-0000:11:00.0-card` | Stable by-path DRM card for the case screen |
| `[display]` | `connector` | `"HDMI-A-3"` | DRM connector name (`""` = first connected) |
| `[display]` | `rotation` | `180` | Panel rotation (`0`, `90`, `180`, `270`) |
| `[display]` | `brightness` | `90` | Software brightness `0..100` |
| `[display]` | `fps` / `fps_idle` | `60` / `30` | Active vs idle animation target FPS |
| `[display]` | `active_threshold` | `15.0` | CPU or GPU % threshold to boost to `fps` |
| `[display]` | `blank_on_lock` | `true` | DPMS-off & pause polling on screen lock |
| `[sensors]` | `eth_interface` | `"enp8s0"` | Network interface for ↓/↑ graphs |
| `[sensors]` | `cpu_fan` | `"it8628/fan1"` | `chip/fan` hwmon channel for RPM readout |
| `[sensors]` | `poll_ms` | `250` | Fast sensor poll interval (ms) |
| `[rgb]` | `enabled` | `true` | Enable integrated chassis RGB worker |
| `[rgb]` | `default_profile` | `"ambient"` | Initial profile if no saved state exists |
| `[rgb]` | `blank_on_lock` | `true` | Turn off RGB on screen lock / suspend |
| `[rgb]` | `dled1` / `dled2` / `dled3` | `24` / `0` / `24` | Physical ARGB LED counts per header |
| `[rgb]` | `update_hz` | `4.0` | RGB animation tick rate (skipped when static) |
| `[rgb]` | `dram_min_interval_s` | `0.65` | Minimum interval between SMBus DRAM writes |

---

## RGB CLI (`rgb`)

Profiles: `ambient` *(default — circadian warm palette + subtle thermal shift)*, `telemetry` *(DRAM+VRM = CPU, bottom fans = GPU, rad/rear = blend)*, `comfy`, `focus`, `night`, `off`.
State persists in `~/.local/state/monolith/rgb.toml`.

```bash
rgb                                       # live status, temps, swatches, devices
rgb list                                  # list all profiles
rgb ambient | telemetry | comfy | focus | night | off
rgb next --notify                         # cycle profiles (bind to a KDE shortcut)
rgb toggle --notify                       # toggle off / last active profile
rgb dim | bright                          # step brightness -/+15%
rgb brightness 80                         # set brightness (10–150%, or +15 / -15)
rgb preview ambient --hour 14 --cpu 84    # preview any hour/temp for 8s
rgb --version
```

---

## Service Control & Troubleshooting

```bash
systemctl --user status  monolith
systemctl --user restart monolith
systemctl --user stop    monolith
journalctl --user -u monolith -f
```

- **Check CCD1 affinity & priority**: `taskset -cp $(pidof monolith)` → `15,31`, `ps -o pid,ni,cls,rss -p $(pidof monolith)` → `NI=15`, `CLS=B`.
- **Reverting KWin isolation** (hand `HDMI-A-3` back to KDE Plasma):
  ```bash
  systemctl --user disable --now monolith
  rm ~/.config/systemd/user/plasma-kwin_wayland.service.d/10-drm-devices.conf
  systemctl --user daemon-reload
  # then log out and back in
  ```
- **Experimental 60 FPS iGPU Shader PoC**: See [`docs/igpu-gles-notes.md`](docs/igpu-gles-notes.md) for benchmarks and how to run `gl_poc`.
