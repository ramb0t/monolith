# Monolith

Native Rust DRM/KMS hardware telemetry display for the 8.8" internal HDMI screen (`480×1920@60Hz`)
connected to the AMD Radeon 610M iGPU (`HDMI-A-3`), completely isolated from KDE Plasma / KWin.

## Architecture

- **Desktop isolation**: `~/.config/systemd/user/plasma-kwin_wayland.service.d/10-drm-devices.conf`
  symlinks `/dev/dri/by-path/pci-0000:01:00.0-card` to a colon-free runtime path (`%t/kwin-drm-nvidia`,
  since `KWIN_DRM_DEVICES` splits on `:`) and pins `kwin_wayland` strictly to the NVIDIA RTX 3060.
  KWin never touches the AMD iGPU (`pci-0000:11:00.0-card` / `HDMI-A-3`), so no apps, games,
  popups, or mouse cursors can ever reach the 8.8" display.
- **Direct DRM/KMS output**: Double-buffered `XRGB8888` persistently-mapped dumb buffers with
  dirty-row forward write-combining blits, tear-free vsynced page flips, software brightness
  dimming, and `0/90/180/270°` rotation. Blanks & sets DPMS Off on exit.
- **Vector renderer**: `tiny-skia` + cached `fontdue` glyphs with per-band dirty rendering, smooth
  adaptive bar easing (**30 FPS idle / 60 FPS active** with adaptive sleep when settled),
  gradient-filled area sparklines with live peak scale badges, and thermal-reactive temperatures.
- **Zero-subprocess sensors**: Direct `/proc` & `/sys/class/hwmon` reads (physical disks only,
  excluding `dm-*` / `zram*`) + dynamic `libnvidia-ml.so.1` FFI.
- **Zero-interference scheduling & idle power**: `monolith.service` pins to a single CCD1 core
  (`CPUAffinity=15 31`, off CCD0's 3D V-Cache) with `Nice=15` and `CPUSchedulingPolicy=batch`, and
  watches `org.freedesktop.ScreenSaver.ActiveChanged` via `libdbus-1` to blank/DPMS-off `HDMI-A-3`
  and pause polling when the desktop locks.

## Build & Preview

```bash
cargo build --release
./target/release/monolith --preview /tmp/monolith-preview.png
./target/release/monolith --bench 120
```

## Service Control

```bash
systemctl --user status  monolith
systemctl --user restart monolith
systemctl --user stop    monolith
journalctl --user -u monolith -f
```

Edit `config.toml` (brightness, rotation, fps, labels, interfaces) and run
`systemctl --user restart monolith`.

## Reverting KWin Isolation

To hand `HDMI-A-3` back to KDE Plasma:

```bash
systemctl --user disable --now monolith
rm ~/.config/systemd/user/plasma-kwin_wayland.service.d/10-drm-devices.conf
systemctl --user daemon-reload
# then log out and back in
```
