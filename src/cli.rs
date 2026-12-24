use crate::config::{Config, config_path_for_euid};
use crate::dbus_client::{DbusClient, PlatformProfile};
use crate::display::{query_edp_monitor, set_refresh_hz};
use crate::gpu::{
    EcoOutcome, OptimizedOutcome, Trigger, apply_power_policy, kill_dgpu_apps, set_config_key,
    switch_to_eco_policy, switch_to_optimized_policy, switch_to_standard_policy,
    switch_to_ultimate,
};
use crate::proc_gpu::find_dgpu_processes;
use crate::status::print_status;
use crate::sysfs::SysRoot;
use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use std::os::unix::process::CommandExt;
use std::process::Command;

#[derive(Parser, Debug)]
#[command(
    name = "ghelper",
    version,
    about = "G-Helper for Linux — CLI, TUI, and GPU/power controller for ASUS ROG laptops",
    disable_help_subcommand = false
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Show power, GPU, CPU, display & LED dashboard
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Launch interactive G-Helper TUI dashboard
    Tui {
        /// Hide Hyprland special workspace on q/Esc instead of exiting (Shift+Q exits)
        #[arg(long)]
        persistent: bool,
    },
    /// GPU mode control
    Gpu {
        #[command(subcommand)]
        cmd: Option<GpuCmd>,
    },
    /// Eco mode (dGPU off)
    Eco {
        #[arg(long)]
        force: bool,
    },
    /// Standard / Hybrid mode
    #[command(alias = "hybrid")]
    Standard,
    /// Optimized: Eco on battery, Standard on AC
    #[command(alias = "auto-gpu")]
    Optimized {
        #[arg(long)]
        force: bool,
    },
    /// Ultimate hardware MUX
    Ultimate {
        #[arg(long)]
        reboot: bool,
    },
    /// Launch a command on the NVIDIA dGPU via PRIME offload
    Run {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        cmd: Vec<String>,
    },
    /// Performance profile
    Profile { action: Option<String> },
    /// CPU Turbo Boost
    Boost { action: Option<String> },
    /// PPT / NVIDIA temp limits
    Ppt {
        action: Option<String>,
        value: Option<i32>,
    },
    /// Battery charge limit
    Battery {
        action: Option<String>,
        value: Option<u8>,
    },
    /// Internal display refresh rate (Hz)
    Refresh { action: Option<String> },
    /// ASUS Panel Overdrive
    Overdrive { action: Option<String> },
    /// Keyboard backlight and Aura effects
    #[command(alias = "leds")]
    Kbd {
        action: Option<String>,
        effect: Option<String>,
    },
    /// Lid Slash LED
    Slash {
        action: Option<String>,
        value: Option<String>,
    },
    /// Boot sound
    #[command(name = "boot-sound")]
    BootSound { action: Option<String> },
    /// Fan curves
    Fan {
        action: Option<String>,
        preset: Option<String>,
    },
    /// Per-power-state automations
    Auto {
        feature: Option<String>,
        value: Option<String>,
    },
    /// Privileged hardware entrypoint
    #[command(hide = true)]
    Root {
        #[command(subcommand)]
        cmd: RootCmd,
    },
}

#[derive(Subcommand, Debug)]
enum GpuCmd {
    Status,
    #[command(alias = "auto")]
    Optimized {
        #[arg(long)]
        force: bool,
    },
    #[command(aliases = ["integrated", "igpu"])]
    Eco {
        #[arg(long)]
        force: bool,
    },
    #[command(alias = "hybrid")]
    Standard,
    #[command(aliases = ["dedicated", "dgpu", "mux"])]
    Ultimate {
        #[arg(long)]
        reboot: bool,
    },
    #[command(alias = "procs")]
    Apps,
    #[command(alias = "stop-apps")]
    Kill,
    Apply,
}

