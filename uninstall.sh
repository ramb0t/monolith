#!/usr/bin/env bash
# Clean uninstaller for Monolith (reverts user service, CLI symlink, KWin isolation, and udev rule).
set -euo pipefail

DO_UDEV=1
DO_PURGE=0

usage() {
    cat <<'EOF'
Usage: ./uninstall.sh [OPTIONS]

Stop and remove Monolith systemd unit, `rgb` CLI symlink, KWin GPU isolation
drop-in, and udev rule. Does not delete the git repository itself.

Options:
  --no-udev   Skip removing /etc/udev/rules.d/60-monolith-rgb.rules (no sudo)
  --purge     Also remove saved RGB state (~/.local/state/monolith)
  -h, --help  Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --no-udev) DO_UDEV=0 ;;
        --purge)   DO_PURGE=1 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "uninstall.sh: unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

echo "==> Stopping and disabling monolith.service"
systemctl --user disable --now monolith.service 2>/dev/null || true

UNIT="$HOME/.config/systemd/user/monolith.service"
if [[ -e "$UNIT" || -L "$UNIT" ]]; then
    echo "==> Removing $UNIT"
    rm -f "$UNIT"
fi

RGB_BIN="$HOME/.local/bin/rgb"
if [[ -L "$RGB_BIN" ]]; then
    echo "==> Removing $RGB_BIN"
    rm -f "$RGB_BIN"
fi

KWIN_REMOVED=0
KWIN_DROPIN="$HOME/.config/systemd/user/plasma-kwin_wayland.service.d/10-drm-devices.conf"
if [[ -e "$KWIN_DROPIN" || -L "$KWIN_DROPIN" ]]; then
    echo "==> Removing KWin GPU isolation drop-in $KWIN_DROPIN"
    rm -f "$KWIN_DROPIN"
    rmdir "$(dirname "$KWIN_DROPIN")" 2>/dev/null || true
    KWIN_REMOVED=1
fi

if [[ $DO_UDEV -eq 1 && -f "/etc/udev/rules.d/60-monolith-rgb.rules" ]]; then
    echo "==> Removing /etc/udev/rules.d/60-monolith-rgb.rules (requires sudo)"
    sudo rm -f /etc/udev/rules.d/60-monolith-rgb.rules
    sudo udevadm control --reload-rules
    sudo udevadm trigger -s i2c-dev -s hidraw
fi

if [[ $DO_PURGE -eq 1 ]]; then
    STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/monolith"
    if [[ -d "$STATE_DIR" ]]; then
        echo "==> Purging state directory $STATE_DIR"
        rm -rf "$STATE_DIR"
    fi
fi

systemctl --user daemon-reload

echo ""
echo "Monolith uninstalled."
if [[ $KWIN_REMOVED -eq 1 ]]; then
    echo "Log out and back in (or reboot) to hand HDMI-A-3 back to KDE Plasma."
fi
