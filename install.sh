#!/usr/bin/env bash
# Idempotent installer for Monolith (DRM/KMS telemetry display + chassis RGB daemon).
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DO_BUILD=1
DO_KWIN=1
DO_UDEV=1

usage() {
    cat <<'EOF'
Usage: ./install.sh [OPTIONS]

Build and install Monolith user service, `rgb` CLI symlink, KWin GPU isolation
drop-in, and udev rules for unprivileged RGB hardware access.

Options:
  --no-build   Skip `cargo build --release`
  --no-kwin    Skip installing KWin GPU isolation drop-in
  --no-udev    Skip installing /etc/udev/rules.d/60-monolith-rgb.rules (no sudo)
  -h, --help   Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --no-build) DO_BUILD=0 ;;
        --no-kwin)  DO_KWIN=0 ;;
        --no-udev)  DO_UDEV=0 ;;
        -h|--help)  usage; exit 0 ;;
        *) echo "install.sh: unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

if [[ $DO_BUILD -eq 1 ]]; then
    echo "==> Building release binaries (monolith, rgb)..."
    cargo build --release --manifest-path "$REPO_DIR/Cargo.toml" --bin monolith --bin rgb
fi

echo "==> Installing rgb CLI symlink -> ~/.local/bin/rgb"
mkdir -p "$HOME/.local/bin"
ln -sfn "$REPO_DIR/target/release/rgb" "$HOME/.local/bin/rgb"

echo "==> Installing systemd user unit -> ~/.config/systemd/user/monolith.service"
mkdir -p "$HOME/.config/systemd/user"
sed "s|%h/Dev/Personal/monolith|$REPO_DIR|g" "$REPO_DIR/monolith.service" \
    > "$HOME/.config/systemd/user/monolith.service"

KWIN_CHANGED=0
if [[ $DO_KWIN -eq 1 ]]; then
    KWIN_DIR="$HOME/.config/systemd/user/plasma-kwin_wayland.service.d"
    KWIN_DST="$KWIN_DIR/10-drm-devices.conf"
    mkdir -p "$KWIN_DIR"
    if [[ ! -f "$KWIN_DST" ]] || ! cmp -s "$REPO_DIR/10-drm-devices.conf" "$KWIN_DST"; then
        echo "==> Installing KWin GPU isolation drop-in -> $KWIN_DST"
        install -m 0644 "$REPO_DIR/10-drm-devices.conf" "$KWIN_DST"
        KWIN_CHANGED=1
    else
        echo "==> KWin GPU isolation drop-in already up to date"
    fi
fi

if [[ $DO_UDEV -eq 1 ]]; then
    UDEV_SRC="$REPO_DIR/60-monolith-rgb.rules"
    UDEV_DST="/etc/udev/rules.d/60-monolith-rgb.rules"
    if [[ ! -f "$UDEV_DST" ]] || ! cmp -s "$UDEV_SRC" "$UDEV_DST"; then
        echo "==> Installing udev rule -> $UDEV_DST (requires sudo)"
        sudo install -m 0644 "$UDEV_SRC" "$UDEV_DST"
        sudo udevadm control --reload-rules
        sudo udevadm trigger -s i2c-dev -s hidraw
    else
        echo "==> udev rule $UDEV_DST already up to date"
    fi
fi

echo "==> Reloading and enabling monolith.service"
systemctl --user daemon-reload
systemctl --user enable monolith.service

if [[ $KWIN_CHANGED -eq 1 ]]; then
    echo ""
    echo "Installed! KWin GPU isolation drop-in was updated — log out and back in (or reboot)"
    echo "so KWin releases the AMD iGPU and monolith.service starts on HDMI-A-3."
else
    systemctl --user restart monolith.service
    echo ""
    echo "Installed and restarted monolith.service."
    systemctl --user status monolith.service --no-pager -n 6 || true
fi
