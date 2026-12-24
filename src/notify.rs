use std::fs;
use std::process::Command;

pub fn send_desktop(title: &str, body: &str, urgency: &str) {
    let Ok(entries) = fs::read_dir("/run/user") else {
        return;
    };
    for entry in entries.flatten() {
        let uid: u32 = match entry.file_name().to_string_lossy().parse() {
            Ok(uid) if uid >= 1000 => uid,
            _ => continue,
        };
        let runtime = entry.path();
        let bus = runtime.join("bus");
        if !bus.exists() {
            continue;
        }
        let Some(user) = username_for_uid(uid) else {
            continue;
        };
        let _ = Command::new("/usr/bin/runuser")
            .args(["-u", &user, "--", "/usr/bin/env"])
            .arg(format!(
                "DBUS_SESSION_BUS_ADDRESS=unix:path={}",
                bus.display()
            ))
            .args([
                "/usr/bin/notify-send",
                "-a",
                "G-Helper",
                "-u",
                urgency,
                "-t",
                "3500",
                title,
                body,
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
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
