#!/bin/bash
# Install ghelper binary, udev rules, systemd units, sleep hook, and sudoers policy.
set -euo pipefail

if (( EUID != 0 )); then
  echo "install.sh must be run as root (e.g. sudo ./packaging/install.sh)" >&2
  exit 1
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN_SRC="${1:-$ROOT/target/release/ghelper}"

if [[ ! -x "$BIN_SRC" ]]; then
  echo "missing binary: $BIN_SRC (build with: cargo build --release --locked)" >&2
  exit 1
fi

# Choose the admin group available on this distro (Arch/Fedora/openSUSE: wheel; Debian/Ubuntu: sudo).
ADMIN_GROUP="wheel"
if ! getent group wheel >/dev/null 2>&1 && getent group sudo >/dev/null 2>&1; then
  ADMIN_GROUP="sudo"
fi

TMP_SUDOERS="$(mktemp)"
trap 'rm -f "$TMP_SUDOERS"' EXIT
sed "s/^%wheel /%${ADMIN_GROUP} /" "$ROOT/packaging/ghelper.sudoers" > "$TMP_SUDOERS"
visudo -cf "$TMP_SUDOERS"

SLEEP_DIR="/usr/lib/systemd/system-sleep"
if [[ ! -d "$SLEEP_DIR" && -d "/lib/systemd/system-sleep" ]]; then
  SLEEP_DIR="/lib/systemd/system-sleep"
fi

install -Dm755 "$BIN_SRC" /usr/local/bin/ghelper
install -Dm644 "$ROOT/packaging/config.toml" /etc/ghelper/config.toml.default
if [[ ! -f /etc/ghelper/config.toml ]]; then
  install -Dm644 "$ROOT/packaging/config.toml" /etc/ghelper/config.toml
fi
rm -f /etc/udev/rules.d/72-ghelper-no-dgpu-seat.rules
install -Dm644 "$ROOT/packaging/69-ghelper-no-dgpu-seat.rules" /etc/udev/rules.d/69-ghelper-no-dgpu-seat.rules
install -Dm644 "$ROOT/packaging/99-ghelper-power.rules" /etc/udev/rules.d/99-ghelper-power.rules
install -Dm644 "$ROOT/packaging/ghelper-boot.service" /etc/systemd/system/ghelper-boot.service
install -Dm755 "$ROOT/packaging/ghelper-gpu.sleep" "$SLEEP_DIR/ghelper-gpu"
install -dm750 /etc/sudoers.d
install -m440 "$TMP_SUDOERS" /etc/sudoers.d/ghelper

udevadm control --reload
systemctl daemon-reload
systemctl enable ghelper-boot.service

echo "Installed /usr/local/bin/ghelper (sudoers group: %${ADMIN_GROUP})"
echo "For live Eco <-> Standard switching under Hyprland/UWSM:"
echo "  cp packaging/20-ghelper-gpu.uwsm ~/.config/uwsm/env.d/20-ghelper-gpu"
echo "  Then log out and back in once."
