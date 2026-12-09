//! Lightweight system information read from /proc, /sys and /etc.

use crate::protocol::SystemInfo;
use std::fs;

fn os_name() -> String {
    let text = fs::read_to_string("/etc/os-release").unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_string())
        .unwrap_or_else(|| "Linux".to_string())
}

fn meminfo_kb(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(key))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap_or(0)
}

fn battery() -> (Option<u8>, Option<String>) {
    let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
        return (None, None);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_battery = fs::read_to_string(path.join("type"))
            .map(|t| t.trim() == "Battery")
            .unwrap_or(false);
        let is_system = fs::read_to_string(path.join("scope"))
            .map(|s| s.trim() != "Device")
            .unwrap_or(true);
        if is_battery && is_system {
            let percent = fs::read_to_string(path.join("capacity"))
                .ok()
                .and_then(|c| c.trim().parse::<u8>().ok());
            let status = fs::read_to_string(path.join("status"))
                .ok()
                .map(|s| s.trim().to_string());
            return (percent, status);
        }
    }
    (None, None)
}

pub fn collect(hostname: &str) -> SystemInfo {
    let uptime_secs = fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|t| t.split_whitespace().next()?.parse::<f64>().ok())
        .map(|s| s as u64)
        .unwrap_or(0);

    let mut load_average = [0.0; 3];
    if let Ok(text) = fs::read_to_string("/proc/loadavg") {
        for (slot, value) in load_average.iter_mut().zip(text.split_whitespace()) {
            *slot = value.parse().unwrap_or(0.0);
        }
    }

    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let (battery_percent, battery_status) = battery();

    SystemInfo {
        hostname: hostname.to_string(),
        os: os_name(),
        kernel: fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|s| s.trim().to_string())
            .unwrap_or_default(),
        desktop: std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        session_type: std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| {
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                "wayland".into()
            } else if std::env::var_os("DISPLAY").is_some() {
                "x11".into()
            } else {
                "unknown".into()
            }
        }),
        uptime_secs,
        load_average,
        memory_total_kb: meminfo_kb(&meminfo, "MemTotal:"),
        memory_available_kb: meminfo_kb(&meminfo, "MemAvailable:"),
        battery_percent,
        battery_status,
    }
}
