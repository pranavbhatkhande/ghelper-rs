use ghelper::config::{Config, GpuPolicy};
use ghelper::dbus_client::{fan_curve_tuple, fan_preset_points};
use ghelper::display::parse_edp_monitor;
use ghelper::gpu::{
    EcoOutcome, StandardOutcome, switch_to_eco, switch_to_eco_policy, switch_to_standard,
};
use ghelper::proc_gpu::{find_dgpu_processes, maps_path};
use ghelper::status;
use ghelper::sysfs::{GpuRuntimeState, PowerSource, SysRoot, battery_watts, parse_nvidia_modules};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use tempfile::TempDir;

fn write(path: impl AsRef<Path>, contents: &str) {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

fn mock_root() -> (TempDir, SysRoot) {
    let tmp = TempDir::new().unwrap();
    let sys = SysRoot {
        root: tmp.path().to_path_buf(),
    };
    (tmp, sys)
}

fn add_pci(root: &Path, addr: &str, vendor: &str, class: &str, parent: Option<&str>) {
    let devices = root.join("sys/bus/pci/devices");
    fs::create_dir_all(&devices).unwrap();
    if let Some(parent) = parent {
        let real = root.join("sys/devices/pci0000:00").join(parent).join(addr);
        fs::create_dir_all(&real).unwrap();
        write(real.join("vendor"), &format!("{vendor}\n"));
        write(real.join("class"), &format!("{class}\n"));
        let _ = fs::remove_file(devices.join(addr));
        symlink(&real, devices.join(addr)).unwrap();
    } else {
        let dev = devices.join(addr);
        fs::create_dir_all(&dev).unwrap();
        write(dev.join("vendor"), &format!("{vendor}\n"));
        write(dev.join("class"), &format!("{class}\n"));
    }
}

fn add_armoury(root: &Path, attr: &str, current: i32) {
    let base = root.join(format!(
        "sys/class/firmware-attributes/asus-armoury/attributes/{attr}"
    ));
    write(base.join("current_value"), &format!("{current}\n"));
}

#[test]
fn pci_discovery_present_and_absent() {
    let (tmp, sys) = mock_root();
    let absent = sys.detect_dgpu_pci();
    assert!(!absent.present);
    assert!(absent.pci_addr.is_empty());
    assert!(absent.audio_addr.is_empty());
    assert!(absent.bridge_addr.is_none());

    add_pci(
        tmp.path(),
        "0000:64:00.0",
        "0x10de",
        "0x030000",
        Some("0000:00:03.1"),
    );
    add_pci(tmp.path(), "0000:65:00.0", "0x1002", "0x038000", None);
    let present = sys.detect_dgpu_pci();
    assert!(present.present);
    assert_eq!(present.pci_addr, "0000:64:00.0");
    assert_eq!(present.audio_addr, "0000:64:00.1");
    assert_eq!(present.bridge_addr.as_deref(), Some("0000:00:03.1"));
    assert_eq!(sys.detect_igpu_pci().as_deref(), Some("0000:65:00.0"));

    // Cached topology is preserved across Eco PCI removal.
    sys.save_dgpu_topology(&present);
    fs::remove_file(tmp.path().join("sys/bus/pci/devices/0000:64:00.0")).unwrap();
    let cached = sys.detect_dgpu_pci();
    assert!(!cached.present);
    assert_eq!(cached.pci_addr, "0000:64:00.0");
    assert_eq!(cached.audio_addr, "0000:64:00.1");
    assert_eq!(cached.bridge_addr.as_deref(), Some("0000:00:03.1"));
}

#[test]
fn power_source_mains_usb_battery() {
    let (tmp, sys) = mock_root();
    write(
        tmp.path().join("sys/class/power_supply/BAT1/type"),
        "Battery\n",
    );
    write(
        tmp.path().join("sys/class/power_supply/ACAD/type"),
        "Mains\n",
    );
    write(tmp.path().join("sys/class/power_supply/ACAD/online"), "0\n");
    write(
        tmp.path()
            .join("sys/class/power_supply/ucsi-source-psy-USBC000:001/type"),
        "USB\n",
    );
    write(
        tmp.path()
            .join("sys/class/power_supply/ucsi-source-psy-USBC000:001/online"),
        "0\n",
    );
    assert_eq!(sys.power_source(), PowerSource::Battery);
    assert!(!sys.is_on_ac());

    write(
        tmp.path()
            .join("sys/class/power_supply/ucsi-source-psy-USBC000:001/online"),
        "1\n",
    );
    assert_eq!(
        sys.power_source(),
        PowerSource::AcUsbPd("ucsi-source-psy-USBC000:001".into())
    );
    assert!(sys.is_on_ac());

    write(tmp.path().join("sys/class/power_supply/ACAD/online"), "1\n");
    assert_eq!(sys.power_source(), PowerSource::AcBarrel("ACAD".into()));
}

#[test]
fn battery_wattage_calculation() {
    let watts = battery_watts(Some(818_000), Some(16_695_000), None);
    assert!((watts - 13.65651).abs() < 0.0001);

    let (tmp, sys) = mock_root();
    write(
        tmp.path().join("sys/class/power_supply/BAT1/type"),
        "Battery\n",
    );
    write(
        tmp.path().join("sys/class/power_supply/BAT1/capacity"),
        "99\n",
    );
    write(
        tmp.path().join("sys/class/power_supply/BAT1/status"),
        "Discharging\n",
    );
    write(
        tmp.path().join("sys/class/power_supply/BAT1/current_now"),
        "818000\n",
    );
    write(
        tmp.path().join("sys/class/power_supply/BAT1/voltage_now"),
        "16695000\n",
    );
    write(
        tmp.path()
            .join("sys/class/power_supply/BAT1/charge_control_end_threshold"),
        "80\n",
    );
    let info = sys.battery_info().unwrap();
    assert_eq!(info.capacity_pct, 99);
    assert_eq!(info.status, "Discharging");
    assert!((info.watts - 13.65651).abs() < 0.0001);
    assert_eq!(info.charge_limit_pct, Some(80));
}

#[test]
fn proc_fd_scan_classifies_protected_and_apps() {
    let (tmp, sys) = mock_root();
    let nvidia = tmp.path().join("dev/nvidia0");
    write(&nvidia, "");
    let card = tmp.path().join("dev/dri/card1");
    write(&card, "");
    fs::create_dir_all(tmp.path().join("dev/dri/by-path")).unwrap();
    symlink(
        &card,
        tmp.path().join("dev/dri/by-path/pci-0000:64:00.0-card"),
    )
    .unwrap();

    write(tmp.path().join("proc/100/comm"), "Hyprland\n");
    fs::create_dir_all(tmp.path().join("proc/100/fd")).unwrap();
    symlink(&nvidia, tmp.path().join("proc/100/fd/3")).unwrap();

    write(tmp.path().join("proc/200/comm"), "firefox\n");
    write(
        tmp.path().join("proc/200/maps"),
        &format!(
            "7f00-7f01 r-xp 00000000 00:00 0 {}\n",
            card.to_string_lossy()
        ),
    );

    write(tmp.path().join("proc/300/comm"), "bash\n");
    fs::create_dir_all(tmp.path().join("proc/300/fd")).unwrap();

    let procs = find_dgpu_processes(&sys, "0000:64:00.0");
    assert_eq!(procs.len(), 2);
    assert_eq!(procs[0].pid, 100);
    assert!(procs[0].protected);
    assert_eq!(procs[1].pid, 200);
    assert!(!procs[1].protected);
}

#[test]
fn proc_modules_parsing() {
    let text = "\
nvidia_wmi_ec_backlight 12288 0 - Live 0x0
nvidia_drm 196608 1 nvidia_modeset, Live 0x0
nvidia 18440192 7 nvidia_uvm, Live 0x0
amdgpu 1 0 - Live 0x0
";
    let parsed = parse_nvidia_modules(text);
    assert_eq!(parsed, vec![("nvidia_drm".into(), 1), ("nvidia".into(), 7)]);

    let (tmp, sys) = mock_root();
    write(tmp.path().join("proc/modules"), text);
    assert_eq!(sys.nvidia_modules_loaded().len(), 2);
}

#[test]
fn config_toml_round_trip_and_validation() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("config.toml");
    let missing = Config::load(&path).unwrap();
    assert_eq!(missing.gpu_mode, GpuPolicy::Optimized);
    assert!(missing.battery.refresh_hz.is_none());

    let mut cfg = Config {
        gpu_mode: GpuPolicy::Eco,
        ..Config::default()
    };
    cfg.battery.refresh_hz = Some(60);
    cfg.ac.refresh_hz = Some(120);
    cfg.save_atomic(&path).unwrap();
    let loaded = Config::load(&path).unwrap();
    assert_eq!(loaded.gpu_mode, GpuPolicy::Eco);
    assert_eq!(loaded.battery.refresh_hz, Some(60));
    assert_eq!(loaded.ac.refresh_hz, Some(120));

    cfg.ac.refresh_hz = Some(240);
    assert!(cfg.validate().is_ok());
    cfg.ac.refresh_hz = Some(10);
    assert!(cfg.validate().is_err());
    cfg.ac.refresh_hz = Some(999);
    assert!(cfg.validate().is_err());
}

