use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

pub const NVIDIA_VENDOR: &str = "0x10de";
pub const AMD_VENDOR: &str = "0x1002";
pub const INTEL_VENDOR: &str = "0x8086";

const DGPU_STATE_REL: &str = "run/ghelper-dgpu.state";
const NVIDIA_MODULE_NAMES: [&str; 4] = ["nvidia", "nvidia_drm", "nvidia_modeset", "nvidia_uvm"];

#[derive(Debug, Clone)]
pub struct SysRoot {
    pub root: PathBuf,
}

impl SysRoot {
    pub fn system() -> Self {
        Self {
            root: PathBuf::from("/"),
        }
    }

    pub fn from_env() -> Self {
        if unsafe { libc::geteuid() } == 0 {
            return Self::system();
        }
        if let Ok(root) = std::env::var("GHELPER_SYSFS_ROOT") {
            return Self {
                root: PathBuf::from(root),
            };
        }
        Self::system()
    }

    pub fn is_live(&self) -> bool {
        self.root == Path::new("/")
    }

    pub fn path(&self, rel: impl AsRef<Path>) -> PathBuf {
        let rel = rel.as_ref();
        let rel = rel.strip_prefix("/").unwrap_or(rel);
        if self.is_live() {
            Path::new("/").join(rel)
        } else {
            self.root.join(rel)
        }
    }

    pub fn read_trim(&self, rel: impl AsRef<Path>) -> Option<String> {
        fs::read_to_string(self.path(rel))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn write_str(&self, rel: impl AsRef<Path>, value: &str) -> Result<()> {
        let path = self.path(rel);
        fs::write(&path, value).with_context(|| format!("failed to write {}", path.display()))
    }

    pub fn exists(&self, rel: impl AsRef<Path>) -> bool {
        self.path(rel).exists()
    }

    pub fn machine_name(&self) -> String {
        let raw = self
            .read_trim("sys/class/dmi/id/product_name")
            .or_else(|| self.read_trim("sys/class/dmi/id/board_name"));
        match raw {
            Some(name) => clean_dmi_name(&name),
            None => "ASUS ROG Laptop".into(),
        }
    }

    pub fn detect_dgpu_pci(&self) -> DgpuTopology {
        let devices = self.path("sys/bus/pci/devices");
        if let Ok(entries) = fs::read_dir(&devices) {
            let mut entries: Vec<_> = entries.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let vendor = fs::read_to_string(path.join("vendor"))
                    .ok()
                    .map(|s| s.trim().to_string());
                let class = fs::read_to_string(path.join("class"))
                    .ok()
                    .map(|s| s.trim().to_string());
                if vendor.as_deref() == Some(NVIDIA_VENDOR)
                    && class.as_deref().is_some_and(|c| c.starts_with("0x03"))
                {
                    let pci_addr = entry.file_name().to_string_lossy().into_owned();
                    let audio_addr = sibling_function(&pci_addr, 1);
                    let bridge_addr = parent_bridge(&path);
                    return DgpuTopology {
                        pci_addr,
                        audio_addr,
                        bridge_addr,
                        present: true,
                    };
                }
            }
        }
        if let Some(cached) = self.load_cached_dgpu_topology() {
            return cached;
        }
        DgpuTopology {
            pci_addr: String::new(),
            audio_addr: String::new(),
            bridge_addr: None,
            present: false,
        }
    }

    pub fn save_dgpu_topology(&self, topo: &DgpuTopology) {
        if topo.pci_addr.is_empty() {
            return;
        }
        let path = self.path(DGPU_STATE_REL);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let bridge = topo.bridge_addr.as_deref().unwrap_or("");
        let contents = format!("{}\n{}\n{}\n", topo.pci_addr, topo.audio_addr, bridge);
        let _ = fs::write(path, contents);
    }

