use crate::config::{Config, DEFAULT_CONFIG_PATH, GpuPolicy, PowerStatePrefs};
use crate::dbus_client::{DbusClient, PlatformProfile};
use crate::display::apply_refresh_for_sessions;
use crate::notify::send_desktop;
use crate::proc_gpu::{
    GpuProcess, find_dgpu_processes, format_proc_list, kill_non_protected_dgpu_processes,
};
use crate::sysfs::SysRoot;
use anyhow::{Context, Result, bail};
use std::fs::{File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::process::Command;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EcoOutcome {
    AlreadyEco,
    SwitchedToEco,
    BlockedByMux,
    BlockedByCompositor(Vec<GpuProcess>),
    BlockedByApps(Vec<GpuProcess>),
    ModulesBusy(Vec<(String, u32)>),
}

impl EcoOutcome {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::AlreadyEco | Self::SwitchedToEco => 0,
            Self::BlockedByMux => 1,
            Self::BlockedByCompositor(_) => 2,
            Self::BlockedByApps(_) => 3,
            Self::ModulesBusy(_) => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StandardOutcome {
    SwitchedToStandard,
    AlreadyStandard,
    RebootRequiredForMux,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptimizedOutcome {
    RebootRequiredForMux,
    Standard(StandardOutcome),
    Eco(EcoOutcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Manual,
    Udev,
    Boot,
    Resume,
}

struct GpuLock {
    _file: File,
}

impl GpuLock {
    fn acquire(sys: &SysRoot) -> Result<Self> {
        let path = sys.path("run/ghelper.lock");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("failed to open lock {}", path.display()))?;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            bail!("failed to acquire exclusive flock on {}", path.display());
        }
        Ok(Self { _file: file })
    }
}

pub fn require_root(sys: &SysRoot) -> Result<()> {
    if sys.is_live() && unsafe { libc::geteuid() } != 0 {
        bail!("this action requires root (ghelper root ...)");
    }
    Ok(())
}

pub fn switch_to_eco(sys: &SysRoot, force: bool, notify: bool) -> Result<EcoOutcome> {
    require_root(sys)?;
    let _lock = GpuLock::acquire(sys)?;
    switch_to_eco_locked(sys, force, notify)
}

pub fn switch_to_eco_policy(sys: &SysRoot, force: bool) -> Result<EcoOutcome> {
    require_root(sys)?;
    let _lock = GpuLock::acquire(sys)?;
    let outcome = switch_to_eco_locked(sys, force, false)?;
    // Never overwrite gpu_mode=ultimate when BlockedByMux prevented leaving Ultimate mode.
    if outcome != EcoOutcome::BlockedByMux {
        persist_gpu_mode_locked(sys, GpuPolicy::Eco)?;
    }
    Ok(outcome)
}

fn switch_to_eco_locked(sys: &SysRoot, force: bool, notify: bool) -> Result<EcoOutcome> {
    let mux = sys.armoury_i32("gpu_mux_mode").unwrap_or(1);
    if mux == 0 {
        eprintln!(
            "Hardware MUX is set to Ultimate (NVIDIA dGPU driving internal display). Run 'ghelper gpu standard' or 'ghelper gpu optimized' and reboot first."
        );
        return Ok(EcoOutcome::BlockedByMux);
    }

    let topo = sys.detect_dgpu_pci();
    let dgpu_dis = sys.armoury_i32("dgpu_disable").unwrap_or(0);
    if dgpu_dis == 1 && !topo.present && sys.nvidia_modules_loaded().is_empty() {
        stop_nvidia_services(sys);
        println!("Already in Eco mode (NVIDIA dGPU powered off).");
        return Ok(EcoOutcome::AlreadyEco);
    }

    // Stop NVIDIA helper daemons BEFORE scanning /proc for GPU users.
    stop_nvidia_services(sys);

    let users = find_dgpu_processes(sys, &topo.pci_addr);
    let protected: Vec<_> = users.iter().filter(|p| p.protected).cloned().collect();
    let apps: Vec<_> = users.iter().filter(|p| !p.protected).cloned().collect();

    if !protected.is_empty() {
        eprintln!(
            "Display compositor is still holding the NVIDIA dGPU open: {}",
            format_proc_list(&protected)
        );
        eprintln!(
            "Log out and back in (or reboot) once so your compositor starts on the iGPU only (see packaging/20-ghelper-gpu.uwsm)."
        );
        if notify && sys.is_live() {
            send_desktop(
                "G-Helper: Log out once to enable live Eco",
                "Display compositor is still holding the dGPU from an older session.",
                "normal",
            );
        }
        return Ok(EcoOutcome::BlockedByCompositor(protected));
    }

    if !apps.is_empty() {
        if force {
            let _ = kill_non_protected_dgpu_processes(sys, &topo.pci_addr)?;
            let still = find_dgpu_processes(sys, &topo.pci_addr);
            let still_protected: Vec<_> = still.iter().filter(|p| p.protected).cloned().collect();
            if !still_protected.is_empty() {
                return Ok(EcoOutcome::BlockedByCompositor(still_protected));
            }
            let still_apps: Vec<_> = still.into_iter().filter(|p| !p.protected).collect();
            if !still_apps.is_empty() {
                return Ok(EcoOutcome::BlockedByApps(still_apps));
            }
        } else {
            eprintln!("NVIDIA dGPU is in use by: {}", format_proc_list(&apps));
            eprintln!("Close those apps or run 'ghelper gpu eco --force' (or 'ghelper gpu kill').");
            if notify && sys.is_live() {
                send_desktop(
                    "G-Helper: dGPU Busy",
                    &format!(
                        "Could not enter Eco mode; in use by: {}",
                        format_proc_list(&apps)
                    ),
                    "normal",
                );
            }
            return Ok(EcoOutcome::BlockedByApps(apps));
        }
    }

    if sys.pci_driver(&topo.audio_addr).is_some() {
        let _ = sys.unbind_pci(&topo.audio_addr);
    }

    unload_nvidia_modules(sys);
    let remaining = sys.nvidia_modules_loaded();
    if !remaining.is_empty() {
        eprintln!(
            "Failed to unload NVIDIA kernel modules: {}",
            remaining
                .iter()
                .map(|(n, r)| format!("{n}(ref={r})"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        eprintln!("Aborting Eco switch safely to avoid cutting power to a bound GPU.");
        return Ok(EcoOutcome::ModulesBusy(remaining));
    }

    if topo.present {
        sys.save_dgpu_topology(&topo);
    }
    sys.remove_pci(&topo.audio_addr)?;
    sys.remove_pci(&topo.pci_addr)?;
    if sys.is_live() {
        thread::sleep(Duration::from_millis(400));
    }

    sys.write_armoury("dgpu_disable", 1)?;
    println!("Switched to Eco mode: NVIDIA dGPU powered off (iGPU only).");
    if notify && sys.is_live() {
        send_desktop(
            "G-Helper: Eco Mode",
            "On battery — NVIDIA dGPU powered off (iGPU only).",
            "low",
        );
    }
    Ok(EcoOutcome::SwitchedToEco)
}

pub fn switch_to_standard(sys: &SysRoot, notify: bool) -> Result<StandardOutcome> {
    require_root(sys)?;
    let _lock = GpuLock::acquire(sys)?;
    switch_to_standard_locked(sys, notify)
}

pub fn switch_to_standard_policy(sys: &SysRoot) -> Result<StandardOutcome> {
    require_root(sys)?;
    let _lock = GpuLock::acquire(sys)?;
    persist_gpu_mode_locked(sys, GpuPolicy::Standard)?;
    switch_to_standard_locked(sys, false)
}

pub fn switch_to_optimized_policy(sys: &SysRoot, force: bool) -> Result<OptimizedOutcome> {
    require_root(sys)?;
    let _lock = GpuLock::acquire(sys)?;
    persist_gpu_mode_locked(sys, GpuPolicy::Optimized)?;
    let mux = sys.armoury_i32("gpu_mux_mode").unwrap_or(1);
    if mux == 0 {
        sys.write_armoury("gpu_mux_mode", 1)?;
        println!(
            "GPU mode set to Optimized (Eco on battery / Standard on AC). Hardware MUX switched back to Hybrid — reboot required."
        );
        return Ok(OptimizedOutcome::RebootRequiredForMux);
    }
    println!("GPU mode set to Optimized (Eco on battery / Standard on AC).");
    if sys.is_on_ac() {
        Ok(OptimizedOutcome::Standard(switch_to_standard_locked(
            sys, false,
        )?))
    } else {
        Ok(OptimizedOutcome::Eco(switch_to_eco_locked(
            sys, force, false,
        )?))
    }
}

fn switch_to_standard_locked(sys: &SysRoot, notify: bool) -> Result<StandardOutcome> {
    let mux = sys.armoury_i32("gpu_mux_mode").unwrap_or(1);
    if mux == 0 {
        sys.write_armoury("gpu_mux_mode", 1)?;
        println!(
            "Hardware MUX switched from Ultimate back to Standard/Hybrid (gpu_mux_mode=1). Reboot required to take effect."
        );
        if notify && sys.is_live() {
            send_desktop(
                "G-Helper: Reboot Required",
                "Hardware MUX set to Standard/Hybrid. Reboot to apply.",
                "normal",
            );
        }
        return Ok(StandardOutcome::RebootRequiredForMux);
    }

    let dgpu_dis = sys.armoury_i32("dgpu_disable").unwrap_or(0);
    let mut topo = sys.detect_dgpu_pci();
    let mods_loaded = !sys.nvidia_modules_loaded().is_empty();

    if dgpu_dis == 0 && topo.present && mods_loaded {
        sys.save_dgpu_topology(&topo);
        let _ = sys.set_power_control_auto(&topo.pci_addr);
        let _ = sys.set_power_control_auto(&topo.audio_addr);
        sync_nvidia_powerd(sys);
        println!("Already in Standard (Hybrid) mode (NVIDIA dGPU enabled).");
        return Ok(StandardOutcome::AlreadyStandard);
    }

    if dgpu_dis == 1 {
        sys.write_armoury("dgpu_disable", 0)?;
        if sys.is_live() {
            thread::sleep(Duration::from_millis(900));
        }
    }

    topo = sys.detect_dgpu_pci();
    if !topo.present {
        sys.rescan_pci(topo.bridge_addr.as_deref())?;
        if sys.is_live() {
            for attempt in 1..=20 {
                topo = sys.detect_dgpu_pci();
                if topo.present {
                    break;
                }
                if attempt == 6 {
                    let _ = sys.write_str("sys/bus/pci/rescan", "1\n");
                }
                thread::sleep(Duration::from_millis(250));
            }
        }
    }

    topo = sys.detect_dgpu_pci();
    if !topo.present {
        bail!("NVIDIA dGPU did not re-enumerate on PCIe bus after enabling dgpu_disable=0.");
    }

    sys.save_dgpu_topology(&topo);
    sys.set_power_control_auto(&topo.pci_addr)?;
    sys.set_power_control_auto(&topo.audio_addr)?;

    load_nvidia_modules(sys);
    sync_nvidia_powerd(sys);

    println!("Switched to Standard (Hybrid) mode: NVIDIA dGPU ready (use ghelper run / CUDA).");
    if notify && sys.is_live() {
        send_desktop(
            "G-Helper: Standard Mode",
            "Connected to power — NVIDIA dGPU enabled.",
            "low",
        );
    }
    Ok(StandardOutcome::SwitchedToStandard)
}

pub fn switch_to_ultimate(sys: &SysRoot, do_reboot: bool) -> Result<()> {
    require_root(sys)?;
    let _lock = GpuLock::acquire(sys)?;

    let dgpu_dis = sys.armoury_i32("dgpu_disable").unwrap_or(0);
    if dgpu_dis == 1 {
        sys.write_armoury("dgpu_disable", 0)?;
        if sys.is_live() {
            thread::sleep(Duration::from_millis(500));
        }
    }
    sys.write_armoury("gpu_mux_mode", 0)?;
    persist_gpu_mode_locked(sys, GpuPolicy::Ultimate)?;
    println!(
        "Hardware MUX switched to Ultimate (NVIDIA dGPU direct to display). Reboot required to apply."
    );
    if do_reboot && sys.is_live() {
        let _ = Command::new("/usr/bin/systemctl").arg("reboot").status();
    }
    Ok(())
}

pub fn apply_power_policy(sys: &SysRoot, trigger: Trigger) -> Result<()> {
    require_root(sys)?;
    if sys.is_live() {
        match trigger {
            Trigger::Udev => thread::sleep(Duration::from_millis(1000)),
            Trigger::Resume => thread::sleep(Duration::from_millis(3000)),
            Trigger::Boot | Trigger::Manual => {}
        }
    }
    let _lock = GpuLock::acquire(sys)?;
    let cfg = load_root_config(sys)?;
    let on_ac = sys.is_on_ac();
    let notify = trigger == Trigger::Udev;
    let mux = sys.armoury_i32("gpu_mux_mode").unwrap_or(1);

    if mux != 0 {
        match cfg.gpu_mode {
            GpuPolicy::Optimized => {
                if on_ac {
                    let _ = switch_to_standard_locked(sys, notify)?;
                } else {
                    let _ = switch_to_eco_locked(sys, false, notify)?;
                }
            }
            GpuPolicy::Eco => {
                let _ = switch_to_eco_locked(sys, false, false)?;
            }
            GpuPolicy::Standard => {
                let _ = switch_to_standard_locked(sys, false)?;
            }
            GpuPolicy::Ultimate => {}
        }
    }

    let prefs = if on_ac { &cfg.ac } else { &cfg.battery };
    apply_prefs(sys, prefs)?;
    Ok(())
}

fn persist_gpu_mode_locked(sys: &SysRoot, mode: GpuPolicy) -> Result<()> {
    let path = config_path(sys);
    let mut cfg = Config::load(&path)?;
    cfg.gpu_mode = mode;
    cfg.save_atomic(&path)
}

pub fn set_config_key(sys: &SysRoot, key: &str, value: &str) -> Result<()> {
    require_root(sys)?;
    let _lock = GpuLock::acquire(sys)?;
    let path = config_path(sys);
    let mut cfg = Config::load(&path)?;
    cfg.set_key(key, value)?;
    cfg.save_atomic(&path)?;
    println!("Updated {key}={value} in {}", path.display());
    Ok(())
}

pub fn kill_dgpu_apps(sys: &SysRoot) -> Result<i32> {
    require_root(sys)?;
    let _lock = GpuLock::acquire(sys)?;
    let topo = sys.detect_dgpu_pci();
    let report = kill_non_protected_dgpu_processes(sys, &topo.pci_addr)?;
    if report.killed.is_empty() && report.skipped_protected.is_empty() {
        println!("No processes are currently using the NVIDIA dGPU.");
        return Ok(0);
    }
    if !report.killed.is_empty() {
        println!(
            "Stopped dGPU processes: {}",
            format_proc_list(&report.killed)
        );
    }
    if !report.skipped_protected.is_empty() {
        eprintln!(
            "Skipped display/system processes holding the dGPU: {}",
            format_proc_list(&report.skipped_protected)
        );
        return Ok(2);
    }
    Ok(0)
}

fn apply_prefs(sys: &SysRoot, prefs: &PowerStatePrefs) -> Result<()> {
    if let Some(boost) = prefs.boost {
        let _ = sys.write_cpu_boost(boost);
    }
    if let Some(overdrive) = prefs.overdrive {
        let _ = sys.write_armoury("panel_overdrive", i32::from(overdrive));
    }
    if !sys.is_live() {
        return Ok(());
    }
    if let Some(hz) = prefs.refresh_hz {
        apply_refresh_for_sessions(hz);
    }
    if let Some(profile) = prefs.profile.as_deref()
        && let Ok(p) = PlatformProfile::parse_cli(profile)
        && let Ok(dbus) = DbusClient::system()
    {
        let _ = dbus.set_profile(p);
    }
    if let Some(preset) = prefs.fan_preset.as_deref()
        && let Ok(dbus) = DbusClient::system()
    {
        let _ = dbus.set_fan_preset(preset);
    }
    if let Some(mode) = prefs.slash_mode.as_deref() {
        apply_slash_mode(mode);
    }
    Ok(())
}

fn apply_slash_mode(mode: &str) {
    if mode.eq_ignore_ascii_case("off") {
        let _ = Command::new("/usr/bin/asusctl")
            .args(["slash", "set", "--disable"])
            .status();
    } else {
        let _ = Command::new("/usr/bin/asusctl")
            .args(["slash", "set", "--enable", "--mode", mode])
            .status();
    }
}

fn load_root_config(sys: &SysRoot) -> Result<Config> {
    Config::load(config_path(sys))
}

fn config_path(sys: &SysRoot) -> std::path::PathBuf {
    if sys.is_live() {
        std::path::PathBuf::from(DEFAULT_CONFIG_PATH)
    } else {
        sys.path("etc/ghelper/config.toml")
    }
}

fn sync_nvidia_powerd(sys: &SysRoot) {
    if sys.is_on_ac() {
        start_service(sys, "nvidia-powerd.service");
    } else {
        stop_service(sys, "nvidia-powerd.service");
    }
}

fn stop_nvidia_services(sys: &SysRoot) {
    stop_service(sys, "nvidia-powerd.service");
    stop_service(sys, "nvidia-persistenced.service");
}

fn stop_service(sys: &SysRoot, name: &str) {
    if !sys.is_live() {
        return;
    }
    let _ = Command::new("/usr/bin/systemctl")
        .args(["stop", name])
        .status();
}

fn start_service(sys: &SysRoot, name: &str) {
    if !sys.is_live() {
        return;
    }
    let _ = Command::new("/usr/bin/systemctl")
        .args(["start", name])
        .status();
}

fn unload_nvidia_modules(sys: &SysRoot) {
    if !sys.is_live() {
        return;
    }
    for _ in 0..5 {
        let _ = Command::new("/usr/bin/modprobe")
            .args(["-r", "nvidia_drm", "nvidia_modeset", "nvidia_uvm", "nvidia"])
            .status();
        if sys.nvidia_modules_loaded().is_empty() {
            return;
        }
        thread::sleep(Duration::from_millis(400));
    }
}

fn load_nvidia_modules(sys: &SysRoot) {
    if !sys.is_live() {
        return;
    }
    for module in ["nvidia", "nvidia_uvm", "nvidia_modeset", "nvidia_drm"] {
        let _ = Command::new("/usr/bin/modprobe").arg(module).status();
    }
    if std::path::Path::new("/usr/bin/nvidia-modprobe").exists() {
        let _ = Command::new("/usr/bin/nvidia-modprobe")
            .args(["-c0", "-u"])
            .status();
    }
}
