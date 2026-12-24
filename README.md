# ghelper-rs

A lightweight, single-binary Rust CLI, interactive `ratatui` TUI, and GPU/power controller for ASUS ROG laptops on Linux — inspired by Windows [G-Helper](https://github.com/seerge/g-helper).

Built and verified on an **ASUS ROG Zephyrus G14 (`GA403WR` — AMD Ryzen AI 9 HX 370 + NVIDIA RTX 5070 Ti Mobile)** running **Omarchy** (Arch Linux + Hyprland + `asusd` 6.5.0 + Linux `asus-armoury`), with dynamic PCI/hwmon discovery for other ASUS ROG laptops.

---

## Features

- **Live Eco ↔ Standard GPU switching (no reboot, no logout):**
  - **Optimized (default):** Automatically powers off the NVIDIA dGPU on battery (**Eco**, `dgpu_disable=1`, PCI removed, ~0 W) and brings it back online live on AC or USB-C PD (**Standard / Hybrid**, RTD3 D3cold when idle) for `prime-run` / CUDA / Vulkan.
  - **Ultimate:** Flips the hardware display MUX (`gpu_mux_mode=0`) directly to the NVIDIA dGPU (reboot required).
- **Zero D3cold wakeups:** Reads `/sys` and `/proc` directly in Rust (never invokes `lspci`; only calls `nvidia-smi` when `power/runtime_status == "active"`).
- **Fast single binary (~2.4 MB stripped LTO):** Synchronous `zbus::blocking` D-Bus client for `asusd` (`xyz.ljones.Platform`, `xyz.ljones.AsusArmoury`, `xyz.ljones.FanCurves`) and `power-profiles-daemon`, plus pure-Rust `/proc/<pid>/{fd,maps}` GPU process scanning.
- **Full G-Helper control surface:**
  - GPU modes (`optimized`, `eco`, `standard`, `ultimate`, `apps`, `kill`) + `ghelper run <cmd...>`
  - Performance profiles (`quiet`/`silent`, `balanced`, `performance`/`turbo`, `next`) synced with `power-profiles-daemon`
  - CPU Turbo Boost, PPT power limits (`spl`, `sppt`, `fppt`), and NVIDIA thermal target (`nv-temp`)
  - Live telemetry: CPU temp (`k10temp`), iGPU temp & live APU PPT wattage (`amdgpu` hwmon), CPU/GPU fan RPMs (`asus` hwmon), and battery wattage (`current_now * voltage_now`)
  - Battery charge limit (`20–100%`) and one-shot full charge (`oneshot`)
  - OLED refresh rate (`60` / `120` Hz via Hyprland) and ASUS Panel Overdrive
  - Keyboard backlight brightness & Aura effects (`static`, `breathe`, `rainbow`, `pulse`, `comet`), Lid Slash LED, Boot Sound, and named G14 fan-curve presets (`auto`, `silent`, `balanced`, `performance`)
  - Machine-readable `ghelper status --json` output for scripts or status-bar widgets
- **Interactive TUI (`ghelper tui`):** Live dashboard + Braille fan-curve chart, background worker thread so GPU switches never freeze the UI, zero subprocess forks on idle ticks, and `--persistent` mode for an always-running Hyprland scratchpad.
- **Background automation:** udev AC/USB-C PD rules, systemd boot enforcement (`ghelper-boot.service`), and async suspend-resume recovery (`ghelper-gpu` sleep hook for the G14 S0ix resume dGPU-wakeup quirk).

---

## CLI Reference

```bash
# Status dashboard (ANSI or JSON)
ghelper
ghelper status --json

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
ghelper run <cmd...>            # Launch an app/game on the dGPU via prime-run (restores NVIDIA EGL ICD)

# Top-level GPU mode shortcuts
ghelper eco | ghelper standard | ghelper optimized | ghelper ultimate

# Performance, CPU, Battery & Fans
ghelper profile [get|silent|balanced|turbo|next]
ghelper boost [status|on|off]
ghelper ppt [status|spl <W>|sppt <W>|fppt <W>|nv-temp <C>]
ghelper battery [status|limit <20-100>|oneshot [20-100]]
ghelper fan [status|default|preset <silent|balanced|performance|auto>]

# Display, Lighting & Per-Power-State Automations
ghelper refresh [status|60|120]
ghelper overdrive [status|on|off]
ghelper kbd [status|off|low|med|high|next|prev|effect <static|breathe|rainbow|pulse|comet>]
ghelper slash [status|list|on|off|brightness <0-255>|mode <name>]
ghelper boot-sound [status|on|off]
ghelper auto [status | refresh|overdrive|boost on|off]
```

Privileged operations dispatch internally through the hidden `ghelper root <action>` subcommand, locked down by `/etc/sudoers.d/ghelper` (`%wheel ALL=(root) NOPASSWD: /usr/local/bin/ghelper root *`), serialized via exclusive `flock` on `/run/ghelper.lock`, and pinned to `/etc/ghelper/config.toml` and absolute `/usr/bin/*` paths.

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
- `refresh_hz` accepts `60` or `120`; `profile` accepts `quiet`/`silent`, `balanced`, `performance`/`turbo`; `fan_preset` accepts `auto`, `silent`, `balanced`, `performance`; `slash_mode` accepts ASCII alphanumeric mode names (e.g. `Off`, `Static`, `Bounce`, `Flow`, `Spectrum`).

---

## Build, Test & Install

### Requirements
- Rust toolchain (edition 2024; `cargo`, `rustc`)
- `asusd` / `asusctl` 6.5+, `power-profiles-daemon`, `nvidia-prime` (`prime-run`), `systemd`
- Linux kernel with `asus-armoury` firmware attributes (`/sys/class/firmware-attributes/asus-armoury`)

### Build & Test (Hermetic)

All unit/integration tests use a mockable `SysRoot` (`tempfile::TempDir`) and never touch live hardware:

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release --locked
```

### System Install / Uninstall

```bash
sudo ./packaging/install.sh     # Installs /usr/local/bin/ghelper, udev, systemd, sleep hook & sudoers
sudo ./packaging/uninstall.sh   # Cleanly removes system files (keeps /etc/ghelper/config.toml)
```

An Arch / Omarchy `PKGBUILD` is also included at `packaging/PKGBUILD`.

---

## Hyprland / Omarchy Setup

### 1. Session GPU Isolation (Required for Live Eco ↔ Standard Switching)

Copy `packaging/20-ghelper-gpu.uwsm` to `~/.config/uwsm/env.d/20-ghelper-gpu` (and log out/in once):

- Resolves the AMD iGPU card via `readlink -f` to `/dev/dri/cardN` before exporting `AQ_DRM_DEVICES` (**critical:** Hyprland/Aquamarine splits `AQ_DRM_DEVICES` on `:`, so passing `/dev/dri/by-path/pci-0000:65:00.0-card` directly crashes Hyprland on login).
- Exports `LIBVA_DRIVER_NAME=radeonsi`, `__GLX_VENDOR_LIBRARY_NAME=mesa`, and `__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json` when `gpu_mux_mode != 0` so Hyprland doesn't load `libEGL_nvidia.so` or hold `/dev/nvidia0` open (`ghelper run` restores `10_nvidia.json` for offloaded apps).
- `/etc/udev/rules.d/72-ghelper-no-dgpu-seat.rules` keeps the NVIDIA KMS node (`/dev/dri/card*`) off the graphical seat whenever `gpu_mux_mode != 0` so Aquamarine doesn't hotplug-attach to it after an Eco → Standard switch (leaving `/dev/dri/renderD*` and `/dev/nvidia*` fully available for `prime-run`/CUDA, and doing nothing in Ultimate MUX mode).
- Move `~/.config/uwsm/env.d/20-ghelper-gpu` out of `env.d/` and log back in to revert.

On Omarchy hybrid laptops where `/usr/share/omarchy/default/hypr/nvidia.lua` misdetects the dGPU as the display GPU, also override `LIBVA_DRIVER_NAME`, `__GLX_VENDOR_LIBRARY_NAME`, and `NVD_BACKEND` in `~/.config/hypr/hyprland.lua` when `gpu_mux_mode != 0`.

### 2. Always-Running Floating TUI Scratchpad

- **`~/.config/hypr/hyprland.lua`:** Float & center `^ghelper\.tui$` (`1080×760`) and auto-spawn on empty `special:ghelper`.
- **`~/.config/hypr/autostart.lua`:** Launch `xdg-terminal-exec --app-id=ghelper.tui -e /usr/local/bin/ghelper tui --persistent` into `special:ghelper silent` on `hyprland.start`.
- **`~/.config/hypr/bindings.lua`:** Bind `SUPER + CTRL + G` and `XF86Launch1` (ASUS ROG hardware key) to `hl.dsp.workspace.toggle_special("ghelper")`.
- **App launcher:** `omarchy tui install "G-Helper" "/usr/local/bin/ghelper tui" float preferences-system`.

---

## Hardware Safety Notes

1. **Strict Eco teardown order (`src/gpu.rs`):** Checks `gpu_mux_mode != 0` → stops `nvidia-powerd` & `nvidia-persistenced` → scans `/proc/<pid>/{fd,maps}` (never signals protected display/system processes; aborts if apps are active unless `--force`) → unbinds NVIDIA HDA audio (`0000:64:00.1`) → unloads `nvidia_drm`, `nvidia_modeset`, `nvidia_uvm`, `nvidia` and verifies `/proc/modules` is clean → removes PCI devices → writes `dgpu_disable=1`.
2. **AC detection:** Checks all `Mains` (`ACAD`) and `USB` (`ucsi-source-psy-USBC000:*`) power supplies so both the ASUS barrel brick and USB-C PD chargers trigger Standard mode.
3. **Suspend/resume:** `packaging/ghelper-gpu.sleep` fires `systemd-run --no-block` so wake-up is never stalled while `ghelper root apply-power --resume` waits 3 s and re-enforces Eco mode if the G14 re-powered the dGPU during S0ix resume.
4. **External displays:** In live iGPU-primary mode (`AQ_DRM_DEVICES` pinned to AMD), USB4/USB-C outputs wired to the AMD iGPU work in both Eco and Standard modes; HDMI / right USB-C outputs wired directly to the RTX 5070 Ti require **Ultimate** MUX mode (`ghelper gpu ultimate --reboot`).

---

## Architecture

```text
src/
├── main.rs         # Thin binary entrypoint
├── cli.rs          # clap CLI & hidden `ghelper root` dispatcher
├── config.rs       # TOML config load, atomic save & strict validation
├── sysfs.rs        # Mockable SysRoot, PCI/hwmon/armoury/battery/CPU access
├── proc_gpu.rs     # Pure-Rust /proc/<pid>/{fd,maps} scanner & safe killer
├── gpu.rs          # Flock-locked Eco / Standard / Ultimate / Optimized engine
├── dbus_client.rs  # zbus::blocking client for asusd & power-profiles-daemon
├── display.rs      # Hyprland eDP query & refresh rate switching (Lua + fallback)
├── status.rs       # Telemetry collector (full & zero-fork fast mode) + JSON/ANSI
├── tui.rs          # ratatui interactive dashboard, Braille fan chart & worker thread
└── notify.rs       # Best-effort desktop notifications to active user sessions
```

---

## License

GPL-3.0-only. Inspired by [seerge/g-helper](https://github.com/seerge/g-helper) and [asus-linux/asusctl](https://gitlab.com/asus-linux/asusctl).
