# `ghelper-rs` Implementation Plan (Linux G-Helper in Rust)

> **Audience:** This specification is written as an exact, step-by-step engineering blueprint for an implementing coding agent. Follow every path, interface, ordering rule, and acceptance test verbatim. Do **not** invent sysfs paths, D-Bus signatures, or async architectures not specified here.

---

## 1. Goal & Scope

Build **`ghelper-rs`** at `~/sandboxes/ghelper-rs`: a fast, tiny, single-binary Rust CLI + privileged hardware controller for Linux inspired by Windows [G-Helper](https://github.com/seerge/g-helper) (reference clone at `~/sandboxes/g-helper`), targeting **ASUS ROG Zephyrus G14 (`GA403WR`, AMD Ryzen AI 9 HX 370 + NVIDIA RTX 5070 Ti Mobile)** on **Omarchy (Arch Linux + Hyprland + `asusd` 6.5.0 + kernel 7.3+ `asus-armoury`)**, while staying generic enough to auto-detect NVIDIA PCI addresses and ASUS sysfs attributes on other ROG laptops.

### Core Requirements
1. **Single compiled binary (`ghelper`)** with:
   - Unprivileged user subcommands (`status`, `gpu`, `run`, `profile`, `boost`, `ppt`, `battery`, `refresh`, `overdrive`, `kbd`, `slash`, `boot-sound`, `fan`, `auto`, `daemon`).
   - A locked-down privileged entrypoint (`ghelper root <action>`) invoked via `sudo` (scoped in `/etc/sudoers.d/ghelper`) or directly by systemd/udev/sleep hooks as root.
2. **Zero unnecessary subprocesses in hot paths:**
   - Read `/sys` and `/proc` directly in Rust (no `lsof`, `awk`, `sed`, `lspci`).
   - Talk directly to `asusd` and `power-profiles-daemon` over D-Bus via synchronous `zbus::blocking` (avoid `tokio`/async complexity).
   - Keep `--json` output on `ghelper status --json` so an Omarchy bar plugin or TUI can consume it later with ~2 ms latency.
3. **Live Eco ↔ Standard GPU switching without restarting Hyprland:**
   - **Optimized (default):** On battery → **Eco** (RTX 5070 Ti unloaded, PCI-removed, and powered off via `dgpu_disable=1`, 0 W); on AC / USB-C PD → **Standard** (Hybrid: `dgpu_disable=0`, PCI rescan, NVIDIA modules loaded, RTD3 D3cold enabled).
   - **Ultimate:** Hardware MUX (`gpu_mux_mode=0`) directly to RTX 5070 Ti (reboot required).
4. **Full G-Helper control parity on Linux:**
   - GPU modes (`optimized`, `eco`, `standard`, `ultimate`, `apps`, `kill`) + `ghelper run <cmd...>`
   - Performance profiles (`silent`/`quiet`, `balanced`, `turbo`/`performance`, `next`) synced between `asusd` and `power-profiles-daemon`
   - CPU Turbo Boost, EPP display, PPT limits (`ppt_pl1_spl`, `ppt_pl2_sppt`, `ppt_pl3_fppt`), NVIDIA temp target (`nv_temp_target`)
   - Battery charge limit (`20..100`) & one-shot full charge (`oneshot`)
   - Live sensors in `status`: CPU temp (`k10temp`), iGPU temp & live APU PPT wattage (`amdgpu` hwmon `power1_input`), CPU/GPU fan RPMs (`asus` hwmon), real-time battery wattage (W)
   - Display: OLED refresh rate (`60` / `120` Hz via Hyprland) and ASUS Panel Overdrive (`panel_overdrive`)
   - Extras: Keyboard backlight brightness & Aura effects (`static`, `breathe`, `rainbow`, `pulse`, `comet`), Lid Slash LED (`slash`), Boot Sound (`boot_sound`), named Fan curve presets (`silent`, `balanced`, `performance`, `auto`)
   - Per-power-state `[battery]` / `[ac]` config tables in `/etc/ghelper/config.toml` (only `gpu_mode` is set by default; every other per-state setting is optional/`None` and left untouched unless configured)

---

## 2. Non-Negotiable Hardware & OS Invariants (DO NOT VIOLATE)

Every one of these rules comes from real bugs observed and fixed on this exact machine. Violating any of them will crash login, hang PCIe, or wake a sleeping GPU.

1. **NEVER put `/dev/dri/by-path/pci-0000:65:00.0-card` directly into `AQ_DRM_DEVICES`.**
   - Hyprland/Aquamarine splits `AQ_DRM_DEVICES` on `:`. Colons in the PCI symlink break it into 3 invalid paths and crash Hyprland back to the login screen.
   - Always resolve to `/dev/dri/cardN` via `readlink -f` first and check `-c` (character device).
2. **Session EGL isolation is required for live Eco mode.**
   - `libglvnd` loads `/usr/share/glvnd/egl_vendor.d/10_nvidia.json` before `50_mesa.json`, causing Hyprland to open `/dev/nvidia0` and `/dev/dri/renderD128` even when `AQ_DRM_DEVICES` is set to AMD.
   - `~/.config/uwsm/env.d/20-ghelper-gpu` must export `__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json` when `gpu_mux_mode != 0`.
   - `ghelper run <cmd...>` MUST override `__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/10_nvidia.json:/usr/share/glvnd/egl_vendor.d/50_mesa.json` before invoking `prime-run`.
3. **NEVER write `1` to `dgpu_disable` while NVIDIA kernel modules are still loaded or bound.**
   - Strict teardown order for `eco`:
     1. Acquire exclusive `flock` on `/run/ghelper.lock`.
     2. Check `gpu_mux_mode`: if `0` (Ultimate MUX), **abort** (refuse to power off the active display GPU).
     3. Stop `nvidia-powerd.service` and `nvidia-persistenced.service` **BEFORE** scanning `/proc` for GPU users (otherwise `nvidia-powerd` itself blocks Eco mode!).
     4. Scan `/proc/*/fd` and `/proc/*/maps` for open handles to `/dev/nvidia*` and the dGPU's resolved `/dev/dri/card*` and `/dev/dri/renderD*`.
        - If any protected process (`Hyprland`, `Xwayland`, `uwsm`, `systemd`, `quickshell`, `dbus-daemon`, `dbus-broker`, `sddm`, `gdm`, `greetd`, `login`) holds a handle: **abort with exit code 2** and never signal/kill it.
        - If any non-protected app holds a handle and `--force` is false: **abort with exit code 3** and list `comm(pid)`.
        - If `--force` is true: `SIGTERM` → wait up to 1.5 s → `SIGKILL` stragglers → wait 0.5 s → re-verify.
     5. Unbind audio function (`0000:64:00.1`) from its driver (`/sys/bus/pci/devices/<audio>/driver/unbind`) if bound.
     6. Unload kernel modules in dependency order via `modprobe -r`: `nvidia_drm`, `nvidia_modeset`, `nvidia_uvm`, `nvidia` (retry up to 5× with 400 ms sleep).
     7. Verify via `/proc/modules` that none of `nvidia`, `nvidia_drm`, `nvidia_modeset`, `nvidia_uvm` remain loaded. If any remain, **abort with exit code 4 BEFORE removing PCI or writing `dgpu_disable`**.
     8. Write `1` to `/sys/bus/pci/devices/<audio>/remove` (if present), then `/sys/bus/pci/devices/<gpu>/remove` (if present), sleep 400 ms.
     9. Write `1` to `/sys/class/firmware-attributes/asus-armoury/attributes/dgpu_disable/current_value`.
4. **NEVER wake a D3cold-suspended dGPU during `status` or detection.**
   - NEVER call `lspci`. Detect PCI devices exclusively by reading `/sys/bus/pci/devices/*/vendor` and `class`.
   - In `status`, read `/sys/bus/pci/devices/<dgpu>/power/runtime_status` and `power_state` first. ONLY call `nvidia-smi` when `runtime_status == "active"`.
5. **Detect AC power across ALL `Mains` and `USB` power supplies.**
   - The G14 charges via barrel (`ACAD`, `type=Mains`) **or** USB-C PD (`ucsi-source-psy-USBC000:001`, `002`, `type=USB`). Return `on_ac = true` if **any** `/sys/class/power_supply/*` with `type` in `{"Mains", "USB"}` has `online == "1"`.
6. **Handle the G14 suspend/resume quirk.**
   - S0ix resume on the GA403WR re-powers the dGPU even when Eco mode was active before sleep. Re-apply GPU policy 3 s after resume (`systemd/system-sleep` hook or `login1` `PrepareForSleep(false)`).
7. **NEVER edit anything under `/usr/share/omarchy/`.**
   - User desktop configs go only in `~/.config/uwsm/env.d/` and `~/.config/hypr/hyprland.lua`.
8. **Do NOT run destructive hardware transitions during `cargo test`.**
   - All sysfs/proc readers must accept a configurable base root (default `/`, overridable via a `SysRoot` struct in unit tests using `tempfile::TempDir`) so every unit test runs hermetically without touching live hardware.

---

## 3. Verified Machine Interface Reference

### 3.1 PCI & DRM Topology (Auto-detected with GA403WR fallbacks)
- **NVIDIA dGPU:** vendor `0x10de`, class `0x03*` → default `0000:64:00.0` (RTX 5070 Ti Mobile)
- **NVIDIA HDA Audio:** sibling function `<bus>:<dev>.1` → default `0000:64:00.1`
- **Parent PCIe Bridge:** parent directory of `readlink -f /sys/bus/pci/devices/<dgpu>` → default `0000:00:03.1`
- **AMD iGPU:** vendor `0x1002`, class `0x03*` → default `0000:65:00.0` (Radeon 890M)
- **dGPU DRM symlinks:** `/dev/dri/by-path/pci-<dgpu>-card`, `/dev/dri/by-path/pci-<dgpu>-render`

### 3.2 Sysfs Paths
- **ASUS Armoury attributes:** `/sys/class/firmware-attributes/asus-armoury/attributes/<name>/`
  - Files per attribute: `current_value`, `min_value`, `max_value`, `possible_values`
  - Verified attribute names on GA403WR:
    - `dgpu_disable` (`0` = enabled, `1` = disabled/Eco)
    - `gpu_mux_mode` (`0` = Ultimate/dGPU MUX, `1` = Standard/Hybrid MUX)
    - `panel_overdrive` (`0` / `1`)
    - `boot_sound` (`0` / `1`)
    - `charge_mode` (`0` / `1` / `2`)
    - `ppt_pl1_spl`, `ppt_pl2_sppt`, `ppt_pl3_fppt` (watts)
    - `nv_base_tgp`, `nv_dynamic_boost`, `nv_temp_target`, `nv_tgp`
- **CPU scaling:**
  - Boost: `/sys/devices/system/cpu/cpufreq/boost` (`0` / `1`, writable as root)
  - EPP: `/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference`
- **Battery:** `/sys/class/power_supply/BAT1/` (or first `type == "Battery"`):
  - `capacity` (%), `status` (`Charging`/`Discharging`/`Not charging`/`Full`), `current_now` (µA), `voltage_now` (µV), `charge_control_end_threshold` (%)
  - Power in Watts: `(current_now as f64 * voltage_now as f64) / 1e12` (fallback to `power_now / 1e6` if `power_now` exists)
- **Hwmon sensors** (scan `/sys/class/hwmon/hwmon*`, match `name`):
  - `name == "k10temp"` → `temp1_input` / 1000.0 (°C CPU)
  - `name == "amdgpu"` → `temp1_input` / 1000.0 (°C iGPU) and `power1_input` (fallback `power1_average`) / 1_000_000.0 (live APU PPT wattage in W — verified on GA403WR `power1_label = PPT`, zero root, zero dGPU wake)
  - `name == "asus"` → `fan1_input` (CPU RPM), `fan2_input` (GPU RPM)

### 3.3 Verified D-Bus Interfaces (`zbus::blocking`, System Bus)
1. **`xyz.ljones.Asusd`**
   - Path `/xyz/ljones`, Interface `xyz.ljones.Platform`:
     - Property `PlatformProfile` (`u32`, read/write): `0 = Balanced`, `1 = Performance`, `2 = Quiet`
     - Property `ChargeControlEndThreshold` (`u8`, read/write): `20..=100`
     - Method `NextPlatformProfile()`
     - Method `OneShotFullCharge()`
   - Path `/xyz/ljones/asus_armoury/<attr>`, Interface `xyz.ljones.AsusArmoury`:
     - Property `CurrentValue` (`i32`, read/write)
     - Property `MinValue` (`i32`, read), `MaxValue` (`i32`, read), `PossibleValues` (`Vec<i32>`, read)
     - Method `RestoreDefault()`
   - Path `/xyz/ljones`, Interface `xyz.ljones.FanCurves`:
     - Method `SetCurvesToDefaults(profile: u32)`
     - Method `FanCurveData(profile: u32)` (signature `a(s(yyyyyyyy)(yyyyyyyy)b)`)
2. **`org.freedesktop.UPower.PowerProfiles`**
   - Path `/org/freedesktop/UPower/PowerProfiles`, Interface `org.freedesktop.UPower.PowerProfiles`:
     - Property `ActiveProfile` (`String`, read/write): `"power-saver"`, `"balanced"`, `"performance"`
3. **`org.freedesktop.UPower`** (for optional Phase 2 daemon)
   - Path `/org/freedesktop/UPower`, Interface `org.freedesktop.UPower`:
     - Property `OnBattery` (`bool`, emits `PropertiesChanged`)
4. **Keyboard backlight, Aura effects & Slash LED:**
   - For Phase 1, keep `kbd` and `slash` simple and rock-solid by delegating to **`asusctl` 6.5.0 subcommands** (NEVER old `asusctl 5.x` flags like `asusctl slash --mode`!):
     - `asusctl leds get` / `asusctl leds set <off|low|med|high>` / `asusctl leds next|prev`
     - `asusctl aura effect <static|breathe|rainbow-cycle|pulse|comet>` (verify exact subcommand names with `asusctl aura effect --help`)
     - `asusctl slash get` / `asusctl slash list` / `asusctl slash set --enable|--disable` / `asusctl slash set --enable --mode <name>` / `asusctl slash set -l <0-255>`
   - Phase 2+ can optionally replace them with direct D-Bus discovery.

---

## 4. Repository Layout & Dependencies

### 4.1 Directory Structure (`~/sandboxes/ghelper-rs`)
```text
ghelper-rs/
├── Cargo.toml
├── PLAN.md
├── README.md
├── src/
│   ├── main.rs          # Entrypoint, dispatch CLI vs `root` subcommands
│   ├── cli.rs           # clap derive definitions for all subcommands & flags
│   ├── config.rs        # TOML config (/etc/ghelper/config.toml) load/save/validate
│   ├── sysfs.rs         # SysRoot abstraction, PCI scan, armoury, battery, hwmon, CPU
│   ├── proc_gpu.rs      # Pure-Rust /proc/<pid>/{fd,maps,comm} dGPU user scanner & killer
│   ├── gpu.rs           # Flock-locked Eco / Standard / Ultimate / Optimized state machine
│   ├── dbus_client.rs   # zbus::blocking wrappers for asusd & power-profiles-daemon
│   ├── display.rs       # Hyprland eDP monitor query & refresh rate switching (60/120 Hz)
│   ├── status.rs        # Human-readable ANSI dashboard + `--json` serializer
│   └── notify.rs        # Best-effort desktop notify-send to active UID>=1000 session
├── packaging/
│   ├── config.toml                  # Default config template
│   ├── 99-ghelper-power.rules       # udev AC/USB-C rule (no fixed --unit= name!)
│   ├── ghelper-boot.service         # systemd boot oneshot
│   ├── ghelper-gpu.sleep            # /usr/lib/systemd/system-sleep/ghelper-gpu
│   ├── ghelper.sudoers              # %wheel NOPASSWD: /usr/local/bin/ghelper root *
│   ├── 20-ghelper-gpu.uwsm          # Template for ~/.config/uwsm/env.d/20-ghelper-gpu
│   ├── PKGBUILD                     # Arch / Omarchy package recipe
│   ├── install.sh                   # Installs binary + system files + validates visudo
│   └── uninstall.sh                 # Clean removal
└── tests/
    └── integration_sysfs.rs         # Hermetic tests using mock sysfs + config
```

### 4.2 `Cargo.toml` (Keep Dependencies Minimal & Synchronous)
```toml
[package]
name = "ghelper"
version = "0.1.0"
edition = "2024"
description = "G-Helper CLI & power/GPU controller for ASUS ROG laptops on Linux"
license = "GPL-3.0-only"

[[bin]]
name = "ghelper"
path = "src/main.rs"

[dependencies]
anyhow = "1"
clap = { version = "4", features = ["derive"] }
libc = "0.2"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
toml = "0.8"
zbus = { version = "5", default-features = false, features = ["blocking-api"] }

[dev-dependencies]
tempfile = "3"

[profile.release]
opt-level = "z"
lto = true
codegen-units = 1
strip = true
```
> **Why `zbus` with `blocking-api` only?** Zero `tokio` dependency, fast compile times, tiny binary (~1.5–2.5 MB stripped), and trivial control flow for both the implementing agent and reviewers.

> **Security note on sudoers:** Do **not** allow `%wheel ALL=(root) NOPASSWD: /usr/local/bin/ghelper *`! Allow ONLY the narrow root entrypoint:
> `%wheel ALL=(root) NOPASSWD: /usr/local/bin/ghelper root *`
> AND inside `main.rs`, `ghelper root ...` must strictly parse a closed clap enum (`RootCmd`) with zero arbitrary shell execution and zero user-controlled paths.

---

## 5. Module-by-Module Specification

### 5.1 `src/config.rs`
- Default path: `/etc/ghelper/config.toml` (override via `GHELPER_CONFIG` env var only when running unprivileged tests; **when `geteuid() == 0` inside `root` subcommands, ALWAYS hardcode `/etc/ghelper/config.toml`** to prevent env-var privilege abuse!).
- Structs (using per-power-state `[battery]` / `[ac]` tables so every extra automation is strictly opt-in):
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(rename_all = "lowercase")]
  pub enum GpuPolicy { Optimized, Eco, Standard, Ultimate }

  #[derive(Debug, Clone, Default, Serialize, Deserialize)]
  pub struct PowerStatePrefs {
      pub refresh_hz: Option<u32>,      // 60 or 120; None = untouched
      pub overdrive: Option<bool>,      // None = untouched
      pub boost: Option<bool>,          // None = untouched
      pub profile: Option<String>,      // "quiet" | "balanced" | "performance"; None = untouched
      pub fan_preset: Option<String>,   // "silent" | "balanced" | "performance" | "auto"; None = untouched
      pub slash_mode: Option<String>,   // "Off" | "Static" | "Bounce" | ...; None = untouched
  }

  #[derive(Debug, Clone, Serialize, Deserialize)]
  pub struct Config {
      pub gpu_mode: GpuPolicy,          // default: Optimized (Eco on battery, Standard on AC)
      #[serde(default)]
      pub battery: PowerStatePrefs,     // default: all None (untouched)
      #[serde(default)]
      pub ac: PowerStatePrefs,          // default: all None (untouched)
  }
  ```
- `Config::load(path)` returns `Config::default()` if file is missing.
- `Config::save_atomic(path)` writes to `<path>.tmp.<pid>` with mode `0644`, `fsync`, and `rename`.
- Validate `refresh_hz` is `60` or `120` whenever `Some(...)`.

### 5.2 `src/sysfs.rs`
- Define `pub struct SysRoot { pub root: PathBuf }` with `SysRoot::system()` returning `/`.
- Implement clean, panic-free methods:
  - `detect_dgpu_pci(&self) -> DgpuTopology` (`pci_addr`, `audio_addr`, `bridge_addr`, `present: bool`):
    - Scan `<root>/sys/bus/pci/devices/*` for `vendor == "0x10de"` and `class.starts_with("0x03")`.
    - If found: read parent bridge via `canonicalize` (`parent()`), derive sibling audio `<slot>.1`.
    - If not found (e.g., already removed in Eco mode): return GA403WR defaults (`0000:64:00.0`, `0000:64:00.1`, `0000:00:03.1`, `present: false`).
  - `read_armoury(&self, attr: &str) -> Result<ArmouryAttr>` (`current: i32`, `min: Option<i32>`, `max: Option<i32>`, `possible: Vec<i32>`).
  - `write_armoury(&self, attr: &str, value: i32) -> Result<()>`.
  - `power_source(&self) -> PowerSource` (`AcBarrel(String)`, `AcUsbPd(String)`, `Battery`) + `is_on_ac(&self) -> bool`.
  - `battery_info(&self) -> Option<BatteryInfo>` (`capacity_pct`, `status`, `watts: f64`, `charge_limit_pct`).
  - `gpu_runtime_state(&self, pci: &str) -> GpuRuntimeState` (`Absent`, `Suspended { power_state }`, `Active { power_state }`, `Unknown`). **Never wakes GPU.**
  - `read_hwmon_sensors(&self) -> SensorReadings` (`cpu_temp_c: Option<f32>`, `igpu_temp_c: Option<f32>`, `apu_power_w: Option<f32>`, `cpu_fan_rpm: Option<u32>`, `gpu_fan_rpm: Option<u32>`).
  - `read_cpu_boost(&self) -> Option<bool>`, `write_cpu_boost(&self, on: bool) -> Result<()>`, `read_cpu_epp(&self) -> Option<String>`.
  - `nvidia_modules_loaded(&self) -> Vec<(String, u32)>`: parse `<root>/proc/modules`, returning any of `nvidia`, `nvidia_drm`, `nvidia_modeset`, `nvidia_uvm` with their refcount.

### 5.3 `src/proc_gpu.rs`
Replaces `lsof` completely in pure Rust:
- `pub struct GpuProcess { pub pid: i32, pub comm: String, pub protected: bool }`
- `find_dgpu_processes(sys: &SysRoot, dgpu_pci: &str) -> Vec<GpuProcess>`:
  1. Build target device set (`HashSet<String>`):
     - All non-directory entries matching `/dev/nvidia*` (e.g. `/dev/nvidia0`, `/dev/nvidiactl`, `/dev/nvidia-uvm`, `/dev/nvidia-modeset`, `/dev/nvidia-uvm-tools`).
     - Resolved canonical targets (`fs::canonicalize`) of `/dev/dri/by-path/pci-<dgpu_pci>-card` and `/dev/dri/by-path/pci-<dgpu_pci>-render`.
  2. Iterate numeric PID directories in `<root>/proc/`:
     - Check symlinks inside `/proc/<pid>/fd/*`: if `read_link` target is in the target device set → match.
     - Also check `/proc/<pid>/maps` lines ending with a path in the target device set → match.
     - On match, read `/proc/<pid>/comm` (trimmed), classify `protected` against:
       `["Hyprland", "Xwayland", "uwsm", "systemd", "quickshell", "dbus-daemon", "dbus-broker", "sddm", "gdm", "greetd", "login"]`.
     - Ignore `ENOENT`/`EACCES` gracefully (processes exit constantly).
  3. Return sorted, deduplicated by `pid`.
- `kill_non_protected_dgpu_processes(sys: &SysRoot, dgpu_pci: &str) -> Result<KillReport>`:
  - Send `libc::SIGTERM` to each non-protected PID.
  - Sleep 1500 ms; re-scan; send `libc::SIGKILL` to remaining non-protected PIDs; sleep 500 ms.
  - Return lists of `killed` and `skipped_protected`.

### 5.4 `src/gpu.rs`
All mutating functions require `geteuid() == 0` and acquire an exclusive `libc::flock(fd, LOCK_EX)` on `/run/ghelper.lock`:
- `switch_to_eco(sys: &SysRoot, force: bool, notify: bool) -> Result<EcoOutcome>`:
  - Follow **Invariant #3** step-by-step verbatim.
  - Return structured exit/error variants: `AlreadyEco`, `SwitchedToEco`, `BlockedByMux`, `BlockedByCompositor(Vec<GpuProcess>)` (exit code 2), `BlockedByApps(Vec<GpuProcess>)` (exit code 3), `ModulesBusy(Vec<(String, u32)>)` (exit code 4).
- `switch_to_standard(sys: &SysRoot, notify: bool) -> Result<StandardOutcome>`:
  1. If `gpu_mux_mode == 0`: write `1` to `gpu_mux_mode`, return `RebootRequiredForMux`.
  2. If `dgpu_disable == 1`: write `0` to `dgpu_disable`, sleep 900 ms.
  3. If `/sys/bus/pci/devices/<dgpu_pci>` does not exist:
     - Write `1` to `/sys/bus/pci/devices/<bridge>/rescan` (fallback `/sys/bus/pci/rescan`).
     - Poll up to 20× (250 ms each) re-running `detect_dgpu_pci()`; on attempt 6 also write `1` to `/sys/bus/pci/rescan`.
     - If still absent after 5 s, return clear error.
  4. Write `"auto"` to `power/control` on both `<dgpu_pci>` and `<audio_pci>` (enables RTD3 D3cold).
  5. Run `modprobe` for `nvidia`, `nvidia_uvm`, `nvidia_modeset`, `nvidia_drm`, then `/usr/bin/nvidia-modprobe -c0 -u` if present.
  6. If `sys.is_on_ac()`, start `nvidia-powerd.service`; else stop `nvidia-powerd.service`.
  7. Log via syslog/stderr and optionally call `notify::send_desktop(...)`.
- `switch_to_ultimate(sys: &SysRoot, do_reboot: bool) -> Result<()>`:
  1. If `dgpu_disable == 1`: write `0` to `dgpu_disable`, sleep 500 ms.
  2. Write `0` to `gpu_mux_mode`.
  3. Persist `gpu_mode = Ultimate` to `/etc/ghelper/config.toml`.
  4. If `do_reboot`: invoke `systemctl reboot`.
- `apply_power_policy(sys: &SysRoot, trigger: Trigger) -> Result<()>`:
  - If `trigger == Trigger::Udev`: sleep 1000 ms (debounce USB-C PD negotiation bursts).
  - Load `/etc/ghelper/config.toml`.
  - Determine `on_ac = sys.is_on_ac()`.
  - If `gpu_mux_mode != 0`:
    - `Optimized` → `on_ac ? switch_to_standard(notify) : switch_to_eco(false, notify)`
    - `Eco` → `switch_to_eco(false, false)`
    - `Standard` → `switch_to_standard(false)`
    - `Ultimate` → no-op
  - Apply any `Some(...)` fields from `if on_ac { &cfg.ac } else { &cfg.battery }` (`boost`, `overdrive`, `refresh_hz`, `profile`, `fan_preset`, `slash_mode`); leave all `None` fields untouched.

### 5.5 `src/dbus_client.rs`
Use `zbus::blocking::Connection::system()` and typed `#[zbus::proxy(...)]` traits:
- `AsusdPlatformProxy` (`xyz.ljones.Asusd`, `/xyz/ljones`, `xyz.ljones.Platform`):
  - `get_profile() -> Result<PlatformProfile>` (`0 => Balanced`, `1 => Performance`, `2 => Quiet`)
  - `set_profile(p: PlatformProfile) -> Result<()>`
  - `next_profile() -> Result<()>`
  - `charge_limit() -> Result<u8>`, `set_charge_limit(pct: u8) -> Result<()>`
  - `oneshot_full_charge() -> Result<()>`
- `AsusArmouryProxy` (`xyz.ljones.Asusd`, `/xyz/ljones/asus_armoury/<attr>`, `xyz.ljones.AsusArmoury`):
  - `set_current_value(val: i32) -> Result<()>` (allows unprivileged `wheel` users to set PPT, overdrive, boot_sound via `asusd` D-Bus without sudo!)
- `PowerProfilesProxy` (`org.freedesktop.UPower.PowerProfiles`, `/org/freedesktop/UPower/PowerProfiles`, `org.freedesktop.UPower.PowerProfiles`):
  - `active_profile() -> Result<String>`, `set_active_profile(&str) -> Result<()>`

### 5.6 `src/cli.rs`
Exact command tree (must preserve backwards compatibility with our existing bash `ghelper` CLI!):
```text
ghelper [status [--json]]
ghelper gpu <status|optimized [--force]|eco [--force]|standard|ultimate [--reboot]|apps|kill|apply>
ghelper run <cmd...>
ghelper profile [get|silent|quiet|balanced|turbo|performance|next]
ghelper boost [status|on|off]
ghelper ppt [status|spl <W>|sppt <W>|fppt <W>|nv-temp <C>]
ghelper battery [status|limit <20-100>|oneshot [pct]]
ghelper refresh [status|60|120]
ghelper overdrive [status|on|off]
ghelper kbd [status|off|low|med|high|next|prev|effect <static|breathe|rainbow|pulse|comet>]
ghelper slash [status|list|on|off|brightness <0-255>|mode <name>]
ghelper boot-sound [status|on|off]
ghelper fan [status|default|preset <silent|balanced|performance|auto>]
ghelper auto [status|refresh <on|off>|overdrive <on|off>|boost <on|off>]
ghelper root <eco [--force]|standard|optimized [--force]|ultimate [--reboot]|apply-power [--udev|--boot|--resume]|kill-gpu|boost <on|off>|set-config <key> <value>>   # hidden from --help
```
- Built-in G14-tested fan-curve presets for `ghelper fan preset` (points as `(temp_c, pwm_0_255)` applied to active profile's CPU fan via `xyz.ljones.FanCurves`, or `auto` = disable custom curves / restore firmware default):
  - `silent`: `[(45,12), (55,18), (65,30), (75,50), (85,71)]`
  - `balanced`: `[(45,12), (55,28), (65,48), (75,72), (85,94)]`
  - `performance`: `[(45,12), (52,35), (60,65), (70,100), (80,153)]`
- `ghelper auto refresh on` sets `battery.refresh_hz = Some(60)` and `ac.refresh_hz = Some(120)` (`off` clears both to `None`); similarly for `overdrive` (`Some(false)` / `Some(true)`) and `boost` (`Some(false)` / `Some(true)`).
Plus top-level shortcuts matching current CLI: `ghelper eco`, `ghelper standard`, `ghelper optimized`, `ghelper ultimate`.

### 5.7 `src/status.rs`
- Build a `StatusReport` struct deriving `Serialize` so `ghelper status --json` prints machine-readable JSON and `ghelper status` renders a clean ANSI dashboard (auto-disabling colors when `!std::io::stdout().is_terminal()`).
- Include:
  - Power source (`AC (ASUS Power Adapter)`, `AC (USB-C PD: ...)`, `Battery`)
  - Battery (`%`, status, live wattage `W`, charge limit `%`)
  - GPU hardware state + configured policy + active dGPU processes (if any)
  - Temperatures, Power & Fans (`CPU °C`, `iGPU °C`, `APU PPT W`, `CPU Fan RPM`, `GPU Fan RPM`)
  - Performance profile (`asusd` + `powerprofilesctl` + `EPP`)
  - CPU (`Boost ON/OFF`, `PPT SPL/SPPT/FPPT`)
  - Display (`eDP-* mode`, `Panel Overdrive`)
  - Extras (`Keyboard`, `Slash LED`, `Boot Sound`)
  - `Auto-AC` flags
- **Only** query `nvidia-smi --query-gpu=temperature.gpu,power.draw,memory.used --format=csv,noheader` when `gpu_runtime_state` is `Active`. Format temp with `°C` cleanly.

---

## 6. Phased Implementation Plan (Follow in Order)

### Phase 0: Toolchain & Repo Bootstrap
1. Check if `cargo` exists (`which cargo`). If missing, install Rust via `mise use -g rust@stable` (or `omarchy pkg add rust`).
2. Initialize `~/sandboxes/ghelper-rs` (`git init`, `Cargo.toml`, `.gitignore`, empty module files).
3. **Gate:** `cargo check` succeeds with 0 warnings.

### Phase 1: Pure Read-Only Core (`config.rs`, `sysfs.rs`, `proc_gpu.rs`, `status.rs`)
1. Implement `config.rs`, `sysfs.rs`, `proc_gpu.rs`, `dbus_client.rs` (read methods), `display.rs` (read method), and `status.rs`.
2. Write unit tests in `tests/integration_sysfs.rs` with `tempfile::TempDir` mocking:
   - PCI discovery (both dGPU present & absent)
   - `Mains` vs `USB` vs `Battery` power source detection
   - Battery wattage calculation
   - `/proc/<pid>/fd` scanning + protected vs non-protected classification
   - `/proc/modules` parsing
   - `Config` TOML round-trip & validation
3. **Gate:**
   - `cargo test` passes 100%.
   - `cargo run -- status` and `cargo run -- status --json | jq .` work on the live machine and **do not wake** a D3cold-suspended dGPU (verify `runtime_status` stays `suspended` before & after running `status`).

### Phase 2: Unprivileged Controls (`profile`, `ppt`, `battery`, `overdrive`, `refresh`, `kbd`, `slash`, `boot-sound`, `fan`, `run`)
1. Implement D-Bus setters in `dbus_client.rs`, Hyprland refresh switching in `display.rs`, and `ghelper run` (preserving `__EGL_VENDOR_LIBRARY_FILENAMES` override!).
2. **Gate:**
   - `cargo run -- ppt status`, `battery status`, `profile get`, `overdrive status`, `refresh status`, `auto status`, `gpu apps`, `help` all exit 0 with clean output.
   - `cargo clippy -- -D warnings` passes with 0 warnings.

### Phase 3: Privileged GPU & Power Engine (`gpu.rs`, `notify.rs`, `root` subcommands)
1. Implement `flock` locking, `switch_to_eco`, `switch_to_standard`, `switch_to_ultimate`, `apply_power_policy`, `kill_dgpu_apps`, `boost`, and `set-config`.
2. Enforce root check (`libc::geteuid() == 0`) and hardcoded `/etc/ghelper/config.toml` inside `root` subcommands.
3. Add unit tests for every state-machine guard (Ultimate MUX blocks Eco; protected compositor returns exit 2; busy app without `--force` returns exit 3; loaded modules block PCI remove/dgpu_disable with exit 4).
4. **Gate:**
   - `cargo test` and `cargo clippy -- -D warnings` pass.
   - `cargo build --release` succeeds; inspect binary size (`ls -lh target/release/ghelper` should be < 4 MB).

### Phase 4: Packaging & System Swap-In (Do NOT run `install.sh` automatically without user approval!)
1. Create all files in `packaging/`:
   - `99-ghelper-power.rules` (using `systemd-run --no-block --collect --description=ghelper-power-apply /usr/local/bin/ghelper root apply-power --udev` — **NO fixed `--unit=` flag**)
   - `ghelper-boot.service` (`After=asusd.service multi-user.target`, `ExecStartPre=/bin/sleep 2`, `ExecStart=/usr/local/bin/ghelper root apply-power --boot`)
   - `ghelper-gpu.sleep` (`post` → `sleep 3` → `/usr/local/bin/ghelper root apply-power --resume`)
   - `ghelper.sudoers` (`%wheel ALL=(root) NOPASSWD: /usr/local/bin/ghelper root *`)
   - `20-ghelper-gpu.uwsm` (resolving `/dev/dri/by-path/pci-0000:65:00.0-card` with `readlink -f`, exporting `AQ_DRM_DEVICES`, `LIBVA_DRIVER_NAME=radeonsi`, `__GLX_VENDOR_LIBRARY_NAME=mesa`, `__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json`)
   - `PKGBUILD` (Arch/Omarchy package recipe building with `cargo build --release --locked` and installing binary + udev/systemd/sudoers files)
   - `install.sh` (validates `visudo -cf`, installs `/usr/local/bin/ghelper`, removes old `/usr/local/lib/ghelper/ghelper-root`, reloads udev + systemd)
2. Validate all shell/sudoers files with `bash -n`, `sh -n`, and `visudo -cf`.
3. **Stop and hand off to Neon for audit before running `install.sh` on the live system.**

### Phase 5 (Optional Follow-Up): Interactive TUI, Resident Daemon & Omarchy Bar Widget
- **`ghelper tui` (`ratatui` + `crossterm`):** Compact G-Helper-style live dashboard (system snapshot with CPU/iGPU temps, APU PPT & battery watts, fan RPMs, GPU mode, profile, battery limit, keyboard, slash, and fan curve charts; `Tab`/`←`/`→`/`Enter`/`q`). **Important:** unlike `rog-helper`, the TUI must read `StatusReport` (never waking D3cold!) and background AC/battery switching must remain handled by udev/systemd/daemon even when the TUI is closed.
- **`ghelper daemon`:** Optional resident daemon listening to `UPower.OnBattery` and `login1.PrepareForSleep` via `zbus`, replacing udev shell-outs.
- **Omarchy Bar Plugin:** Quickshell QML widget consuming `ghelper status --json`.

---

## 7. Review Checklist for Neon (Post-Implementation Audit)

When Neon reviews the weaker AI's implementation before installing it system-wide, specifically verify:
1. **Privilege & Sudoers Safety:**
   - Does `ghelper.sudoers` restrict `NOPASSWD` strictly to `/usr/local/bin/ghelper root *`?
   - Does `ghelper root` ignore `GHELPER_CONFIG` / `GHELPER_SYSFS_ROOT` env vars when `euid == 0`?
   - Are there zero shell interpolations (`sh -c`) with untrusted arguments?
2. **GPU Teardown Safety (`src/gpu.rs`):**
   - Is `nvidia-powerd.service` stopped **before** `find_dgpu_processes`?
   - Does `eco` verify `/proc/modules` is clean **before** touching PCI `remove` or `dgpu_disable`?
   - Is `gpu_mux_mode == 0` checked before `eco`?
   - Is `flock` held across the entire transition (and `File` not dropped early)?
3. **D3cold Hygiene (`src/status.rs`, `src/sysfs.rs`):**
   - Does `ghelper status` avoid `lspci` and avoid `nvidia-smi` when `runtime_status == "suspended"`?
4. **Proc Scanner Correctness (`src/proc_gpu.rs`):**
   - Does it handle `/dev/dri/by-path/...` canonicalization AND both `fd` symlinks and `maps` entries?
   - Does it exclude `Hyprland`, `Xwayland`, `systemd` from `kill`?
5. **Packaging & Login Safety:**
   - Does `20-ghelper-gpu.uwsm` resolve symlinks via `readlink -f` (no colons in `AQ_DRM_DEVICES`) and include `__EGL_VENDOR_LIBRARY_FILENAMES`?
   - Does `99-ghelper-power.rules` omit `--unit=` so rapid USB-C PD events serialize via `flock` instead of colliding?
   - Are all `cargo test` and `cargo clippy -- -D warnings` checks green?
