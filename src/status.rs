use crate::config::{Config, config_path_for_euid};
use crate::dbus_client::DbusClient;
use crate::display::query_edp_monitor;
use crate::proc_gpu::find_dgpu_processes;
use crate::sysfs::{GpuRuntimeState, PowerSource, SysRoot};
use anyhow::Result;
use serde::Serialize;
use std::io::IsTerminal;
use std::process::Command;

#[derive(Debug, Clone, Serialize)]
pub struct StatusReport {
    pub model_name: String,
    pub power_source: String,
    pub on_ac: bool,
    pub battery_pct: Option<u32>,
    pub battery_status: Option<String>,
    pub battery_watts: Option<f64>,
    pub charge_limit_pct: Option<u32>,
    pub gpu_policy: String,
    pub gpu_hardware: String,
    pub gpu_runtime: String,
    pub dgpu_pci: String,
    pub dgpu_present: bool,
    pub dgpu_apps: Vec<String>,
    pub cpu_temp_c: Option<f32>,
    pub igpu_temp_c: Option<f32>,
    pub apu_power_w: Option<f32>,
    pub cpu_fan_rpm: Option<u32>,
    pub gpu_fan_rpm: Option<u32>,
    pub nvidia_smi: Option<String>,
    pub profile_asusd: Option<String>,
    pub profile_powerprofiles: Option<String>,
    pub epp: Option<String>,
    pub boost: Option<bool>,
    pub ppt_spl: Option<i32>,
    pub ppt_sppt: Option<i32>,
    pub ppt_fppt: Option<i32>,
    pub display: Option<String>,
    pub panel_overdrive: Option<bool>,
    pub keyboard: Option<String>,
    pub slash: Option<String>,
    pub boot_sound: Option<bool>,
    pub auto_refresh_battery: Option<u32>,
    pub auto_refresh_ac: Option<u32>,
    pub auto_overdrive_battery: Option<bool>,
    pub auto_overdrive_ac: Option<bool>,
    pub auto_boost_battery: Option<bool>,
    pub auto_boost_ac: Option<bool>,
}

pub fn collect(sys: &SysRoot) -> StatusReport {
    collect_with_options(sys, true)
}

/// Fast telemetry collection for the always-running TUI tick: skips external
/// CLI subprocesses (`asusctl slash get`, `hyprctl`) so background ticks do
/// pure sysfs/proc/D-Bus reads with zero forks and never wake D3cold.
pub fn collect_fast(sys: &SysRoot) -> StatusReport {
    collect_with_options(sys, false)
}

fn collect_with_options(sys: &SysRoot, query_external_cli: bool) -> StatusReport {
    let cfg_path = if sys.is_live() {
        config_path_for_euid(unsafe { libc::geteuid() })
    } else {
        sys.path("etc/ghelper/config.toml")
    };
    let cfg = Config::load(&cfg_path).unwrap_or_default();
    let power = sys.power_source();
    let battery = sys.battery_info();
    let topo = sys.detect_dgpu_pci();
    let runtime = sys.gpu_runtime_state(&topo.pci_addr);
    let mux = sys.armoury_i32("gpu_mux_mode").unwrap_or(1);
    let dgpu_disable = sys.armoury_i32("dgpu_disable").unwrap_or(0);
    let sensors = sys.read_hwmon_sensors();
    let apps = find_dgpu_processes(sys, &topo.pci_addr)
        .into_iter()
        .map(|p| format!("{}({})", p.comm, p.pid))
        .collect::<Vec<_>>();

    let nvidia_smi = match &runtime {
        GpuRuntimeState::Active { .. } if sys.is_live() => query_nvidia_smi(),
        _ => None,
    };

    let gpu_hardware = describe_gpu(mux, dgpu_disable, &runtime, nvidia_smi.as_deref());
    let gpu_runtime = match &runtime {
        GpuRuntimeState::Absent => "absent".into(),
        GpuRuntimeState::Suspended { power_state } => format!("suspended/{power_state}"),
        GpuRuntimeState::Active { power_state } => format!("active/{power_state}"),
        GpuRuntimeState::Unknown => "unknown".into(),
    };

    let dbus = if sys.is_live() {
        DbusClient::system().ok()
    } else {
        None
    };
    let profile_asusd = dbus
        .as_ref()
        .and_then(|d| d.get_profile().ok())
        .map(|p| p.as_str().to_string());
    let profile_powerprofiles = dbus.as_ref().and_then(|d| d.active_profile().ok());
    let display = if sys.is_live() && query_external_cli {
        query_edp_monitor()
            .ok()
            .map(|m| format!("{}: {}", m.name, m.short_mode()))
    } else {
        None
    };
    let slash = if sys.is_live() && query_external_cli {
        slash_label()
    } else {
        None
    };

    StatusReport {
        model_name: sys.machine_name(),
        power_source: power.label(),
        on_ac: !matches!(power, PowerSource::Battery),
        battery_pct: battery.as_ref().map(|b| b.capacity_pct),
        battery_status: battery.as_ref().map(|b| b.status.clone()),
        battery_watts: battery.as_ref().map(|b| b.watts),
        charge_limit_pct: battery.as_ref().and_then(|b| b.charge_limit_pct),
        gpu_policy: cfg.gpu_mode.to_string(),
        gpu_hardware,
        gpu_runtime,
        dgpu_pci: topo.pci_addr,
        dgpu_present: topo.present,
        dgpu_apps: apps,
        cpu_temp_c: sensors.cpu_temp_c,
        igpu_temp_c: sensors.igpu_temp_c,
        apu_power_w: sensors.apu_power_w,
        cpu_fan_rpm: sensors.cpu_fan_rpm,
        gpu_fan_rpm: sensors.gpu_fan_rpm,
        nvidia_smi,
        profile_asusd,
        profile_powerprofiles,
        epp: sys.read_cpu_epp(),
        boost: sys.read_cpu_boost(),
        ppt_spl: sys.armoury_i32("ppt_pl1_spl"),
        ppt_sppt: sys.armoury_i32("ppt_pl2_sppt"),
        ppt_fppt: sys.armoury_i32("ppt_pl3_fppt"),
        display,
        panel_overdrive: sys.armoury_i32("panel_overdrive").map(|v| v == 1),
        keyboard: keyboard_label(sys),
        slash,
        boot_sound: sys.armoury_i32("boot_sound").map(|v| v == 1),
        auto_refresh_battery: cfg.battery.refresh_hz,
        auto_refresh_ac: cfg.ac.refresh_hz,
        auto_overdrive_battery: cfg.battery.overdrive,
        auto_overdrive_ac: cfg.ac.overdrive,
        auto_boost_battery: cfg.battery.boost,
        auto_boost_ac: cfg.ac.boost,
    }
}