#[derive(Subcommand, Debug)]
enum RootCmd {
    Eco {
        #[arg(long)]
        force: bool,
    },
    Standard,
    Optimized {
        #[arg(long)]
        force: bool,
    },
    Ultimate {
        #[arg(long)]
        reboot: bool,
    },
    #[command(name = "apply-power")]
    ApplyPower {
        #[arg(long)]
        udev: bool,
        #[arg(long)]
        boot: bool,
        #[arg(long)]
        resume: bool,
    },
    #[command(name = "kill-gpu")]
    KillGpu,
    Boost {
        state: String,
    },
    #[command(name = "set-config")]
    SetConfig {
        key: String,
        value: String,
    },
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    let sys = SysRoot::from_env();
    match cli.command.unwrap_or(Commands::Status { json: false }) {
        Commands::Status { json } => print_status(&sys, json),
        Commands::Tui { persistent } => crate::tui::run(persistent),
        Commands::Gpu { cmd } => gpu_cmd(&sys, cmd.unwrap_or(GpuCmd::Status)),
        Commands::Eco { force } => invoke_root(&["eco"], force, false),
        Commands::Standard => invoke_root(&["standard"], false, false),
        Commands::Optimized { force } => invoke_root(&["optimized"], force, false),
        Commands::Ultimate { reboot } => invoke_root(&["ultimate"], false, reboot),
        Commands::Run { cmd } => run_on_dgpu(&sys, &cmd),
        Commands::Profile { action } => profile_cmd(action.as_deref().unwrap_or("get")),
        Commands::Boost { action } => boost_cmd(&sys, action.as_deref().unwrap_or("status")),
        Commands::Ppt { action, value } => {
            ppt_cmd(&sys, action.as_deref().unwrap_or("status"), value)
        }
        Commands::Battery { action, value } => {
            battery_cmd(&sys, action.as_deref().unwrap_or("status"), value)
        }
        Commands::Refresh { action } => refresh_cmd(action.as_deref().unwrap_or("status")),
        Commands::Overdrive { action } => {
            overdrive_cmd(&sys, action.as_deref().unwrap_or("status"))
        }
        Commands::Kbd { action, effect } => kbd_cmd(action.as_deref().unwrap_or("status"), effect),
        Commands::Slash { action, value } => {
            slash_cmd(action.as_deref().unwrap_or("status"), value)
        }
        Commands::BootSound { action } => {
            boot_sound_cmd(&sys, action.as_deref().unwrap_or("status"))
        }
        Commands::Fan { action, preset } => fan_cmd(action.as_deref().unwrap_or("status"), preset),
        Commands::Auto { feature, value } => {
            auto_cmd(feature.as_deref().unwrap_or("status"), value)
        }
        Commands::Root { cmd } => root_cmd(cmd),
    }
}

fn gpu_cmd(sys: &SysRoot, cmd: GpuCmd) -> Result<()> {
    match cmd {
        GpuCmd::Status => print_status(sys, false),
        GpuCmd::Optimized { force } => invoke_root(&["optimized"], force, false),
        GpuCmd::Eco { force } => invoke_root(&["eco"], force, false),
        GpuCmd::Standard => invoke_root(&["standard"], false, false),
        GpuCmd::Ultimate { reboot } => invoke_root(&["ultimate"], false, reboot),
        GpuCmd::Apps => {
            let topo = sys.detect_dgpu_pci();
            let apps = find_dgpu_processes(sys, &topo.pci_addr);
            if apps.is_empty() {
                println!("No processes are currently using the NVIDIA dGPU.");
            } else {
                println!("Processes using NVIDIA dGPU:");
                for p in apps {
                    println!("  - {}({})", p.comm, p.pid);
                }
            }
            Ok(())
        }
        GpuCmd::Kill => invoke_root(&["kill-gpu"], false, false),
        GpuCmd::Apply => invoke_root(&["apply-power"], false, false),
    }
}

pub fn sudo_binary_path() -> std::path::PathBuf {
    const TRUSTED_PATHS: [&str; 2] = ["/usr/local/bin/ghelper", "/usr/bin/ghelper"];
    if let Ok(exe) = std::env::current_exe()
        && TRUSTED_PATHS.iter().any(|p| exe == std::path::Path::new(p))
    {
        return exe;
    }
    for candidate in TRUSTED_PATHS {
        let path = std::path::Path::new(candidate);
        if path.is_file() {
            return path.to_path_buf();
        }
    }
    std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from(TRUSTED_PATHS[0]))
}

fn invoke_root(args: &[&str], force: bool, reboot: bool) -> Result<()> {
    if unsafe { libc::geteuid() } == 0 {
        let mut owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        if force {
            owned.push("--force".into());
        }
        if reboot {
            owned.push("--reboot".into());
        }
        return dispatch_root_args(&owned);
    }
    let exe = sudo_binary_path();
    let mut cmd = Command::new("/usr/bin/sudo");
    cmd.arg(exe).arg("root").args(args);
    if force {
        cmd.arg("--force");
    }
    if reboot {
        cmd.arg("--reboot");
    }
    let status = cmd.status().context("failed to invoke sudo ghelper root")?;
    std::process::exit(status.code().unwrap_or(1));
}

