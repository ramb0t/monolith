# Monolith

Low-overhead native Rust **DRM/KMS hardware telemetry display** and **chassis RGB daemon** for Linux.

Designed to drive an internal 8.8" `480×1920@60Hz` HDMI case display on an otherwise idle AMD iGPU (`HDMI-A-3`) **completely isolated from KDE Plasma / KWin** — so no windows, popups, games, or mouse cursors ever reach the case screen — while simultaneously driving motherboard ARGB and DDR5 DRAM lighting over native `hidraw` and `i2c-dev` with no browser, no Python runtime, and no OpenRGB daemon.

> **Scope note:** Monolith is built around my specific Linux desktop hardware (`480×1920` portrait HDMI panel on an AMD Ryzen iGPU + NVIDIA dGPU, `it8696` Super I/O, Gigabyte `IT5711` ARGB, and ENE DDR5 DRAM). It is shared as a clean, hackable reference implementation rather than a universal plug-and-play utility — expect to adjust `config.toml`, `10-drm-devices.conf`, and `CPUAffinity` in `monolith.service` for your own rig.

<p align="center">
  <img src="docs/preview.png" alt="Monolith live telemetry preview" width="220" />
</p>

See [CHANGELOG.md](CHANGELOG.md) for release history (current: **v0.3.0**).

---

## Features & Footprint

- **True OS-level display isolation**: Pins `kwin_wayland` strictly to the discrete GPU (`RTX 3060`) so the AMD iGPU (`HDMI-A-3`) is invisible to the desktop and never incurs cross-GPU compositing blits.
- **Silky 30→60 FPS vector telemetry**:
  - Pre-rendered obsidian/teal card layout (`tiny-skia` + embedded JetBrains Mono via cached `fontdue` glyphs).
  - Per-band dirty rendering + double-buffered persistently-`mmap`ed `XRGB8888` dumb buffers with strictly forward write-combining row blits and tear-free vsynced page flips.
  - Adaptive framerate: smooth **30 FPS** when idle, boosts to **60 FPS** under CPU/GPU load, sleeps completely when settled.
  - Displays live clock, CPU % / temp / clock / CCD0+CCD1 temps / PPT watts / 4×8 core heatmap / sparkline, GPU % / temp / watts / VRAM / fan % / sparkline, dedicated **COOLING** card (animated 240° PWM duty radial arc gauges + RPM for AIO pump, rad, case avg, and VRM fan + VRM temp), Memory GiB + % + DDR5 DIMM temps, Ethernet ↓/↑ sparklines, and Root disk usage + NVMe drive temps + physical-disk-only Read/Write MB/s (excludes `dm-*` / `zram*` double-counting).
  - Smooth monotone cubic (Fritsch–Carlson) sparklines sampled at **4 Hz** (60 s rolling window) with seamless sub-pixel oscilloscope scrolling (`graph_fps = 8`, ~0.9 px/frame) and eased autoscale ceilings.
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

No C `-devel` headers are required — DRM ioctls are pure Rust, and `libnvidia-ml.so.1` / `libdbus-1.so.3` are loaded dynamically at runtime.

### Quick install / update
```bash
./install.sh            # builds release binaries, installs service, rgb symlink, KWin drop-in & udev rules
```

Options: `./install.sh --no-build`, `--no-kwin`, `--no-udev` (skips `sudo`).
If this is your first install (or `10-drm-devices.conf` changed), **log out and back in** (or reboot) so KWin releases `card0` and `monolith.service` starts automatically on `HDMI-A-3`.

> **RGB permissions:** [`60-monolith-rgb.rules`](60-monolith-rgb.rules) grants minimal unprivileged `uaccess` ACLs on `/dev/hidraw*` (`048d:5711`) and the PIIX4 port 0 `/dev/i2c-*` bus — no OpenRGB packages required (`i2c-dev` is already loaded by `i2c-tools`/`ddcutil`).

### Offline preview & benchmark (leaves live service untouched)
```bash
./target/release/monolith --version
./target/release/monolith --preview /tmp/monolith-preview.png
./target/release/monolith --bench 120
```

### Uninstall
```bash
./uninstall.sh          # removes service, rgb symlink, KWin drop-in & udev rule
./uninstall.sh --purge  # also removes ~/.local/state/monolith/rgb.toml
```

*(Adjust [`10-drm-devices.conf`](10-drm-devices.conf) if your discrete GPU sits at a different PCI address — check `ls -la /dev/dri/by-path/` — and adjust or remove `CPUAffinity=15 31` in [`monolith.service`](monolith.service) if your CPU has fewer than 16 cores / 32 threads.)*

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
| `[display]` | `rotation` | `0` | Panel rotation (`0`, `90`, `180`, `270`) |
| `[display]` | `brightness` | `90` | Software brightness `0..100` |
| `[display]` | `fps` / `fps_idle` | `60` / `30` | Active vs idle bar animation target FPS |
| `[display]` | `graph_fps` | `8` | Smooth oscilloscope scroll rate for active sparklines (`0` = sample rate only) |
| `[display]` | `active_threshold` | `15.0` | CPU or GPU % threshold to boost to `fps` |
| `[display]` | `blank_on_lock` | `true` | DPMS-off & pause polling on screen lock |
| `[sensors]` | `eth_interface` | `"enp8s0"` | Network interface for ↓/↑ graphs |
| `[sensors]` | `cpu_fan` / `pump_fan` / `vrm_fan` | `it8696/fan1`, `fan5`, `fan2` | Rad, AIO pump, and VRM fan hwmon channels |
| `[sensors]` | `case_fans` | `it8696/fan3,4,6` | Case fan hwmon channels (averaged) |
| `[sensors]` | `vrm_temp` | `"it8696/temp5"` | Motherboard VRM MOS temperature channel |
| `[sensors]` | `poll_ms` / `history_push_ms` | `250` / `250` | Fast sensor poll & sparkline sample intervals (ms) |
| `[sensors]` | `history_size` | `240` | Sparkline sample buffer (240 @ 4 Hz = 60 s window) |
| `[rgb]` | `enabled` | `true` | Enable integrated chassis RGB worker |
| `[rgb]` | `default_profile` | `"ambient"` | Initial profile if no saved state exists |
| `[rgb]` | `blank_on_lock` | `true` | Turn off RGB on screen lock / suspend |
| `[rgb]` | `dled1` / `dled2` / `dled3` | `24` / `0` / `24` | Physical ARGB LED counts per header |
| `[rgb]` | `update_hz` | `12.0` | RGB animation tick rate (1–30 Hz; skipped when static) |
| `[rgb]` | `dram_min_interval_s` | `0.25` | Minimum interval between SMBus DRAM writes |

---

## RGB CLI (`rgb`)

Profiles: `ambient` *(default — circadian warm palette + subtle thermal shift)*, `monolith` *(obsidian & emerald-teal matching the display, shifting teal → amber → coral under load)*, `telemetry` *(DRAM+VRM = CPU, bottom fans = GPU, rad/rear = blend)*, `comfy`, `focus`, `night`, `off`.
State persists in `~/.local/state/monolith/rgb.toml`.

```bash
rgb                                       # live status, temps, swatches, devices
rgb list                                  # list all profiles
rgb ambient | monolith | telemetry | comfy | focus | night | off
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

---

## License

- Source code: [MIT](LICENSE)
- Bundled fonts (`assets/fonts/JetBrainsMono-*.ttf`): [SIL Open Font License 1.1](assets/fonts/OFL.txt) (JetBrains Mono)
