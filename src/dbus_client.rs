use anyhow::{Context, Result, bail};
use zbus::blocking::Connection;

// D-Bus signature for asusd xyz.ljones.FanCurves is a(s(yyyyyyyy)(yyyyyyyy)b):
// (fan_name, pwm_points[8], temp_points[8], enabled).
// MUST be an 8-tuple of u8 (serializes as D-Bus struct `(yyyyyyyy)`), NOT `[u8; 8]` (`ay`).
pub type FanBytes = (u8, u8, u8, u8, u8, u8, u8, u8);
pub type FanCurve = (String, FanBytes, FanBytes, bool);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformProfile {
    Balanced = 0,
    Performance = 1,
    Quiet = 2,
}

impl PlatformProfile {
    pub fn from_u32(v: u32) -> Result<Self> {
        match v {
            0 => Ok(Self::Balanced),
            1 => Ok(Self::Performance),
            2 => Ok(Self::Quiet),
            other => bail!("unknown PlatformProfile value {other}"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
            Self::Quiet => "Quiet",
        }
    }

    pub fn power_profile(self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::Performance => "performance",
            Self::Quiet => "power-saver",
        }
    }

    pub fn parse_cli(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "silent" | "quiet" | "power-saver" => Ok(Self::Quiet),
            "balanced" => Ok(Self::Balanced),
            "turbo" | "performance" => Ok(Self::Performance),
            other => bail!("unknown profile: {other}"),
        }
    }
}

#[zbus::proxy(
    interface = "xyz.ljones.Platform",
    default_service = "xyz.ljones.Asusd",
    default_path = "/xyz/ljones"
)]
trait AsusdPlatform {
    #[zbus(property)]
    fn platform_profile(&self) -> zbus::Result<u32>;

    #[zbus(property)]
    fn set_platform_profile(&self, value: u32) -> zbus::Result<()>;

    #[zbus(property)]
    fn charge_control_end_threshold(&self) -> zbus::Result<u8>;

    #[zbus(property)]
    fn set_charge_control_end_threshold(&self, value: u8) -> zbus::Result<()>;

    fn next_platform_profile(&self) -> zbus::Result<()>;

    fn one_shot_full_charge(&self) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "xyz.ljones.AsusArmoury",
    default_service = "xyz.ljones.Asusd"
)]
trait AsusArmoury {
    #[zbus(property)]
    fn current_value(&self) -> zbus::Result<i32>;

    #[zbus(property)]
    fn set_current_value(&self, value: i32) -> zbus::Result<()>;

    #[zbus(property)]
    fn min_value(&self) -> zbus::Result<i32>;

    #[zbus(property)]
    fn max_value(&self) -> zbus::Result<i32>;

    #[zbus(property)]
    fn possible_values(&self) -> zbus::Result<Vec<i32>>;

    fn restore_default(&self) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "xyz.ljones.FanCurves",
    default_service = "xyz.ljones.Asusd",
    default_path = "/xyz/ljones"
)]
trait FanCurves {
    fn set_curves_to_defaults(&self, profile: u32) -> zbus::Result<()>;

    fn fan_curve_data(&self, profile: u32) -> zbus::Result<Vec<FanCurve>>;

    fn set_fan_curve(&self, profile: u32, curve: FanCurve) -> zbus::Result<()>;

    fn set_fan_curves_enabled(&self, profile: u32, enabled: bool) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower.PowerProfiles",
    default_service = "org.freedesktop.UPower.PowerProfiles",
    default_path = "/org/freedesktop/UPower/PowerProfiles"
)]
trait PowerProfiles {
    #[zbus(property)]
    fn active_profile(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn set_active_profile(&self, value: &str) -> zbus::Result<()>;
}

pub struct DbusClient {
    conn: Connection,
}

impl DbusClient {
    pub fn system() -> Result<Self> {
        let conn = Connection::system().context("failed to connect to system D-Bus")?;
        Ok(Self { conn })
    }

    fn platform(&self) -> Result<AsusdPlatformProxyBlocking<'_>> {
        AsusdPlatformProxyBlocking::new(&self.conn).context("asusd Platform proxy unavailable")
    }

