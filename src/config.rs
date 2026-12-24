use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONFIG_PATH: &str = "/etc/ghelper/config.toml";
pub const MIN_REFRESH_HZ: u32 = 30;
pub const MAX_REFRESH_HZ: u32 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuPolicy {
    Optimized,
    Eco,
    Standard,
    Ultimate,
}

impl GpuPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Optimized => "optimized",
            Self::Eco => "eco",
            Self::Standard => "standard",
            Self::Ultimate => "ultimate",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "optimized" => Ok(Self::Optimized),
            "eco" => Ok(Self::Eco),
            "standard" => Ok(Self::Standard),
            "ultimate" => Ok(Self::Ultimate),
            other => bail!("invalid gpu_mode: {other}"),
        }
    }
}

impl std::fmt::Display for GpuPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PowerStatePrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_hz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overdrive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boost: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fan_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slash_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    pub gpu_mode: GpuPolicy,
    #[serde(default)]
    pub battery: PowerStatePrefs,
    #[serde(default)]
    pub ac: PowerStatePrefs,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            gpu_mode: GpuPolicy::Optimized,
            battery: PowerStatePrefs::default(),
            ac: PowerStatePrefs::default(),
        }
    }
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read config {}", path.display()))?;
        let cfg: Self = toml::from_str(&text)
            .with_context(|| format!("failed to parse config {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save_atomic(&self, path: impl AsRef<Path>) -> Result<()> {
        self.validate()?;
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let tmp = PathBuf::from(format!("{}.tmp.{}", path.display(), std::process::id()));
        let serialized = toml::to_string_pretty(self).context("failed to serialize config")?;
        {
            let mut file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o644)
                .open(&tmp)
                .with_context(|| format!("failed to write {}", tmp.display()))?;
            file.write_all(serialized.as_bytes())?;
            file.sync_all()?;
        }
        fs::rename(&tmp, path)
            .with_context(|| format!("failed to rename {} -> {}", tmp.display(), path.display()))?;
        if let Ok(dir) = File::open(path.parent().unwrap_or_else(|| Path::new("."))) {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        validate_refresh(self.battery.refresh_hz)?;
        validate_refresh(self.ac.refresh_hz)?;
        validate_profile(self.battery.profile.as_deref())?;
        validate_profile(self.ac.profile.as_deref())?;
        validate_fan(self.battery.fan_preset.as_deref())?;
        validate_fan(self.ac.fan_preset.as_deref())?;
        validate_slash_mode(self.battery.slash_mode.as_deref())?;
        validate_slash_mode(self.ac.slash_mode.as_deref())?;
        Ok(())
    }

    pub fn set_key(&mut self, key: &str, value: &str) -> Result<()> {
        match key {
            "gpu_mode" => self.gpu_mode = GpuPolicy::parse(value)?,
            "auto.refresh" => apply_auto_refresh(self, parse_on_off(value)?)?,
            "auto.overdrive" => apply_auto_overdrive(self, parse_on_off(value)?),
            "auto.boost" => apply_auto_boost(self, parse_on_off(value)?),
            other => {
                let (side, field) = other
                    .split_once('.')
                    .ok_or_else(|| anyhow::anyhow!("unknown config key: {other}"))?;
                let prefs = match side {
                    "battery" => &mut self.battery,
                    "ac" => &mut self.ac,
                    _ => bail!("unknown config key: {other}"),
                };
                set_pref_field(prefs, field, value)?;
            }
        }
        self.validate()
    }
}

pub fn config_path_for_euid(euid: u32) -> PathBuf {
    if euid == 0 {
        PathBuf::from(DEFAULT_CONFIG_PATH)
    } else if let Ok(override_path) = std::env::var("GHELPER_CONFIG") {
        PathBuf::from(override_path)
    } else {
        PathBuf::from(DEFAULT_CONFIG_PATH)
    }
}

pub fn apply_auto_refresh(cfg: &mut Config, on: bool) -> Result<()> {
    if on {
        cfg.battery.refresh_hz = Some(60);
        cfg.ac.refresh_hz = Some(120);
    } else {
        cfg.battery.refresh_hz = None;
        cfg.ac.refresh_hz = None;
    }
    Ok(())
}

pub fn apply_auto_overdrive(cfg: &mut Config, on: bool) {
    if on {
        cfg.battery.overdrive = Some(false);
        cfg.ac.overdrive = Some(true);
    } else {
        cfg.battery.overdrive = None;
        cfg.ac.overdrive = None;
    }
}

pub fn apply_auto_boost(cfg: &mut Config, on: bool) {
    if on {
        cfg.battery.boost = Some(false);
        cfg.ac.boost = Some(true);
    } else {
        cfg.battery.boost = None;
        cfg.ac.boost = None;
    }
}

fn set_pref_field(prefs: &mut PowerStatePrefs, field: &str, value: &str) -> Result<()> {
    let clear = matches!(value, "" | "none" | "None" | "null");
    match field {
        "refresh_hz" => {
            prefs.refresh_hz = if clear {
                None
            } else {
                Some(value.parse().with_context(|| {
                    format!("refresh_hz must be between {MIN_REFRESH_HZ} and {MAX_REFRESH_HZ}")
                })?)
            };
        }
        "overdrive" => {
            prefs.overdrive = if clear {
                None
            } else {
                Some(parse_bool(value)?)
            };
        }
        "boost" => {
            prefs.boost = if clear {
                None
            } else {
                Some(parse_bool(value)?)
            };
        }
        "profile" => {
            prefs.profile = if clear { None } else { Some(value.to_string()) };
        }
        "fan_preset" => {
            prefs.fan_preset = if clear { None } else { Some(value.to_string()) };
        }
        "slash_mode" => {
            prefs.slash_mode = if clear { None } else { Some(value.to_string()) };
        }
        other => bail!("unknown config field: {other}"),
    }
    Ok(())
}

fn validate_refresh(hz: Option<u32>) -> Result<()> {
    if let Some(hz) = hz
        && !(MIN_REFRESH_HZ..=MAX_REFRESH_HZ).contains(&hz)
    {
        bail!("refresh_hz must be between {MIN_REFRESH_HZ} and {MAX_REFRESH_HZ}, got {hz}");
    }
    Ok(())
}

fn validate_profile(profile: Option<&str>) -> Result<()> {
    if let Some(p) = profile {
        match p {
            "quiet" | "balanced" | "performance" | "silent" | "turbo" => {}
            other => bail!("invalid profile: {other}"),
        }
    }
    Ok(())
}

fn validate_fan(preset: Option<&str>) -> Result<()> {
    if let Some(p) = preset {
        match p {
            "silent" | "balanced" | "performance" | "auto" => {}
            other => bail!("invalid fan_preset: {other}"),
        }
    }
    Ok(())
}

fn validate_slash_mode(mode: Option<&str>) -> Result<()> {
    if let Some(m) = mode
        && (m.is_empty()
            || m.len() > 32
            || m.starts_with('-')
            || !m
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    {
        bail!("invalid slash_mode: {m}");
    }
    Ok(())
}

fn parse_on_off(value: &str) -> Result<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        other => bail!("expected on/off, got {other}"),
    }
}

fn parse_bool(value: &str) -> Result<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" => Ok(true),
        "false" | "0" | "off" | "no" => Ok(false),
        other => bail!("expected boolean, got {other}"),
    }
}