pub fn print_status(sys: &SysRoot, json: bool) -> Result<()> {
    let report = collect(sys);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    print_dashboard(&report);
    Ok(())
}

fn print_dashboard(r: &StatusReport) {
    let color = std::io::stdout().is_terminal();
    let (bold, dim, green, yellow, cyan, reset) = if color {
        (
            "\x1b[1m", "\x1b[2m", "\x1b[32m", "\x1b[33m", "\x1b[36m", "\x1b[0m",
        )
    } else {
        ("", "", "", "", "", "")
    };
    let gpu_color = if r.gpu_hardware.starts_with("Ultimate") {
        cyan
    } else if r.gpu_hardware.starts_with("Eco") || r.gpu_hardware.contains("sleeping") {
        green
    } else {
        yellow
    };

    println!("{bold}G-Helper — {}{reset}", r.model_name);
    println!("{dim}──────────────────────────────────────────────────────────{reset}");
    println!("  {:<14} {bold}{}{reset}", "Power:", r.power_source);
    println!(
        "  {:<14} {}% ({}, {:.1} W)  |  Charge limit: {}%",
        "Battery:",
        opt_u32(r.battery_pct),
        r.battery_status.as_deref().unwrap_or("?"),
        r.battery_watts.unwrap_or(0.0),
        opt_u32(r.charge_limit_pct)
    );
    println!(
        "  {:<14} {gpu_color}{}{reset}  (policy: {bold}{}{reset})",
        "GPU State:", r.gpu_hardware, r.gpu_policy
    );
    if !r.dgpu_apps.is_empty() {
        println!(
            "  {:<14} {yellow}{}{reset}",
            "dGPU Apps:",
            r.dgpu_apps.join(" ")
        );
    }
    println!(
        "  {:<14} CPU {}  |  iGPU {}  |  APU PPT {}",
        "Sensors:",
        fmt_temp(r.cpu_temp_c),
        fmt_temp(r.igpu_temp_c),
        fmt_watts(r.apu_power_w)
    );
    println!(
        "  {:<14} CPU {} RPM  |  GPU {} RPM",
        "Fans:",
        opt_u32(r.cpu_fan_rpm),
        opt_u32(r.gpu_fan_rpm)
    );
    println!(
        "  {:<14} {} (powerprofiles: {}, EPP: {})",
        "Profile:",
        r.profile_asusd.as_deref().unwrap_or("?"),
        r.profile_powerprofiles.as_deref().unwrap_or("?"),
        r.epp.as_deref().unwrap_or("?")
    );
    println!(
        "  {:<14} Boost: {}  |  PPT: SPL {}W / SPPT {}W / FPPT {}W",
        "CPU:",
        match r.boost {
            Some(true) => "ON",
            Some(false) => "OFF",
            None => "?",
        },
        opt_i32(r.ppt_spl),
        opt_i32(r.ppt_sppt),
        opt_i32(r.ppt_fppt)
    );
    println!(
        "  {:<14} {}  |  Panel Overdrive: {}",
        "Display:",
        r.display.as_deref().unwrap_or("?"),
        on_off(r.panel_overdrive)
    );
    println!(
        "  {:<14} Keyboard: {}  |  Slash LED: {}  |  Boot Sound: {}",
        "Extras:",
        r.keyboard.as_deref().unwrap_or("?"),
        r.slash.as_deref().unwrap_or("?"),
        on_off(r.boot_sound)
    );
    println!("  {:<14} {}", "Auto-AC:", format_auto_summary(r));
}