    fn armoury(&self, attr: &str) -> Result<AsusArmouryProxyBlocking<'_>> {
        let path = format!("/xyz/ljones/asus_armoury/{attr}");
        AsusArmouryProxyBlocking::builder(&self.conn)
            .path(path)?
            .build()
            .with_context(|| format!("asusd AsusArmoury proxy unavailable for {attr}"))
    }

    fn fans(&self) -> Result<FanCurvesProxyBlocking<'_>> {
        FanCurvesProxyBlocking::new(&self.conn).context("asusd FanCurves proxy unavailable")
    }

    fn power_profiles(&self) -> Result<PowerProfilesProxyBlocking<'_>> {
        PowerProfilesProxyBlocking::new(&self.conn)
            .context("power-profiles-daemon proxy unavailable")
    }

    pub fn get_profile(&self) -> Result<PlatformProfile> {
        let v = self.platform()?.platform_profile()?;
        PlatformProfile::from_u32(v)
    }

    pub fn set_profile(&self, p: PlatformProfile) -> Result<()> {
        self.platform()?.set_platform_profile(p as u32)?;
        let _ = self.set_active_profile(p.power_profile());
        Ok(())
    }

    pub fn next_profile(&self) -> Result<PlatformProfile> {
        self.platform()?.next_platform_profile()?;
        let p = self.get_profile()?;
        let _ = self.set_active_profile(p.power_profile());
        Ok(p)
    }

    pub fn charge_limit(&self) -> Result<u8> {
        Ok(self.platform()?.charge_control_end_threshold()?)
    }

    pub fn set_charge_limit(&self, pct: u8) -> Result<()> {
        if !(20..=100).contains(&pct) {
            bail!("charge limit must be 20..=100");
        }
        self.platform()?.set_charge_control_end_threshold(pct)?;
        Ok(())
    }

    pub fn oneshot_full_charge(&self) -> Result<()> {
        self.platform()?.one_shot_full_charge()?;
        Ok(())
    }

    pub fn armoury_current(&self, attr: &str) -> Result<i32> {
        Ok(self.armoury(attr)?.current_value()?)
    }

    pub fn set_armoury(&self, attr: &str, val: i32) -> Result<()> {
        self.armoury(attr)?.set_current_value(val)?;
        Ok(())
    }

    pub fn active_profile(&self) -> Result<String> {
        Ok(self.power_profiles()?.active_profile()?)
    }

    pub fn set_active_profile(&self, profile: &str) -> Result<()> {
        self.power_profiles()?.set_active_profile(profile)?;
        Ok(())
    }

    pub fn set_fan_preset(&self, preset: &str) -> Result<()> {
        let profile = self.get_profile()? as u32;
        match preset {
            "auto" => {
                self.fans()?.set_curves_to_defaults(profile)?;
                self.fans()?.set_fan_curves_enabled(profile, false)?;
            }
            "silent" | "balanced" | "performance" => {
                let points = fan_preset_points(preset)?;
                // Verified live against asusd 6.5.0: SetFanCurve takes (fan, pwms, temps, enabled).
                let (pwms, temps) = fan_curve_tuple(&points);
                self.fans()?
                    .set_fan_curve(profile, ("CPU".into(), pwms, temps, true))?;
                self.fans()?.set_fan_curves_enabled(profile, true)?;
            }
            other => bail!("unknown fan preset: {other}"),
        }
        Ok(())
    }

    pub fn fan_curves_summary(&self) -> Result<String> {
        let profile = self.get_profile()? as u32;
        let data = self.fans()?.fan_curve_data(profile)?;
        let mut lines = Vec::new();
        for (name, pwms, temps, enabled) in data {
            let p = tuple_to_array(pwms);
            let t = tuple_to_array(temps);
            let pts = t
                .iter()
                .zip(p.iter())
                .map(|(temp, pwm)| {
                    let pct = ((*pwm as u32) * 100) / 255;
                    format!("{temp}c:{pct}%")
                })
                .collect::<Vec<_>>()
                .join(",");
            lines.push(format!("{name}: enabled: {enabled}, {pts}"));
        }
        Ok(lines.join("\n"))
    }

    pub fn restore_fan_defaults(&self) -> Result<()> {
        let profile = self.get_profile()? as u32;
        self.fans()?.set_curves_to_defaults(profile)?;
        Ok(())
    }
}

pub fn fan_preset_points(preset: &str) -> Result<Vec<(u8, u8)>> {
    Ok(match preset {
        "silent" => vec![(45, 12), (55, 18), (65, 30), (75, 50), (85, 71)],
        "balanced" => vec![(45, 12), (55, 28), (65, 48), (75, 72), (85, 94)],
        "performance" => vec![(45, 12), (52, 35), (60, 65), (70, 100), (80, 153)],
        other => bail!("unknown fan preset: {other}"),
    })
}

/// Pads `(temp_c, pwm_0_255)` pairs into the `(pwms, temps)` 8-tuples expected by `asusd`.
pub fn fan_curve_tuple(points: &[(u8, u8)]) -> (FanBytes, FanBytes) {
    let mut temps = [0u8; 8];
    let mut pwms = [0u8; 8];
    for (i, (t, p)) in points.iter().copied().enumerate().take(8) {
        temps[i] = t;
        pwms[i] = p;
    }
    if let Some(&(last_t, last_p)) = points.last() {
        for i in points.len()..8 {
            temps[i] = if i == 7 {
                255
            } else {
                last_t.saturating_add(((i - points.len() + 1) as u8) * 5)
            };
            pwms[i] = last_p;
        }
    }
    (array_to_tuple(pwms), array_to_tuple(temps))
}

fn array_to_tuple(a: [u8; 8]) -> FanBytes {
    (a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7])
}

fn tuple_to_array(t: FanBytes) -> [u8; 8] {
    [t.0, t.1, t.2, t.3, t.4, t.5, t.6, t.7]
}
