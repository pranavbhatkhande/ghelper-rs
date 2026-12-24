use crate::sysfs::SysRoot;
use anyhow::Result;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

const PROTECTED: &[&str] = &[
    "Hyprland",
    "Xwayland",
    "Xorg",
    "uwsm",
    "systemd",
    "quickshell",
    "dbus-daemon",
    "dbus-broker",
    "sddm",
    "gdm",
    "gdm-wayland-ses",
    "greetd",
    "lightdm",
    "ly",
    "login",
    "sway",
    "niri",
    "kwin_wayland",
    "kwin_x11",
    "gnome-shell",
    "mutter",
    "weston",
    "river",
    "wayfire",
    "labwc",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuProcess {
    pub pid: i32,
    pub comm: String,
    pub protected: bool,
}

#[derive(Debug, Clone, Default)]
pub struct KillReport {
    pub killed: Vec<GpuProcess>,
    pub skipped_protected: Vec<GpuProcess>,
}

pub fn is_protected_comm(comm: &str) -> bool {
    PROTECTED.contains(&comm)
}

pub fn find_dgpu_processes(sys: &SysRoot, dgpu_pci: &str) -> Vec<GpuProcess> {
    let targets = target_devices(sys, dgpu_pci);
    if targets.is_empty() {
        return Vec::new();
    }
    let proc_dir = sys.path("proc");
    let Ok(entries) = fs::read_dir(&proc_dir) else {
        return Vec::new();
    };
    let mut found: BTreeMap<i32, GpuProcess> = BTreeMap::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        if process_holds_dgpu(sys, pid, &targets) {
            let comm = read_comm(sys, pid).unwrap_or_else(|| "?".into());
            found.insert(
                pid,
                GpuProcess {
                    pid,
                    protected: is_protected_comm(&comm),
                    comm,
                },
            );
        }
    }
    found.into_values().collect()
}

pub fn kill_non_protected_dgpu_processes(sys: &SysRoot, dgpu_pci: &str) -> Result<KillReport> {
    let initial = find_dgpu_processes(sys, dgpu_pci);
    let mut report = KillReport::default();
    for proc in &initial {
        if proc.protected {
            report.skipped_protected.push(proc.clone());
        } else {
            signal_pid(proc.pid, libc::SIGTERM);
            report.killed.push(proc.clone());
        }
    }
    if report.killed.is_empty() {
        return Ok(report);
    }
    thread::sleep(Duration::from_millis(1500));
    let remaining = find_dgpu_processes(sys, dgpu_pci);
    let mut sent_sigkill = false;
    for proc in remaining {
        if proc.protected {
            if !report.skipped_protected.iter().any(|p| p.pid == proc.pid) {
                report.skipped_protected.push(proc);
            }
        } else {
            signal_pid(proc.pid, libc::SIGKILL);
            sent_sigkill = true;
            if !report.killed.iter().any(|p| p.pid == proc.pid) {
                report.killed.push(proc);
            }
        }
    }
    if sent_sigkill {
        thread::sleep(Duration::from_millis(500));
    }
    Ok(report)
}

fn target_devices(sys: &SysRoot, dgpu_pci: &str) -> HashSet<String> {
    let mut targets = HashSet::new();
    let dev = sys.path("dev");
    if let Ok(entries) = fs::read_dir(&dev) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.starts_with("nvidia") {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                continue;
            }
            insert_path_forms(&mut targets, &path);
        }
    }
    if !dgpu_pci.is_empty() {
        for suffix in ["card", "render"] {
            let by_path = sys.path(format!("dev/dri/by-path/pci-{dgpu_pci}-{suffix}"));
            if by_path.exists() {
                insert_path_forms(&mut targets, &by_path);
                if let Ok(canon) = fs::canonicalize(&by_path) {
                    insert_path_forms(&mut targets, &canon);
                }
            }
        }
    }
    targets
}

fn insert_path_forms(targets: &mut HashSet<String>, path: &Path) {
    targets.insert(path.to_string_lossy().into_owned());
    if let Ok(canon) = fs::canonicalize(path) {
        targets.insert(canon.to_string_lossy().into_owned());
    }
}

fn process_holds_dgpu(sys: &SysRoot, pid: i32, targets: &HashSet<String>) -> bool {
    let is_live = sys.is_live();
    let fd_dir = sys.path(format!("proc/{pid}/fd"));
    if let Ok(entries) = fs::read_dir(fd_dir) {
        for entry in entries.flatten() {
            if let Ok(link) = fs::read_link(entry.path())
                && path_matches(&link, targets, is_live)
            {
                return true;
            }
        }
    }
    let maps = sys.path(format!("proc/{pid}/maps"));
    if let Ok(text) = fs::read_to_string(maps) {
        for line in text.lines() {
            if let Some(path) = maps_path(line)
                && target_str_matches(path, targets, is_live)
            {
                return true;
            }
        }
    }
    false
}

fn path_matches(link: &Path, targets: &HashSet<String>, is_live: bool) -> bool {
    let raw = link.to_string_lossy();
    let cleaned = raw.strip_suffix(" (deleted)").unwrap_or(raw.as_ref());
    if target_str_matches(cleaned, targets, is_live) {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(cleaned) {
        let canon_str = canon.to_string_lossy();
        if target_str_matches(canon_str.as_ref(), targets, is_live) {
            return true;
        }
    }
    false
}

fn target_str_matches(path: &str, targets: &HashSet<String>, is_live: bool) -> bool {
    if targets.contains(path) {
        return true;
    }
    // Only allow suffix match under mock SysRoot tests where paths carry a TempDir prefix.
    !is_live && targets.iter().any(|t| path.ends_with(t))
}

pub fn maps_path(line: &str) -> Option<&str> {
    // /proc/<pid>/maps format: addr perms offset dev inode [pathname [ (deleted)]]
    let mut fields = line.split_whitespace();
    for _ in 0..5 {
        fields.next()?;
    }
    let rest_start = fields.next()?;
    let offset = rest_start.as_ptr() as usize - line.as_ptr() as usize;
    let raw = line[offset..].trim();
    let cleaned = raw.strip_suffix(" (deleted)").unwrap_or(raw).trim();
    if cleaned.starts_with('/') {
        Some(cleaned)
    } else {
        None
    }
}

fn read_comm(sys: &SysRoot, pid: i32) -> Option<String> {
    fs::read_to_string(sys.path(format!("proc/{pid}/comm")))
        .ok()
        .map(|s| s.trim().to_string())
}

fn signal_pid(pid: i32, sig: i32) {
    unsafe {
        libc::kill(pid, sig);
    }
}

pub fn format_proc_list(procs: &[GpuProcess]) -> String {
    procs
        .iter()
        .map(|p| format!("{}({})", p.comm, p.pid))
        .collect::<Vec<_>>()
        .join(", ")
}