fn root_cmd(cmd: RootCmd) -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        bail!("ghelper root must be run as root");
    }
    // Privileged path always uses the live system root and hardcoded config.
    let sys = SysRoot::system();
    match cmd {
        RootCmd::Eco { force } => finish_eco(switch_to_eco_policy(&sys, force)?),
        RootCmd::Standard => {
            switch_to_standard_policy(&sys)?;
            Ok(())
        }
        RootCmd::Optimized { force } => match switch_to_optimized_policy(&sys, force)? {
            OptimizedOutcome::Eco(outcome) => finish_eco(outcome),
            OptimizedOutcome::Standard(_) | OptimizedOutcome::RebootRequiredForMux => Ok(()),
        },
        RootCmd::Ultimate { reboot } => switch_to_ultimate(&sys, reboot),
        RootCmd::ApplyPower { udev, boot, resume } => {
            let trigger = if udev {
                Trigger::Udev
            } else if boot {
                Trigger::Boot
            } else if resume {
                Trigger::Resume
            } else {
                Trigger::Manual
            };
            apply_power_policy(&sys, trigger)
        }
        RootCmd::KillGpu => {
            let code = kill_dgpu_apps(&sys)?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        RootCmd::Boost { state } => match state.as_str() {
            "on" | "1" => {
                sys.write_cpu_boost(true)?;
                println!("CPU Turbo Boost: ON");
                Ok(())
            }
            "off" | "0" => {
                sys.write_cpu_boost(false)?;
                println!("CPU Turbo Boost: OFF");
                Ok(())
            }
            _ => bail!("Usage: ghelper root boost on|off"),
        },
        RootCmd::SetConfig { key, value } => set_config_key(&sys, &key, &value),
    }
}

fn dispatch_root_args(args: &[String]) -> Result<()> {
    let cmd = match args.first().map(String::as_str) {
        Some("eco") => RootCmd::Eco {
            force: args.iter().any(|a| a == "--force"),
        },
        Some("standard") => RootCmd::Standard,
        Some("optimized") => RootCmd::Optimized {
            force: args.iter().any(|a| a == "--force"),
        },
        Some("ultimate") => RootCmd::Ultimate {
            reboot: args.iter().any(|a| a == "--reboot"),
        },
        Some("apply-power") => RootCmd::ApplyPower {
            udev: args.iter().any(|a| a == "--udev"),
            boot: args.iter().any(|a| a == "--boot"),
            resume: args.iter().any(|a| a == "--resume"),
        },
        Some("kill-gpu") => RootCmd::KillGpu,
        Some("boost") => RootCmd::Boost {
            state: args.get(1).cloned().unwrap_or_default(),
        },
        Some("set-config") => RootCmd::SetConfig {
            key: args.get(1).cloned().unwrap_or_default(),
            value: args.get(2).cloned().unwrap_or_default(),
        },
        _ => bail!("unknown root command"),
    };
    root_cmd(cmd)
}