#[test]
fn gpu_runtime_never_requires_nvidia_smi() {
    let (tmp, sys) = mock_root();
    add_pci(tmp.path(), "0000:64:00.0", "0x10de", "0x030000", None);
    write(
        tmp.path()
            .join("sys/bus/pci/devices/0000:64:00.0/power/runtime_status"),
        "suspended\n",
    );
    write(
        tmp.path()
            .join("sys/bus/pci/devices/0000:64:00.0/power_state"),
        "D3cold\n",
    );
    assert_eq!(
        sys.gpu_runtime_state("0000:64:00.0"),
        GpuRuntimeState::Suspended {
            power_state: "D3cold".into()
        }
    );
}

fn setup_eco_base(tmp: &TempDir) {
    add_armoury(tmp.path(), "gpu_mux_mode", 1);
    add_armoury(tmp.path(), "dgpu_disable", 0);
    add_pci(tmp.path(), "0000:64:00.0", "0x10de", "0x030000", None);
    write(
        tmp.path().join("sys/bus/pci/devices/0000:64:00.0/remove"),
        "",
    );
    write(tmp.path().join("proc/modules"), "");
}

#[test]
fn eco_blocked_by_ultimate_mux() {
    let (tmp, sys) = mock_root();
    setup_eco_base(&tmp);
    add_armoury(tmp.path(), "gpu_mux_mode", 0);
    let outcome = switch_to_eco(&sys, false, false).unwrap();
    assert_eq!(outcome, EcoOutcome::BlockedByMux);
    assert_eq!(outcome.exit_code(), 1);
}