fn format_auto_summary(r: &StatusReport) -> String {
    let mut parts = Vec::new();
    if r.auto_refresh_battery.is_some() || r.auto_refresh_ac.is_some() {
        parts.push(format!(
            "refresh(bat={}Hz, ac={}Hz)",
            opt_u32(r.auto_refresh_battery),
            opt_u32(r.auto_refresh_ac)
        ));
    }
    if r.auto_overdrive_battery.is_some() || r.auto_overdrive_ac.is_some() {
        parts.push(format!(
            "overdrive(bat={}, ac={})",
            on_off(r.auto_overdrive_battery),
            on_off(r.auto_overdrive_ac)
        ));
    }
    if r.auto_boost_battery.is_some() || r.auto_boost_ac.is_some() {
        parts.push(format!(
            "boost(bat={}, ac={})",
            on_off(r.auto_boost_battery),
            on_off(r.auto_boost_ac)
        ));
    }
    if parts.is_empty() {
        "none (GPU mode only)".into()
    } else {
        parts.join(", ")
    }
}

fn describe_gpu(
    mux: i32,
    dgpu_disable: i32,
    runtime: &GpuRuntimeState,
    nvidia_smi: Option<&str>,
) -> String {
    if mux == 0 {
        return "Ultimate (Hardware MUX -> NVIDIA dGPU)".into();
    }
    match runtime {
        GpuRuntimeState::Absent if dgpu_disable == 1 => {
            "Eco (NVIDIA dGPU powered OFF — iGPU only)".into()
        }
        GpuRuntimeState::Suspended { power_state } => {
            format!("Standard / Hybrid (NVIDIA dGPU sleeping in {power_state} / ~0W)")
        }
        GpuRuntimeState::Active { power_state } => {
            if let Some(extra) = nvidia_smi {
                format!("Standard / Hybrid (NVIDIA dGPU active {power_state}: {extra})")
            } else {
                format!("Standard / Hybrid (NVIDIA dGPU active / {power_state})")
            }
        }
        GpuRuntimeState::Absent => format!("Transitional (dgpu_disable={dgpu_disable})"),
        GpuRuntimeState::Unknown => "Standard / Hybrid (NVIDIA dGPU state unknown)".into(),
    }
}

fn query_nvidia_smi() -> Option<String> {
    let output = Command::new("nvidia-smi")
        .args([
            "--query-gpu=temperature.gpu,power.draw,memory.used",
            "--format=csv,noheader",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&output.stdout);
    let line = line.lines().next()?.trim();
    let mut parts = line.split(',').map(|s| s.trim());
    let temp = parts.next()?;
    let power = parts.next().unwrap_or("?");
    let mem = parts.next().unwrap_or("?");
    Some(format!("{temp} °C, {power}, {mem}"))
}

fn keyboard_label(sys: &SysRoot) -> Option<String> {
    let (cur, max) = sys.kbd_brightness()?;
    let label = if max >= 3 {
        match cur {
            0 => "Off",
            1 => "Low",
            2 => "Med",
            _ => "High",
        }
    } else if cur == 0 {
        "Off"
    } else {
        "On"
    };
    Some(label.into())
}

fn slash_label() -> Option<String> {
    let output = Command::new("asusctl")
        .args(["slash", "get"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut enabled = None;
    let mut mode = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Slash LED:") {
            enabled = Some(rest.trim().to_string());
        }
        if let Some(rest) = line.strip_prefix("Mode:") {
            mode = Some(rest.trim().to_string());
        }
    }
    match (enabled, mode) {
        (Some(e), Some(m)) => Some(format!("{e} ({m})")),
        (Some(e), None) => Some(e),
        _ => None,
    }
}

fn fmt_temp(v: Option<f32>) -> String {
    v.map(|t| format!("{t:.0} °C"))
        .unwrap_or_else(|| "?".into())
}

fn fmt_watts(v: Option<f32>) -> String {
    v.map(|w| format!("{w:.1} W")).unwrap_or_else(|| "?".into())
}

fn opt_u32(v: Option<u32>) -> String {
    v.map(|n| n.to_string()).unwrap_or_else(|| "?".into())
}

fn opt_i32(v: Option<i32>) -> String {
    v.map(|n| n.to_string()).unwrap_or_else(|| "?".into())
}

fn on_off(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "ON",
        Some(false) => "OFF",
        None => "?",
    }
}
