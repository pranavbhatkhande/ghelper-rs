use anyhow::{Context, Result, bail};
use std::fs;
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdpMonitor {
    pub name: String,
    pub mode_line: String,
    pub resolution: String,
    pub scale: String,
}

impl EdpMonitor {
    pub fn short_mode(&self) -> String {
        let first = self
            .mode_line
            .split_whitespace()
            .next()
            .unwrap_or(&self.mode_line);
        if let Some((res, hz)) = first.split_once('@')
            && let Ok(rate) = hz.parse::<f64>()
        {
            return format!("{res}@{rate:.0}Hz");
        }
        first.to_string()
    }
}

pub fn query_edp_monitor() -> Result<EdpMonitor> {
    let output = Command::new("/usr/bin/hyprctl")
        .arg("monitors")
        .output()
        .context("failed to run hyprctl monitors")?;
    if !output.status.success() {
        bail!("hyprctl monitors failed");
    }
    parse_edp_monitor(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| anyhow::anyhow!("Could not find internal eDP monitor via hyprctl."))
}

pub fn parse_edp_monitor(text: &str) -> Option<EdpMonitor> {
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Monitor ") {
            let name = rest.split_whitespace().next()?.to_string();
            if name.starts_with("eDP-") {
                let mode_line = lines.next().unwrap_or("").trim().to_string();
                let resolution = mode_line
                    .split_whitespace()
                    .next()
                    .and_then(|m| m.split_once('@'))
                    .map(|(res, _)| res.to_string())
                    .filter(|r| r.contains('x'))
                    .unwrap_or_else(|| "2880x1800".into());
                let mut scale = "2".to_string();
                for detail in lines.by_ref() {
                    let d = detail.trim();
                    if d.starts_with("Monitor ") {
                        break;
                    }
                    if let Some(s) = d.strip_prefix("scale:") {
                        let s = s.trim();
                        if !s.is_empty() {
                            scale = s.to_string();
                        }
                    }
                }
                return Some(EdpMonitor {
                    name,
                    mode_line,
                    resolution,
                    scale,
                });
            }
        }
    }
    None
}

pub fn set_refresh_hz(hz: u32) -> Result<()> {
    if unsafe { libc::geteuid() } == 0 {
        if hz != 60 && hz != 120 {
            bail!("refresh rate must be 60 or 120");
        }
        apply_refresh_for_sessions(hz);
        return Ok(());
    }
    let mon = set_refresh_hz_quiet(hz)?;
    println!(
        "Internal display ({}) set to {} @ {hz}Hz (scale {}).",
        mon.name, mon.resolution, mon.scale
    );
    Ok(())
}

pub fn set_refresh_hz_quiet(hz: u32) -> Result<EdpMonitor> {
    if hz != 60 && hz != 120 {
        bail!("refresh rate must be 60 or 120");
    }
    let mon = query_edp_monitor()?;
    let lua = format!(
        r#"hl.monitor({{ output = "{}", mode = "{}@{hz}", position = "auto", scale = {} }})"#,
        mon.name, mon.resolution, mon.scale
    );
    let eval_ok = Command::new("/usr/bin/hyprctl")
        .args(["eval", &lua])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !eval_ok {
        let spec = format!("{},{}@{hz},auto,{}", mon.name, mon.resolution, mon.scale);
        let status = Command::new("/usr/bin/hyprctl")
            .args(["keyword", "monitor", &spec])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .context("failed to set Hyprland monitor refresh rate")?;
        if !status.success() {
            bail!("hyprctl monitor refresh update failed");
        }
    }
    Ok(mon)
}

pub fn apply_refresh_for_sessions(hz: u32) {
    let Ok(entries) = fs::read_dir("/run/user") else {
        return;
    };
    for entry in entries.flatten() {
        let uid: u32 = match entry.file_name().to_string_lossy().parse() {
            Ok(uid) if uid >= 1000 => uid,
            _ => continue,
        };
        let runtime = entry.path();
        let hypr = runtime.join("hypr");
        if !hypr.is_dir() {
            continue;
        }
        let Some(user) = username_for_uid(uid) else {
            continue;
        };
        let Ok(sigs) = fs::read_dir(&hypr) else {
            continue;
        };
        for sig_dir in sigs.flatten() {
            let sock = sig_dir.path().join(".socket.sock");
            if !sock.exists() {
                continue;
            }
            let sig = sig_dir.file_name().to_string_lossy().into_owned();
            let monitors = run_as_user_hyprctl(&user, &runtime, &sig, &["monitors"]);
            let Some(mon) = monitors.as_deref().and_then(parse_edp_monitor) else {
                continue;
            };
            let lua = format!(
                r#"hl.monitor({{ output = "{}", mode = "{}@{hz}", position = "auto", scale = {} }})"#,
                mon.name, mon.resolution, mon.scale
            );
            if run_as_user_hyprctl(&user, &runtime, &sig, &["eval", &lua]).is_none() {
                let spec = format!("{},{}@{hz},auto,{}", mon.name, mon.resolution, mon.scale);
                let _ = run_as_user_hyprctl(&user, &runtime, &sig, &["keyword", "monitor", &spec]);
            }
        }
    }
}

fn run_as_user_hyprctl(
    user: &str,
    runtime: &std::path::Path,
    sig: &str,
    args: &[&str],
) -> Option<String> {
    let output = Command::new("/usr/bin/runuser")
        .args(["-u", user, "--", "/usr/bin/env"])
        .arg(format!("XDG_RUNTIME_DIR={}", runtime.display()))
        .arg(format!("HYPRLAND_INSTANCE_SIGNATURE={sig}"))
        .arg("/usr/bin/hyprctl")
        .args(args)
        .output()
        .ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        None
    }
}

fn username_for_uid(uid: u32) -> Option<String> {
    let output = Command::new("/usr/bin/id")
        .args(["-nu", &uid.to_string()])
        .output()
        .ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        None
    }
}