fn finish_eco(outcome: EcoOutcome) -> Result<()> {
    let code = outcome.exit_code();
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn run_on_dgpu(sys: &SysRoot, cmd: &[String]) -> Result<()> {
    let dgpu_dis = sys.armoury_i32("dgpu_disable").unwrap_or(0);
    let topo = sys.detect_dgpu_pci();
    if dgpu_dis == 1 || !topo.present {
        eprintln!("Error: NVIDIA dGPU is currently powered off (Eco mode).");
        eprintln!("Plug into AC power (in Optimized mode) or run 'ghelper gpu standard' first.");
        std::process::exit(1);
    }
    const EGL_VENDORS: &str =
        "/usr/share/glvnd/egl_vendor.d/10_nvidia.json:/usr/share/glvnd/egl_vendor.d/50_mesa.json";
    if std::path::Path::new("/usr/bin/prime-run").is_file() {
        let err = Command::new("/usr/bin/prime-run")
            .args(cmd)
            .env("__EGL_VENDOR_LIBRARY_FILENAMES", EGL_VENDORS)
            .env("LIBVA_DRIVER_NAME", "nvidia")
            .env("NVD_BACKEND", "direct")
            .env("QT_FFMPEG_DECODING_HW_DEVICE_TYPES", "cuda,vulkan")
            .env("QT_FFMPEG_ENCODING_HW_DEVICE_TYPES", "cuda,vulkan")
            .exec();
        return Err(err).context("failed to exec /usr/bin/prime-run");
    }
    let Some((program, args)) = cmd.split_first() else {
        bail!("Usage: ghelper run <command...>");
    };
    let err = Command::new(program)
        .args(args)
        .env("__NV_PRIME_RENDER_OFFLOAD", "1")
        .env("__NV_PRIME_RENDER_OFFLOAD_PROVIDER", "NVIDIA-G0")
        .env("__GLX_VENDOR_LIBRARY_NAME", "nvidia")
        .env("__VK_LAYER_NV_optimus", "NVIDIA_only")
        .env("__EGL_VENDOR_LIBRARY_FILENAMES", EGL_VENDORS)
        .env("LIBVA_DRIVER_NAME", "nvidia")
        .env("NVD_BACKEND", "direct")
        .env("QT_FFMPEG_DECODING_HW_DEVICE_TYPES", "cuda,vulkan")
        .env("QT_FFMPEG_ENCODING_HW_DEVICE_TYPES", "cuda,vulkan")
        .exec();
    Err(err).with_context(|| format!("failed to exec {program}"))
}

fn profile_cmd(action: &str) -> Result<()> {
    let dbus = DbusClient::system()?;
    match action {
        "get" | "status" => {
            let p = dbus.get_profile()?;
            println!("Active profile: {}", p.as_str());
            println!(
                "powerprofilesctl: {}",
                dbus.active_profile().unwrap_or_else(|_| "unknown".into())
            );
            Ok(())
        }
        "silent" | "quiet" | "balanced" | "turbo" | "performance" => {
            let p = PlatformProfile::parse_cli(action)?;
            dbus.set_profile(p)?;
            println!("Profile set to {}.", p.as_str());
            Ok(())
        }
        "next" => {
            let p = dbus.next_profile()?;
            println!("Active profile: {}", p.as_str());
            Ok(())
        }
        _ => bail!("Usage: ghelper profile [get|silent|quiet|balanced|turbo|performance|next]"),
    }
}

fn boost_cmd(sys: &SysRoot, action: &str) -> Result<()> {
    match action {
        "status" | "get" => {
            match sys.read_cpu_boost() {
                Some(true) => println!("CPU Turbo Boost: ON"),
                Some(false) => println!("CPU Turbo Boost: OFF"),
                None => println!("CPU Turbo Boost: ?"),
            }
            Ok(())
        }
        "on" | "1" => invoke_root_boost("on"),
        "off" | "0" => invoke_root_boost("off"),
        _ => bail!("Usage: ghelper boost [status|on|off]"),
    }
}

fn invoke_root_boost(state: &str) -> Result<()> {
    if unsafe { libc::geteuid() } == 0 {
        return dispatch_root_args(&["boost".into(), state.into()]);
    }
    let exe = sudo_binary_path();
    let status = Command::new("/usr/bin/sudo")
        .arg(exe)
        .args(["root", "boost", state])
        .status()?;
    std::process::exit(status.code().unwrap_or(1));
}

fn ppt_cmd(sys: &SysRoot, action: &str, value: Option<i32>) -> Result<()> {
    match action {
        "status" | "get" => {
            for attr in [
                "ppt_pl1_spl",
                "ppt_pl2_sppt",
                "ppt_pl3_fppt",
                "nv_temp_target",
                "nv_dynamic_boost",
            ] {
                if let Ok(a) = sys.read_armoury(attr) {
                    println!(
                        "  {:<18} current={}  (range {}..{})",
                        attr,
                        a.current,
                        a.min.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                        a.max.map(|v| v.to_string()).unwrap_or_else(|| "?".into())
                    );
                }
            }
            Ok(())
        }
        "spl" | "pl1" => set_ppt("ppt_pl1_spl", value, "ghelper ppt spl <watts>"),
        "sppt" | "pl2" => set_ppt("ppt_pl2_sppt", value, "ghelper ppt sppt <watts>"),
        "fppt" | "pl3" => set_ppt("ppt_pl3_fppt", value, "ghelper ppt fppt <watts>"),
        "nv-temp" => set_ppt("nv_temp_target", value, "ghelper ppt nv-temp <celsius>"),
        _ => bail!("Usage: ghelper ppt [status|spl <W>|sppt <W>|fppt <W>|nv-temp <C>]"),
    }
}

fn set_ppt(attr: &str, value: Option<i32>, usage: &str) -> Result<()> {
    let Some(v) = value else {
        bail!("Usage: {usage}");
    };
    DbusClient::system()?.set_armoury(attr, v)?;
    println!("{attr} set to {v}");
    Ok(())
}

fn battery_cmd(sys: &SysRoot, action: &str, value: Option<u8>) -> Result<()> {
    match action {
        "status" | "info" => {
            if let Ok(limit) = DbusClient::system().and_then(|d| d.charge_limit()) {
                println!("Charge limit: {limit}%");
            }
            if let Some(b) = sys.battery_info() {
                println!(
                    "Current level: {}% ({}, {:.1} W)",
                    b.capacity_pct, b.status, b.watts
                );
            }
            Ok(())
        }
        "limit" => {
            let Some(pct) = value else {
                bail!("Usage: ghelper battery limit <20-100>");
            };
            if !(20..=100).contains(&pct) {
                bail!("Usage: ghelper battery limit <20-100>");
            }
            DbusClient::system()?.set_charge_limit(pct)?;
            println!("Battery charge limit set to {pct}%.");
            Ok(())
        }
        "oneshot" => match value {
            None | Some(100) => {
                DbusClient::system()?.oneshot_full_charge()?;
                println!("One-shot full charge (100%) requested.");
                Ok(())
            }
            Some(pct) if (20..=100).contains(&pct) => {
                let s = pct.to_string();
                run_asusctl(&["battery", "oneshot", &s])
            }
            Some(_) => bail!("Usage: ghelper battery oneshot [20-100]"),
        },
        _ => bail!("Usage: ghelper battery [status|limit <20-100>|oneshot [pct]]"),
    }
}

fn refresh_cmd(action: &str) -> Result<()> {
    match action {
        "status" | "get" => {
            let mon = query_edp_monitor()?;
            println!("Monitor {}:", mon.name);
            println!("\t{}", mon.mode_line);
            if !mon.available_rates.is_empty() {
                let rates = mon
                    .available_rates
                    .iter()
                    .map(|r| format!("{r}Hz"))
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("\tavailable: {rates}");
            }
            Ok(())
        }
        other => match other.parse::<u32>() {
            Ok(hz) => set_refresh_hz(hz),
            Err(_) => bail!("Usage: ghelper refresh [status|<hz>] (e.g. 60, 120, 165, 240)"),
        },
    }
}

fn overdrive_cmd(sys: &SysRoot, action: &str) -> Result<()> {
    match action {
        "status" | "get" => {
            match sys.armoury_i32("panel_overdrive") {
                Some(1) => println!("Panel Overdrive: ON"),
                Some(_) => println!("Panel Overdrive: OFF"),
                None => println!("Panel Overdrive: ?"),
            }
            Ok(())
        }
        "on" | "1" => {
            DbusClient::system()?.set_armoury("panel_overdrive", 1)?;
            println!("Panel Overdrive: ON");
            Ok(())
        }
        "off" | "0" => {
            DbusClient::system()?.set_armoury("panel_overdrive", 0)?;
            println!("Panel Overdrive: OFF");
            Ok(())
        }
        _ => bail!("Usage: ghelper overdrive [status|on|off]"),
    }
}

fn kbd_cmd(action: &str, effect: Option<String>) -> Result<()> {
    match action {
        "status" | "get" => run_asusctl(&["leds", "get"]),
        "off" | "low" | "med" | "high" => run_asusctl(&["leds", "set", action]),
        "next" | "prev" => run_asusctl(&["leds", action]),
        "effect" => {
            let Some(effect) = effect else {
                bail!("Usage: ghelper kbd effect <static|breathe|rainbow|pulse|comet>");
            };
            let mapped = match effect.as_str() {
                "static" => "static",
                "breathe" => "breathe",
                "rainbow" | "rainbow-cycle" => "rainbow-cycle",
                "pulse" => "pulse",
                "comet" => "comet",
                other => bail!("unknown aura effect: {other}"),
            };
            run_asusctl(&["aura", "effect", mapped])
        }
        _ => bail!(
            "Usage: ghelper kbd [status|off|low|med|high|next|prev|effect <static|breathe|rainbow|pulse|comet>]"
        ),
    }
}

fn slash_cmd(action: &str, value: Option<String>) -> Result<()> {
    match action {
        "status" | "get" => run_asusctl(&["slash", "get"]),
        "list" => run_asusctl(&["slash", "list"]),
        "on" | "enable" => run_asusctl(&["slash", "set", "--enable"]),
        "off" | "disable" => run_asusctl(&["slash", "set", "--disable"]),
        "brightness" => {
            let Some(v) = value else {
                bail!("Usage: ghelper slash brightness <0-255>");
            };
            let n: u8 = v.parse().context("brightness must be 0-255")?;
            run_asusctl(&["slash", "set", "-l", &n.to_string()])
        }
        "mode" => {
            let Some(name) = value else {
                bail!("Usage: ghelper slash mode <name>");
            };
            run_asusctl(&["slash", "set", "--enable", "--mode", &name])
        }
        _ => bail!("Usage: ghelper slash [status|list|on|off|brightness <0-255>|mode <name>]"),
    }
}

fn boot_sound_cmd(sys: &SysRoot, action: &str) -> Result<()> {
    match action {
        "status" | "get" => {
            match sys.armoury_i32("boot_sound") {
                Some(1) => println!("Boot Sound: ON"),
                Some(_) => println!("Boot Sound: OFF"),
                None => println!("Boot Sound: ?"),
            }
            Ok(())
        }
        "on" | "1" => {
            DbusClient::system()?.set_armoury("boot_sound", 1)?;
            println!("Boot Sound: ON");
            Ok(())
        }
        "off" | "0" => {
            DbusClient::system()?.set_armoury("boot_sound", 0)?;
            println!("Boot Sound: OFF");
            Ok(())
        }
        _ => bail!("Usage: ghelper boot-sound [status|on|off]"),
    }
}

fn fan_cmd(action: &str, preset: Option<String>) -> Result<()> {
    match action {
        "status" | "get" => match DbusClient::system().and_then(|d| d.fan_curves_summary()) {
            Ok(summary) if !summary.is_empty() => {
                println!("{summary}");
                Ok(())
            }
            _ => run_asusctl(&["fan-curve", "--get-enabled"]),
        },
        "default" => {
            DbusClient::system()?.restore_fan_defaults()?;
            println!("Fan curves restored to firmware defaults.");
            Ok(())
        }
        "preset" => {
            let Some(preset) = preset else {
                bail!("Usage: ghelper fan preset <silent|balanced|performance|auto>");
            };
            DbusClient::system()?.set_fan_preset(&preset)?;
            println!("Fan preset set to {preset}.");
            Ok(())
        }
        _ => bail!("Usage: ghelper fan [status|default|preset <silent|balanced|performance|auto>]"),
    }
}

fn auto_cmd(feature: &str, value: Option<String>) -> Result<()> {
    let path = config_path_for_euid(unsafe { libc::geteuid() });
    let cfg = Config::load(&path).unwrap_or_default();
    match feature {
        "status" => {
            println!("Automatic AC/battery settings ({}):", path.display());
            println!(
                "  GPU Mode:   {}  (set via 'ghelper gpu optimized|eco|standard|ultimate')",
                cfg.gpu_mode
            );
            println!(
                "  Refresh:    battery={:?} ac={:?}",
                cfg.battery.refresh_hz, cfg.ac.refresh_hz
            );
            println!(
                "  Overdrive:  battery={:?} ac={:?}",
                cfg.battery.overdrive, cfg.ac.overdrive
            );
            println!(
                "  CPU Boost:  battery={:?} ac={:?}",
                cfg.battery.boost, cfg.ac.boost
            );
            Ok(())
        }
        "refresh" | "overdrive" | "boost" => {
            let Some(val) = value else {
                bail!("Usage: ghelper auto {feature} on|off");
            };
            let on = match val.as_str() {
                "on" | "true" => true,
                "off" | "false" => false,
                _ => bail!("Usage: ghelper auto {feature} on|off"),
            };
            let key = format!("auto.{feature}");
            let value = if on { "on" } else { "off" };
            if unsafe { libc::geteuid() } == 0 {
                let sys = SysRoot::system();
                set_config_key(&sys, &key, value)
            } else {
                let exe = sudo_binary_path();
                let status = Command::new("/usr/bin/sudo")
                    .arg(exe)
                    .args(["root", "set-config", &key, value])
                    .status()?;
                std::process::exit(status.code().unwrap_or(1));
            }
        }
        _ => bail!("Usage: ghelper auto [status | refresh|overdrive|boost on|off]"),
    }
}

fn run_asusctl(args: &[&str]) -> Result<()> {
    let status = Command::new("asusctl").args(args).status()?;
    if !status.success() {
        bail!("asusctl {} failed", args.join(" "));
    }
    Ok(())
}
