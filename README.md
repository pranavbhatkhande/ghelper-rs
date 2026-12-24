# ghelper-rs

[![CI](https://github.com/pranavbhatkhande/ghelper-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/pranavbhatkhande/ghelper-rs/actions/workflows/ci.yml)
[![License: 0BSD](https://img.shields.io/badge/License-0BSD-blue.svg)](LICENSE)

A fast, lightweight, single-binary Rust CLI, interactive `ratatui` TUI, and GPU/power controller for ASUS ROG laptops on Linux — inspired by Windows [G-Helper](https://github.com/seerge/g-helper).

Works with AMD and Intel ASUS ROG laptops running Linux with `asus-armoury` firmware attributes and `asusd` (tested extensively on an ASUS ROG Zephyrus G14 `GA403WR` with dynamic PCI, hwmon, DMI, and display discovery for other ROG models).

---

## Features

- **Live Eco ↔ Standard GPU switching (no reboot, no logout):**
  - **Optimized (default):** Automatically powers off the NVIDIA dGPU on battery (**Eco**, `dgpu_disable=1`, PCI removed, ~0 W) and brings it back online live on AC or USB-C PD (**Standard / Hybrid**, RTD3 D3cold when idle) for `ghelper run` / CUDA / Vulkan.
  - **Ultimate:** Flips the hardware display MUX (`gpu_mux_mode=0`) directly to the NVIDIA dGPU (reboot required).
- **Zero D3cold wakeups:** Reads `/sys` and `/proc` directly in Rust (never invokes `lspci`; only calls `nvidia-smi` when `power/runtime_status == "active"`).
- **Fast single binary (~2.4 MB stripped LTO):** Synchronous `zbus::blocking` D-Bus client for `asusd` (`xyz.ljones.Platform`, `xyz.ljones.AsusArmoury`, `xyz.ljones.FanCurves`) and `power-profiles-daemon`, plus pure-Rust `/proc/<pid>/{fd,maps}` GPU process scanning.
- **Full G-Helper control surface:**
  - GPU modes (`optimized`, `eco`, `standard`, `ultimate`, `apps`, `kill`) + `ghelper run <cmd...>` (uses `prime-run` or direct NVIDIA PRIME offload env vars)
  - Performance profiles (`quiet`/`silent`, `balanced`, `performance`/`turbo`, `next`) synced with `power-profiles-daemon`
  - CPU Turbo Boost (AMD `cpufreq/boost` and Intel `intel_pstate/no_turbo`), PPT power limits (`spl`, `sppt`, `fppt`), and NVIDIA thermal target (`nv-temp`)
  - Live telemetry: CPU temp (`k10temp` / `coretemp`), iGPU temp & APU PPT wattage (`amdgpu` / `i915` / `xe`), CPU/GPU fan RPMs (`asus` / `asus-ec-sensors`), and battery wattage (`current_now * voltage_now`)
  - Battery charge limit (`20–100%`) and one-shot full charge (`oneshot`)
  - Internal display refresh rate switching (any supported rate via Hyprland) and ASUS Panel Overdrive
  - Keyboard backlight brightness & Aura effects (`static`, `breathe`, `rainbow`, `pulse`, `comet`), Lid Slash LED, Boot Sound, and fan-curve presets (`auto`, `silent`, `balanced`, `performance`)
  - Machine-readable `ghelper status --json` output for scripts and status-bar widgets
- **Interactive TUI (`ghelper tui`):** Live dashboard + Braille fan-curve chart, background worker thread so GPU switches never freeze the UI, zero subprocess forks on idle ticks, and `--persistent` mode for an always-running Hyprland scratchpad.
- **Background automation:** udev AC/USB-C PD rules, systemd boot enforcement (`ghelper-boot.service`), and async suspend-resume recovery (`ghelper-gpu` sleep hook for ASUS S0ix resume dGPU-wakeup quirks).

---

## Requirements

- **Linux kernel** with `asus-armoury` firmware attributes (`/sys/class/firmware-attributes/asus-armoury`)
- **`systemd`** and **`dbus`**
- **Rust 1.85+** (`cargo`, `rustc`, Edition 2024) to build from source
- **Recommended runtime tools:**
  - `asusd` / `asusctl` 6.5+ (profiles, battery limit, fan curves, keyboard Aura, Slash LED)
  - `power-profiles-daemon` (synchronized desktop power profiles)
  - `nvidia-prime` (optional; `ghelper run` falls back to NVIDIA PRIME env vars automatically)
  - `hyprland` (optional; for internal display refresh switching and `--persistent` scratchpad)
  - `libnotify` (`notify-send`, optional; desktop notifications on power transitions)

---

## Installation

### From Source (Arch, Fedora, Ubuntu/Debian, openSUSE, etc.)

```bash
git clone https://github.com/pranavbhatkhande/ghelper-rs.git
cd ghelper-rs
cargo build --release --locked
sudo ./packaging/install.sh
```

`packaging/install.sh` installs `/usr/local/bin/ghelper`, `/etc/ghelper/config.toml`, udev rules, `ghelper-boot.service`, the systemd sleep hook, and a locked-down `/etc/sudoers.d/ghelper` (auto-detecting `%wheel` vs `%sudo` and validating with `visudo -cf`).

To uninstall cleanly (preserving `/etc/ghelper/config.toml`):

```bash
sudo ./packaging/uninstall.sh
```

### Arch Linux (`PKGBUILD`)

```bash
cd packaging
makepkg -si
sudo systemctl enable --now ghelper-boot.service
```

The `PKGBUILD` follows Arch packaging conventions, installing the binary to `/usr/bin/ghelper` and units/rules under `/usr/lib/`.

---

## CLI Reference

```bash
# Status dashboard (ANSI or JSON)
ghelper
ghelper status --json
ghelper --version

# Interactive TUI
ghelper tui                     # Standard terminal UI (q/Esc quits)
ghelper tui --persistent        # Scratchpad mode (q/Esc hides Hyprland special:ghelper; Shift+Q exits)

# GPU modes & offload
ghelper gpu optimized           # Auto: Eco on battery, Standard on AC (default)
ghelper gpu eco [--force]       # Minimal iGPU-only mode (powers off dGPU; --force stops non-compositor dGPU apps)
ghelper gpu standard            # Hybrid mode (dGPU enabled, D3cold when idle)
ghelper gpu ultimate [--reboot] # Hardware MUX direct to dGPU (requires reboot)
ghelper gpu apps                # List processes holding /dev/nvidia* or dGPU DRM nodes
ghelper gpu kill                # Stop non-compositor apps holding the dGPU
ghelper run <cmd...>            # Launch an app/game on the dGPU (restores NVIDIA EGL ICD)

# Top-level GPU mode shortcuts
ghelper eco | ghelper standard | ghelper optimized | ghelper ultimate

# Performance, CPU, Battery & Fans
ghelper profile [get|silent|balanced|turbo|next]
ghelper boost [status|on|off]
ghelper ppt [status|spl <W>|sppt <W>|fppt <W>|nv-temp <C>]
ghelper battery [status|limit <20-100>|oneshot [20-100]]
ghelper fan [status|default|preset <silent|balanced|performance|auto>]

# Display, Lighting & Per-Power-State Automations
ghelper refresh [status|<hz>]   # e.g. 60, 120, 144, 165, 240
ghelper overdrive [status|on|off]
ghelper kbd [status|off|low|med|high|next|prev|effect <static|breathe|rainbow|pulse|comet>]
ghelper slash [status|list|on|off|brightness <0-255>|mode <name>]
ghelper boot-sound [status|on|off]
ghelper auto [status | refresh|overdrive|boost on|off]
```

Privileged operations dispatch internally through the hidden `ghelper root <action>` subcommand, locked down by `/etc/sudoers.d/ghelper` (`NOPASSWD` only for `ghelper root *`), serialized via exclusive `flock` on `/run/ghelper.lock`, and pinned to `/etc/ghelper/config.toml` and absolute `/usr/bin/*` paths.

---

## TUI Controls

| Key | Action |
|---|---|
| `Tab` / `Shift+Tab` or `1`–`6` | Switch panels (`[1] GPU Mode`, `[2] Performance & CPU`, `[3] Display & Battery`, `[4] Lighting & Extras`, `[5] Fan Curve Presets`, `[6] Auto-AC Rules`) |
| `↑` / `↓` (`j` / `k`) | Move between rows inside a panel |
| `←` / `→` (`h` / `l`) | Cycle options or adjust PPT watts / NV temp target |
| `Enter` / `Space` | Apply selected change (runs on a background thread) |
| `f` / `x` / `o` | Force Eco / Stop dGPU apps / One-shot 100% battery charge |
| `r` | Full refresh (including display mode & Slash LED) |
| `q` / `Esc` | Quit (or hide `special:ghelper` in `--persistent` mode; `Shift+Q` / `Ctrl+C` exits) |

---

## Configuration

Config lives at `/etc/ghelper/config.toml`:

```toml
gpu_mode = "optimized"

[battery]
# Optional per-state overrides (omitted fields are left untouched):
# refresh_hz = 60
# overdrive = false
# boost = false
# profile = "quiet"
# fan_preset = "silent"
# slash_mode = "Off"

[ac]
# refresh_hz = 120
# overdrive = true
# boost = true
# profile = "performance"
# fan_preset = "balanced"
# slash_mode = "Bounce"
```

- `ghelper auto refresh|overdrive|boost on|off` toggles the corresponding `[battery]` / `[ac]` fields automatically.
- `refresh_hz` accepts any integer in `30..=500`; `profile` accepts `quiet`/`silent`, `balanced`, `performance`/`turbo`; `fan_preset` accepts `auto`, `silent`, `balanced`, `performance`; `slash_mode` accepts ASCII alphanumeric mode names (e.g. `Off`, `Static`, `Bounce`, `Flow`, `Spectrum`).

---

## Hyprland / Omarchy Setup (Optional)

### 1. Session GPU Isolation (Required for Live Eco ↔ Standard Switching)

Copy `packaging/20-ghelper-gpu.uwsm` to `~/.config/uwsm/env.d/20-ghelper-gpu` (and log out/in once):

- Dynamically detects the AMD (`0x1002`) or Intel (`0x8086`) integrated GPU and exports its `/dev/dri/cardN` node via `AQ_DRM_DEVICES` (never `/dev/dri/by-path/pci-...`, because Hyprland/Aquamarine splits `AQ_DRM_DEVICES` on `:`).
- Exports `LIBVA_DRIVER_NAME` (`radeonsi` for AMD, `iHD` for Intel), `__GLX_VENDOR_LIBRARY_NAME=mesa`, and `__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json` when `gpu_mux_mode != 0` so the compositor doesn't hold `/dev/nvidia0` open (`ghelper run` restores `10_nvidia.json` for offloaded apps).
- `/etc/udev/rules.d/72-ghelper-no-dgpu-seat.rules` keeps the NVIDIA KMS node (`/dev/dri/card*`) off the graphical seat whenever `gpu_mux_mode != 0` so Aquamarine doesn't hotplug-attach to it after an Eco → Standard switch (leaving `/dev/dri/renderD*` and `/dev/nvidia*` fully available for offload/CUDA, and doing nothing in Ultimate MUX mode).
- Remove `~/.config/uwsm/env.d/20-ghelper-gpu` and log back in to revert.

### 2. Always-Running Floating TUI Scratchpad (Hyprland)

- Float & center window class/app-id `^ghelper\.tui$` (`1080×760`) on `special:ghelper`.
- Autostart `ghelper tui --persistent` inside `special:ghelper` (silent) and bind `SUPER + CTRL + G` or `XF86Launch1` (ASUS ROG key) to toggle the `ghelper` special workspace.

### 3. Omarchy Top-Bar Plugin

An optional Quickshell bar widget is included in `packaging/omarchy-plugin/pranav.ghelper/`:

```bash
cp -r packaging/omarchy-plugin/pranav.ghelper ~/.config/omarchy/plugins/
```

---

## Hardware Safety Notes

1. **Strict Eco teardown order (`src/gpu.rs`):** Checks `gpu_mux_mode != 0` → stops `nvidia-powerd` & `nvidia-persistenced` → scans `/proc/<pid>/{fd,maps}` (never signals protected compositors, display servers, or display managers; aborts if apps are active unless `--force`) → unbinds NVIDIA HDA audio → unloads `nvidia_drm`, `nvidia_modeset`, `nvidia_uvm`, `nvidia` and verifies `/proc/modules` is clean → caches the parent PCIe bridge and removes PCI devices → writes `dgpu_disable=1`.
2. **AC detection:** Checks all `Mains` and `USB` power supplies so both the ASUS barrel adapter and USB-C PD chargers trigger Standard mode.
3. **Suspend/resume:** `packaging/ghelper-gpu.sleep` fires `systemd-run --no-block` so wake-up is never stalled while `ghelper root apply-power --resume` waits 3 s and re-enforces Eco mode if firmware re-powered the dGPU during S0ix resume.
4. **External displays:** In live iGPU-primary mode, ports wired to the iGPU work in both Eco and Standard modes; ports wired directly to the NVIDIA dGPU require **Ultimate** MUX mode (`ghelper gpu ultimate --reboot`).

---

## Testing & Architecture

All tests run hermetically against a mock `SysRoot` (`tempfile::TempDir`) and never touch live hardware:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
```

```text
src/
├── main.rs         # Thin binary entrypoint
├── cli.rs          # clap CLI & hidden `ghelper root` dispatcher
├── config.rs       # TOML config load, atomic save & strict validation
├── sysfs.rs        # Mockable SysRoot, DMI/PCI/hwmon/armoury/battery/CPU access
├── proc_gpu.rs     # Pure-Rust /proc/<pid>/{fd,maps} scanner & safe killer
├── gpu.rs          # Flock-locked Eco / Standard / Ultimate / Optimized engine
├── dbus_client.rs  # zbus::blocking client for asusd & power-profiles-daemon
├── display.rs      # Hyprland eDP query & refresh rate switching
├── status.rs       # Telemetry collector (full & zero-fork fast mode) + JSON/ANSI
├── tui.rs          # ratatui interactive dashboard, Braille fan chart & worker thread
└── notify.rs       # Best-effort desktop notifications to active user sessions
```

---

## Contributing & Security

- See [CONTRIBUTING.md](CONTRIBUTING.md) for development guidelines and hardware safety invariants.
- See [SECURITY.md](SECURITY.md) for the privilege model and vulnerability reporting instructions.

---

## License

Released under the **Zero-Clause BSD (`0BSD`)** license — see [LICENSE](LICENSE). Completely free to use, copy, modify, and redistribute for any purpose without restriction or attribution requirement.

Inspired by [seerge/g-helper](https://github.com/seerge/g-helper) and [asus-linux/asusctl](https://gitlab.com/asus-linux/asusctl).
