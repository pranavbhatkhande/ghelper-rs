#!/bin/bash
# Remove ghelper-rs system files installed by packaging/install.sh.
set -euo pipefail

if (( EUID != 0 )); then
  echo "uninstall.sh must be run as root (e.g. sudo ./packaging/uninstall.sh)" >&2
  exit 1
fi

systemctl disable --now ghelper-boot.service 2>/dev/null || true
rm -f /usr/local/bin/ghelper
rm -f /etc/udev/rules.d/69-ghelper-no-dgpu-seat.rules
rm -f /etc/udev/rules.d/72-ghelper-no-dgpu-seat.rules
rm -f /etc/udev/rules.d/99-ghelper-power.rules
rm -f /etc/systemd/system/ghelper-boot.service
rm -f /usr/lib/systemd/system-sleep/ghelper-gpu
rm -f /lib/systemd/system-sleep/ghelper-gpu
rm -f /etc/sudoers.d/ghelper
rm -f /etc/ghelper/config.toml.default
rm -f /run/ghelper-dgpu.state

udevadm control --reload
systemctl daemon-reload

echo "Removed ghelper system files. /etc/ghelper/config.toml was left in place."
echo "User files under ~/.config/uwsm/env.d/ and ~/.config/hypr/ were not modified."