#[test]
fn eco_blocked_by_protected_compositor() {
    let (tmp, sys) = mock_root();
    setup_eco_base(&tmp);
    let nvidia = tmp.path().join("dev/nvidia0");
    write(&nvidia, "");
    write(tmp.path().join("proc/11/comm"), "Hyprland\n");
    fs::create_dir_all(tmp.path().join("proc/11/fd")).unwrap();
    symlink(&nvidia, tmp.path().join("proc/11/fd/4")).unwrap();
    let outcome = switch_to_eco(&sys, false, false).unwrap();
    match &outcome {
        EcoOutcome::BlockedByCompositor(procs) => {
            assert_eq!(procs[0].comm, "Hyprland");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(outcome.exit_code(), 2);
    assert_eq!(
        fs::read_to_string(tmp.path().join(
            "sys/class/firmware-attributes/asus-armoury/attributes/dgpu_disable/current_value"
        ))
        .unwrap()
        .trim(),
        "0"
    );
}

#[test]
fn eco_blocked_by_busy_app_without_force() {
    let (tmp, sys) = mock_root();
    setup_eco_base(&tmp);
    let nvidia = tmp.path().join("dev/nvidia0");
    write(&nvidia, "");
    write(tmp.path().join("proc/22/comm"), "blender\n");
    fs::create_dir_all(tmp.path().join("proc/22/fd")).unwrap();
    symlink(&nvidia, tmp.path().join("proc/22/fd/5")).unwrap();
    let outcome = switch_to_eco(&sys, false, false).unwrap();
    match &outcome {
        EcoOutcome::BlockedByApps(procs) => assert_eq!(procs[0].comm, "blender"),
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(outcome.exit_code(), 3);
}

#[test]
fn eco_modules_busy_blocks_pci_remove_and_dgpu_disable() {
    let (tmp, sys) = mock_root();
    setup_eco_base(&tmp);
    write(
        tmp.path().join("proc/modules"),
        "nvidia 18440192 7 - Live 0x0\nnvidia_drm 1 1 - Live 0x0\n",
    );
    write(
        tmp.path().join("sys/bus/pci/devices/0000:64:00.0/remove"),
        "0\n",
    );
    let outcome = switch_to_eco(&sys, false, false).unwrap();
    match &outcome {
        EcoOutcome::ModulesBusy(mods) => {
            assert!(mods.iter().any(|(n, _)| n == "nvidia"));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(outcome.exit_code(), 4);
    assert_eq!(
        fs::read_to_string(tmp.path().join(
            "sys/class/firmware-attributes/asus-armoury/attributes/dgpu_disable/current_value"
        ))
        .unwrap()
        .trim(),
        "0"
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("sys/bus/pci/devices/0000:64:00.0/remove"))
            .unwrap()
            .trim(),
        "0"
    );
}

#[test]
fn eco_policy_success_and_mux_preserves_config() {
    let (tmp, sys) = mock_root();
    setup_eco_base(&tmp);
    write(
        tmp.path().join("etc/ghelper/config.toml"),
        "gpu_mode = \"ultimate\"\n",
    );
    add_armoury(tmp.path(), "gpu_mux_mode", 0);
    assert_eq!(
        switch_to_eco_policy(&sys, false).unwrap(),
        EcoOutcome::BlockedByMux
    );
    // BlockedByMux must NOT overwrite gpu_mode = "ultimate"
    let cfg = Config::load(tmp.path().join("etc/ghelper/config.toml")).unwrap();
    assert_eq!(cfg.gpu_mode, GpuPolicy::Ultimate);

    // Switch back to Hybrid MUX and run clean Eco teardown
    add_armoury(tmp.path(), "gpu_mux_mode", 1);
    assert_eq!(
        switch_to_eco_policy(&sys, false).unwrap(),
        EcoOutcome::SwitchedToEco
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("sys/bus/pci/devices/0000:64:00.0/remove"))
            .unwrap()
            .trim(),
        "1"
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join(
            "sys/class/firmware-attributes/asus-armoury/attributes/dgpu_disable/current_value"
        ))
        .unwrap()
        .trim(),
        "1"
    );
    let cfg = Config::load(tmp.path().join("etc/ghelper/config.toml")).unwrap();
    assert_eq!(cfg.gpu_mode, GpuPolicy::Eco);
}

#[test]
fn standard_idempotent_and_mux_reboot() {
    let (tmp, sys) = mock_root();
    setup_eco_base(&tmp);
    write(
        tmp.path().join("proc/modules"),
        "nvidia 18440192 0 - Live 0x0\n",
    );
    write(
        tmp.path()
            .join("sys/bus/pci/devices/0000:64:00.0/power/control"),
        "on\n",
    );
    assert_eq!(
        switch_to_standard(&sys, false).unwrap(),
        StandardOutcome::AlreadyStandard
    );
    assert_eq!(
        fs::read_to_string(
            tmp.path()
                .join("sys/bus/pci/devices/0000:64:00.0/power/control")
        )
        .unwrap()
        .trim(),
        "auto"
    );

    add_armoury(tmp.path(), "gpu_mux_mode", 0);
    assert_eq!(
        switch_to_standard(&sys, false).unwrap(),
        StandardOutcome::RebootRequiredForMux
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join(
            "sys/class/firmware-attributes/asus-armoury/attributes/gpu_mux_mode/current_value"
        ))
        .unwrap()
        .trim(),
        "1"
    );
}

#[test]
fn fan_curve_tuple_puts_pwms_before_temps() {
    let pts = fan_preset_points("silent").unwrap();
    let (pwms, temps) = fan_curve_tuple(&pts);
    // First tuple is PWM (12..71), second tuple is Temp (45..255)
    assert_eq!(pwms, (12, 18, 30, 50, 71, 71, 71, 71));
    assert_eq!(temps, (45, 55, 65, 75, 85, 90, 95, 255));
}

#[test]
fn maps_path_handles_deleted_suffix_and_spaces() {
    assert_eq!(
        maps_path("7f00-7f01 rw-s 00000000 00:05 924 /dev/nvidia0 (deleted)"),
        Some("/dev/nvidia0")
    );
    assert_eq!(maps_path("7f00-7f01 r--p 00000000 00:00 0 [heap]"), None);
}

#[test]
fn parse_edp_monitor_extracts_resolution_and_scale() {
    let sample = "\
Monitor eDP-2 (ID 0):
\t2880x1800@120.00000 at 0x0
\tdescription: Samsung Display Corp. ATNA40CU05-0
\tscale: 1.60
\tavailableModes: 2880x1800@120.00Hz 2880x1800@60.00Hz 1920x1200@60.00Hz
\tfocused: yes
";
    let mon = parse_edp_monitor(sample).unwrap();
    assert_eq!(mon.name, "eDP-2");
    assert_eq!(mon.resolution, "2880x1800");
    assert_eq!(mon.scale, "1.60");
    assert_eq!(mon.short_mode(), "2880x1800@120Hz");
    assert_eq!(mon.available_rates, vec![60, 120]);
}

#[test]
fn config_validates_slash_mode_against_flag_injection() {
    let mut cfg = Config::default();
    assert!(cfg.set_key("battery.slash_mode", "Bounce").is_ok());
    assert!(cfg.set_key("battery.slash_mode", "Off").is_ok());
    assert!(cfg.set_key("battery.slash_mode", "--evil").is_err());
    assert!(cfg.set_key("battery.slash_mode", "foo bar").is_err());
}

#[test]
fn hermetic_status_collect_includes_apu_ppt_and_d3cold() {
    let (tmp, sys) = mock_root();
    add_armoury(tmp.path(), "gpu_mux_mode", 1);
    add_armoury(tmp.path(), "dgpu_disable", 0);
    add_pci(tmp.path(), "0000:64:00.0", "0x10de", "0x030000", None);
    write(
        tmp.path()
            .join("sys/bus/pci/devices/0000:64:00.0/power/runtime_status"),
        "suspended\n",
    );
    write(
        tmp.path()
            .join("sys/bus/pci/devices/0000:64:00.0/power_state"),
        "D3cold\n",
    );
    write(tmp.path().join("sys/class/hwmon/hwmon5/name"), "amdgpu\n");
    write(
        tmp.path().join("sys/class/hwmon/hwmon5/temp1_input"),
        "42000\n",
    );
    write(
        tmp.path().join("sys/class/hwmon/hwmon5/power1_input"),
        "5200000\n",
    );
    let report = status::collect(&sys);
    assert_eq!(report.gpu_runtime, "suspended/D3cold");
    assert!(report.nvidia_smi.is_none());
    assert_eq!(report.igpu_temp_c, Some(42.0));
    assert!((report.apu_power_w.unwrap() - 5.2).abs() < 0.01);
}

#[test]
fn intel_hardware_and_dmi_portability() {
    let (tmp, sys) = mock_root();
    assert_eq!(sys.machine_name(), "ASUS ROG Laptop");

    write(
        tmp.path().join("sys/class/dmi/id/product_name"),
        "ROG Zephyrus G14 GA403WR_GA403WR\n",
    );
    assert_eq!(sys.machine_name(), "ROG Zephyrus G14 GA403WR");

    // Intel iGPU, coretemp, xe hwmon, intel_pstate no_turbo, and BAT0 fallback
    add_pci(tmp.path(), "0000:00:02.0", "0x8086", "0x030000", None);
    assert_eq!(sys.detect_igpu_pci().as_deref(), Some("0000:00:02.0"));

    write(tmp.path().join("sys/class/hwmon/hwmon0/name"), "coretemp\n");
    write(
        tmp.path().join("sys/class/hwmon/hwmon0/temp1_input"),
        "55000\n",
    );
    write(tmp.path().join("sys/class/hwmon/hwmon1/name"), "xe\n");
    write(
        tmp.path().join("sys/class/hwmon/hwmon1/temp1_input"),
        "44000\n",
    );
    let sensors = sys.read_hwmon_sensors();
    assert_eq!(sensors.cpu_temp_c, Some(55.0));
    assert_eq!(sensors.igpu_temp_c, Some(44.0));

    write(
        tmp.path()
            .join("sys/devices/system/cpu/intel_pstate/no_turbo"),
        "0\n",
    );
    assert_eq!(sys.read_cpu_boost(), Some(true));
    sys.write_cpu_boost(false).unwrap();
    assert_eq!(sys.read_cpu_boost(), Some(false));
    assert_eq!(
        fs::read_to_string(
            tmp.path()
                .join("sys/devices/system/cpu/intel_pstate/no_turbo")
        )
        .unwrap()
        .trim(),
        "1"
    );

    write(
        tmp.path().join("sys/class/power_supply/BAT0/type"),
        "Battery\n",
    );
    write(
        tmp.path().join("sys/class/power_supply/BAT0/capacity"),
        "77\n",
    );
    write(
        tmp.path().join("sys/class/power_supply/BAT0/status"),
        "Charging\n",
    );
    let bat = sys.battery_info().unwrap();
    assert_eq!(bat.capacity_pct, 77);
    assert_eq!(bat.status, "Charging");
}

#[test]
fn protected_compositors_cover_major_desktops() {
    use ghelper::proc_gpu::is_protected_comm;
    for name in [
        "Hyprland",
        "sway",
        "niri",
        "kwin_wayland",
        "gnome-shell",
        "Xorg",
        "Xwayland",
        "sddm",
        "gdm",
    ] {
        assert!(is_protected_comm(name), "{name} should be protected");
    }
    assert!(!is_protected_comm("blender"));
    assert!(!is_protected_comm("python3"));
}

#[test]
fn pci_rescan_falls_back_to_global_bus() {
    let (tmp, sys) = mock_root();
    write(tmp.path().join("sys/bus/pci/rescan"), "0\n");
    sys.rescan_pci(None).unwrap();
    assert_eq!(
        fs::read_to_string(tmp.path().join("sys/bus/pci/rescan"))
            .unwrap()
            .trim(),
        "1"
    );
}
