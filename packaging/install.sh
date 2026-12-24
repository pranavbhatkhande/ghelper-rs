#!/bin/bash
# Install ghelper-rs system files. Do not run without an audit.
set -euo pipefail

if (( EUID != 0 )); then
  echo "install.sh must be run as root" >&2
  exit 1
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN_SRC="${1:-$ROOT/target/release/ghelper}"

if [[ ! -x "$BIN_SRC" ]]; then
  echo "missing binary: $BIN_SRC (build with cargo build --release --locked)" >&2
  exit 1
fi

visudo -cf "$ROOT/packaging/ghelper.sudoers"

install -Dm755 "$BIN_SRC" /usr/local/bin/ghelper
install -Dm644 "$ROOT/packaging/config.toml" /etc/ghelper/config.toml.default
if [[ ! -f /etc/ghelper/config.toml ]]; then
  install -Dm644 "$ROOT/packaging/config.toml" /etc/ghelper/config.toml
fi
install -Dm644 "$ROOT/packaging/72-ghelper-no-dgpu-seat.rules" /etc/udev/rules.d/72-ghelper-no-dgpu-seat.rules
install -Dm644 "$ROOT/packaging/99-ghelper-power.rules" /etc/udev/rules.d/99-ghelper-power.rules
install -Dm644 "$ROOT/packaging/ghelper-boot.service" /etc/systemd/system/ghelper-boot.service
install -Dm755 "$ROOT/packaging/ghelper-gpu.sleep" /usr/lib/systemd/system-sleep/ghelper-gpu
install -Dm440 "$ROOT/packaging/ghelper.sudoers" /etc/sudoers.d/ghelper

# Remove the previous bash helper layout.
rm -f /usr/local/lib/ghelper/ghelper-root
rmdir /usr/local/lib/ghelper 2>/dev/null || true

udevadm control --reload
systemctl daemon-reload
systemctl enable ghelper-boot.service

echo "Installed /usr/local/bin/ghelper"
echo "Copy packaging/20-ghelper-gpu.uwsm to ~/.config/uwsm/env.d/20-ghelper-gpu and log back in."