    fn load_cached_dgpu_topology(&self) -> Option<DgpuTopology> {
        let text = fs::read_to_string(self.path(DGPU_STATE_REL)).ok()?;
        let mut lines = text.lines();
        let pci_addr = lines.next()?.trim().to_string();
        if pci_addr.is_empty() {
            return None;
        }
        let audio_addr = lines
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| sibling_function(&pci_addr, 1));
        let bridge_addr = lines
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        Some(DgpuTopology {
            pci_addr,
            audio_addr,
            bridge_addr,
            present: false,
        })
    }

    pub fn detect_igpu_pci(&self) -> Option<String> {
        let devices = self.path("sys/bus/pci/devices");
        let entries = fs::read_dir(devices).ok()?;
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let vendor = fs::read_to_string(path.join("vendor"))
                .ok()
                .map(|s| s.trim().to_string());
            let class = fs::read_to_string(path.join("class"))
                .ok()
                .map(|s| s.trim().to_string());
            if matches!(vendor.as_deref(), Some(AMD_VENDOR | INTEL_VENDOR))
                && class.as_deref().is_some_and(|c| c.starts_with("0x03"))
            {
                return Some(entry.file_name().to_string_lossy().into_owned());
            }
        }
        None
    }

    pub fn read_armoury(&self, attr: &str) -> Result<ArmouryAttr> {
        let base = format!("sys/class/firmware-attributes/asus-armoury/attributes/{attr}");
        let current = self
            .read_trim(format!("{base}/current_value"))
            .ok_or_else(|| anyhow::anyhow!("missing armoury attribute {attr}"))?
            .parse::<i32>()
            .with_context(|| format!("invalid current_value for {attr}"))?;
        let min = self
            .read_trim(format!("{base}/min_value"))
            .and_then(|s| s.parse().ok());
        let max = self
            .read_trim(format!("{base}/max_value"))
            .and_then(|s| s.parse().ok());
        let possible = self
            .read_trim(format!("{base}/possible_values"))
            .map(|s| {
                s.split(|c: char| c == ';' || c == ',' || c.is_whitespace())
                    .filter(|p| !p.is_empty())
                    .filter_map(|p| p.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        Ok(ArmouryAttr {
            current,
            min,
            max,
            possible,
        })
    }

    pub fn write_armoury(&self, attr: &str, value: i32) -> Result<()> {
        let rel =
            format!("sys/class/firmware-attributes/asus-armoury/attributes/{attr}/current_value");
        if !self.exists(&rel) {
            bail!("ASUS firmware attribute not writable: {attr}");
        }
        self.write_str(&rel, &format!("{value}\n"))
    }

    pub fn armoury_i32(&self, attr: &str) -> Option<i32> {
        self.read_armoury(attr).ok().map(|a| a.current)
    }

    pub fn power_source(&self) -> PowerSource {
        let dir = self.path("sys/class/power_supply");
        let mut usb: Option<String> = None;
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut supplies: Vec<_> = entries.flatten().collect();
            supplies.sort_by_key(|e| e.file_name());
            for entry in &supplies {
                let path = entry.path();
                let ty = fs::read_to_string(path.join("type"))
                    .ok()
                    .map(|s| s.trim().to_string());
                let online = fs::read_to_string(path.join("online"))
                    .ok()
                    .map(|s| s.trim().to_string());
                let name = entry.file_name().to_string_lossy().into_owned();
                if ty.as_deref() == Some("Mains") && online.as_deref() == Some("1") {
                    return PowerSource::AcBarrel(name);
                }
                if ty.as_deref() == Some("USB") && online.as_deref() == Some("1") && usb.is_none() {
                    usb = Some(name);
                }
            }
        }
        if let Some(name) = usb {
            PowerSource::AcUsbPd(name)
        } else {
            PowerSource::Battery
        }
    }

    pub fn is_on_ac(&self) -> bool {
        !matches!(self.power_source(), PowerSource::Battery)
    }

    pub fn battery_info(&self) -> Option<BatteryInfo> {
        let dir = self.path("sys/class/power_supply");
        let bat = ["BAT1", "BAT0"]
            .into_iter()
            .map(|name| dir.join(name))
            .find(|p| p.join("type").exists() || p.join("capacity").exists())
            .or_else(|| {
                let mut entries: Vec<_> = fs::read_dir(&dir).ok()?.flatten().collect();
                entries.sort_by_key(|e| e.file_name());
                entries.into_iter().find_map(|e| {
                    let ty = fs::read_to_string(e.path().join("type")).ok()?;
                    if ty.trim() == "Battery" {
                        Some(e.path())
                    } else {
                        None
                    }
                })
            })?;
        let read = |name: &str| {
            fs::read_to_string(bat.join(name))
                .ok()
                .map(|s| s.trim().to_string())
        };
        let capacity_pct = read("capacity").and_then(|s| s.parse().ok()).unwrap_or(0);
        let status = read("status").unwrap_or_else(|| "Unknown".into());
        let watts = battery_watts(
            read("current_now").and_then(|s| s.parse().ok()),
            read("voltage_now").and_then(|s| s.parse().ok()),
            read("power_now").and_then(|s| s.parse().ok()),
        );
        let charge_limit_pct = read("charge_control_end_threshold").and_then(|s| s.parse().ok());
        Some(BatteryInfo {
            capacity_pct,
            status,
            watts,
            charge_limit_pct,
        })
    }

    pub fn gpu_runtime_state(&self, pci: &str) -> GpuRuntimeState {
        if pci.is_empty() {
            return GpuRuntimeState::Absent;
        }
        let base = format!("sys/bus/pci/devices/{pci}");
        if !self.exists(&base) {
            return GpuRuntimeState::Absent;
        }
        let runtime = self
            .read_trim(format!("{base}/power/runtime_status"))
            .unwrap_or_else(|| "unknown".into());
        let power_state = self
            .read_trim(format!("{base}/power_state"))
            .unwrap_or_else(|| "?".into());
        match runtime.as_str() {
            "suspended" => GpuRuntimeState::Suspended { power_state },
            "active" => GpuRuntimeState::Active { power_state },
            _ => GpuRuntimeState::Unknown,
        }
    }

    pub fn read_hwmon_sensors(&self) -> SensorReadings {
        let mut readings = SensorReadings::default();
        let dir = self.path("sys/class/hwmon");
        let Ok(entries) = fs::read_dir(dir) else {
            return readings;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let name = fs::read_to_string(path.join("name"))
                .ok()
                .map(|s| s.trim().to_string());
            match name.as_deref() {
                Some("k10temp") => {
                    readings.cpu_temp_c = read_milli_c(&path.join("temp1_input"));
                }
                Some("coretemp") if readings.cpu_temp_c.is_none() => {
                    readings.cpu_temp_c = read_milli_c(&path.join("temp1_input"));
                }
                Some("amdgpu") => {
                    readings.igpu_temp_c = read_milli_c(&path.join("temp1_input"));
                    readings.apu_power_w = read_microwatts_w(&path.join("power1_input"))
                        .or_else(|| read_microwatts_w(&path.join("power1_average")));
                }
                Some("i915" | "xe") if readings.igpu_temp_c.is_none() => {
                    readings.igpu_temp_c = read_milli_c(&path.join("temp1_input"));
                }
                Some("asus") => {
                    readings.cpu_fan_rpm = read_u32(&path.join("fan1_input"));
                    readings.gpu_fan_rpm = read_u32(&path.join("fan2_input"));
                }
                Some("asus-ec-sensors") => {
                    if readings.cpu_fan_rpm.is_none() {
                        readings.cpu_fan_rpm = read_u32(&path.join("fan1_input"));
                    }
                    if readings.gpu_fan_rpm.is_none() {
                        readings.gpu_fan_rpm = read_u32(&path.join("fan2_input"));
                    }
                }
                _ => {}
            }
        }
        readings
    }

    pub fn read_cpu_boost(&self) -> Option<bool> {
        if let Some(s) = self.read_trim("sys/devices/system/cpu/cpufreq/boost") {
            return Some(s == "1");
        }
        if let Some(s) = self.read_trim("sys/devices/system/cpu/intel_pstate/no_turbo") {
            return Some(s == "0");
        }
        None
    }

    pub fn write_cpu_boost(&self, on: bool) -> Result<()> {
        if self.exists("sys/devices/system/cpu/cpufreq/boost") {
            return self.write_str(
                "sys/devices/system/cpu/cpufreq/boost",
                if on { "1\n" } else { "0\n" },
            );
        }
        if self.exists("sys/devices/system/cpu/intel_pstate/no_turbo") {
            return self.write_str(
                "sys/devices/system/cpu/intel_pstate/no_turbo",
                if on { "0\n" } else { "1\n" },
            );
        }
        bail!(
            "CPU boost control not found in sysfs (neither cpufreq/boost nor intel_pstate/no_turbo)"
        )
    }

    pub fn read_cpu_epp(&self) -> Option<String> {
        self.read_trim("sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference")
    }

    pub fn nvidia_modules_loaded(&self) -> Vec<(String, u32)> {
        let Some(text) = fs::read_to_string(self.path("proc/modules")).ok() else {
            return Vec::new();
        };
        parse_nvidia_modules(&text)
    }

    pub fn pci_driver(&self, pci: &str) -> Option<String> {
        if pci.is_empty() {
            return None;
        }
        let link = self.path(format!("sys/bus/pci/devices/{pci}/driver"));
        fs::read_link(link)
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
    }

    pub fn unbind_pci(&self, pci: &str) -> Result<()> {
        if pci.is_empty() {
            return Ok(());
        }
        let rel = format!("sys/bus/pci/devices/{pci}/driver/unbind");
        if self.exists(&rel) {
            self.write_str(&rel, &format!("{pci}\n"))?;
        }
        Ok(())
    }

    pub fn remove_pci(&self, pci: &str) -> Result<()> {
        if pci.is_empty() {
            return Ok(());
        }
        let rel = format!("sys/bus/pci/devices/{pci}/remove");
        if self.exists(&rel) {
            self.write_str(&rel, "1\n")?;
        }
        Ok(())
    }

    pub fn rescan_pci(&self, bridge: Option<&str>) -> Result<()> {
        if let Some(bridge) = bridge
            && !bridge.is_empty()
        {
            let bridge_rel = format!("sys/bus/pci/devices/{bridge}/rescan");
            if self.exists(&bridge_rel) {
                return self.write_str(&bridge_rel, "1\n");
            }
        }
        self.write_str("sys/bus/pci/rescan", "1\n")
    }

    pub fn set_power_control_auto(&self, pci: &str) -> Result<()> {
        if pci.is_empty() {
            return Ok(());
        }
        let rel = format!("sys/bus/pci/devices/{pci}/power/control");
        if self.exists(&rel) {
            self.write_str(&rel, "auto\n")?;
        }
        Ok(())
    }

    pub fn kbd_brightness(&self) -> Option<(u32, u32)> {
        let cur = self
            .read_trim("sys/class/leds/asus::kbd_backlight/brightness")
            .and_then(|s| s.parse().ok())?;
        let max = self
            .read_trim("sys/class/leds/asus::kbd_backlight/max_brightness")
            .and_then(|s| s.parse().ok())
            .unwrap_or(3);
        Some((cur, max))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DgpuTopology {
    pub pci_addr: String,
    pub audio_addr: String,
    pub bridge_addr: Option<String>,
    pub present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmouryAttr {
    pub current: i32,
    pub min: Option<i32>,
    pub max: Option<i32>,
    pub possible: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerSource {
    AcBarrel(String),
    AcUsbPd(String),
    Battery,
}

impl PowerSource {
    pub fn label(&self) -> String {
        match self {
            Self::AcBarrel(_) => "AC (ASUS Power Adapter)".into(),
            Self::AcUsbPd(name) => format!("AC (USB-C PD: {name})"),
            Self::Battery => "Battery".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatteryInfo {
    pub capacity_pct: u32,
    pub status: String,
    pub watts: f64,
    pub charge_limit_pct: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuRuntimeState {
    Absent,
    Suspended { power_state: String },
    Active { power_state: String },
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SensorReadings {
    pub cpu_temp_c: Option<f32>,
    pub igpu_temp_c: Option<f32>,
    pub apu_power_w: Option<f32>,
    pub cpu_fan_rpm: Option<u32>,
    pub gpu_fan_rpm: Option<u32>,
}

pub fn parse_nvidia_modules(text: &str) -> Vec<(String, u32)> {
    let mut found = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else { continue };
        if NVIDIA_MODULE_NAMES.contains(&name) {
            let _size = parts.next();
            let refs = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            found.push((name.to_string(), refs));
        }
    }
    found
}

pub fn battery_watts(
    current_now: Option<i64>,
    voltage_now: Option<i64>,
    power_now: Option<i64>,
) -> f64 {
    if let (Some(curr), Some(volt)) = (current_now, voltage_now)
        && curr != 0
        && volt != 0
    {
        return (curr as f64 * volt as f64) / 1e12;
    }
    if let Some(power) = power_now {
        return power as f64 / 1e6;
    }
    0.0
}

fn sibling_function(pci: &str, func: u8) -> String {
    match pci.rsplit_once('.') {
        Some((slot, _)) => format!("{slot}.{func}"),
        None => format!("{pci}.{func}"),
    }
}

fn parent_bridge(device_path: &Path) -> Option<String> {
    let canon = fs::canonicalize(device_path).ok()?;
    let parent = canon.parent()?;
    let name = parent.file_name()?.to_string_lossy();
    if name.starts_with("0000:") {
        Some(name.into_owned())
    } else {
        None
    }
}

fn read_milli_c(path: &Path) -> Option<f32> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .map(|v| v / 1000.0)
}

fn read_microwatts_w(path: &Path) -> Option<f32> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .map(|v| v / 1_000_000.0)
}

fn clean_dmi_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "ASUS ROG Laptop".into();
    }
    // ASUS DMI product_name often ends in a duplicated model token like `GA403WR_GA403WR`.
    if let Some((prefix, last)) = trimmed.rsplit_once(' ')
        && let Some((a, b)) = last.split_once('_')
        && !a.is_empty()
        && a == b
    {
        return format!("{prefix} {a}");
    }
    trimmed.to_string()
}

fn read_u32(path: &Path) -> Option<u32> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse().ok())
}
