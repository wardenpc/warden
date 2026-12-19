//! "Copy system report" (0.9.0): a plain-text summary of this PC for bug
//! reports and help requests. Pure: built from readings the app already holds.
//!
//! Privacy: it never includes the user or computer name, IP or MAC
//! addresses, Wi-Fi network names, serial numbers or file paths. Only what a
//! helper needs: versions, hardware models, the settings Warden changed and the
//! findings that need attention.

use crate::findings::{Finding, Origin, Severity};
use crate::platform::MonitorCaps;
use crate::probe::net::NetLink;
use crate::sysinfo::SystemInfo;

pub struct Input<'a> {
    pub inventory: Option<&'a SystemInfo>,
    pub monitors: &'a [MonitorCaps],
    pub net: &'a [NetLink],
    /// Names of the changes Warden has made and can undo.
    pub applied: &'a [&'a str],
    /// The change records couldn't be read in full (damaged, unreadable or newer).
    pub records_incomplete: bool,
    pub findings: &'a [Finding],
}

/// Drive sizes in the units printed on the box (1 GB = 10^9 bytes).
fn disk_size(bytes: u64) -> String {
    let g = bytes as f64 / 1e9;
    if g >= 1000.0 {
        format!("{:.1} TB", g / 1000.0)
    } else {
        format!("{g:.0} GB")
    }
}

/// Memory and VRAM, in binary units as Windows shows them.
fn gb(bytes: u64) -> String {
    let g = bytes as f64 / 1_073_741_824.0;
    if g >= 1000.0 {
        format!("{:.1} TB", g / 1024.0)
    } else {
        format!("{g:.0} GB")
    }
}

/// A finding's title for the report. Driver-health titles end in the
/// device's own name, which can be personal ("<Name>'s AirPods"), so only
/// the component part is kept.
fn report_title(f: &Finding) -> String {
    match f.origin {
        Origin::DriverHealth => f.title.split(':').next().unwrap_or("Driver problem").trim().to_string(),
        _ => f.title.clone(),
    }
}

pub fn build(i: &Input<'_>) -> String {
    let mut s = format!("Warden {} system report\n", env!("CARGO_PKG_VERSION"));
    fn line(s: &mut String, label: &str, v: Option<String>) {
        if let Some(v) = v.filter(|v| !v.trim().is_empty()) {
            *s += &format!("{label}: {}\n", v.trim());
        }
    }
    match i.inventory {
        Some(inv) => {
            let windows =
                [inv.os_edition.clone(), inv.os_version.clone(), inv.os_build.as_ref().map(|b| format!("build {b}"))]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" ");
            line(&mut s, "Windows", Some(windows));
            line(
                &mut s,
                "PC",
                match (&inv.system_maker, &inv.system_model) {
                    // A self-built PC reports the board here: the Motherboard line covers it.
                    (Some(_), Some(b)) if inv.board_model.as_deref().is_some_and(|m| m.contains(b.trim())) => None,
                    (Some(a), Some(b)) => Some(format!("{a} {b}")),
                    _ => None,
                },
            );
            line(
                &mut s,
                "CPU",
                inv.cpu.clone().map(|c| match (inv.cpu_cores, inv.cpu_threads) {
                    (Some(co), Some(th)) => format!("{c} ({co} cores, {th} threads)"),
                    _ => c,
                }),
            );
            for g in &inv.gpus {
                let mut v = g.name.clone();
                if let Some(d) = &g.driver_version {
                    v += &format!(", driver {d}");
                }
                if let Some(b) = g.vram_bytes {
                    v += &format!(", {} VRAM", gb(b));
                }
                line(&mut s, "GPU", Some(v));
            }
            line(
                &mut s,
                "Memory",
                // Installed modules when known: Windows reports slightly less than installed.
                Some(inv.memory_modules.iter().filter_map(|m| m.capacity).sum::<u64>())
                    .filter(|t| *t > 0)
                    .or(inv.ram_total_bytes)
                    .map(|t| {
                        let mut v = gb(t);
                        if let Some(sp) = inv.ram_speed_mts {
                            v += &format!(" at {sp} MT/s");
                        }
                        if let Some(sum) = &inv.ram_summary {
                            v += &format!(" ({sum})");
                        }
                        v
                    }),
            );
            line(
                &mut s,
                "Motherboard",
                match (&inv.board_maker, &inv.board_model) {
                    (Some(a), Some(b)) => Some(format!("{a} {b}")),
                    _ => inv.board.clone(),
                },
            );
            line(
                &mut s,
                "BIOS",
                inv.bios_version.clone().map(|v| match &inv.bios_date {
                    Some(d) => format!("{v} ({d})"),
                    None => v,
                }),
            );
            for d in &inv.disks {
                let mut v = d.model.clone();
                if let Some(b) = d.size_bytes {
                    v += &format!(", {}", disk_size(b));
                }
                if let Some(m) = &d.media {
                    v += &format!(", {m}");
                }
                line(&mut s, "Drive", Some(v));
            }
        }
        None => s += "Hardware: not read yet (open System > Hardware first).\n",
    }
    for m in i.monitors {
        let mut v = m.label.clone();
        if let Some((w, h)) = m.resolution {
            v += &format!(", {w}x{h}");
        }
        if let Some(hz) = m.offered.iter().cloned().fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x)))) {
            v += &format!(", up to {hz:.0} Hz");
        }
        if let Some(c) = &m.connection {
            v += &format!(", {c}");
        }
        line(&mut s, "Monitor", Some(v));
    }
    if let Some(l) = i.net.iter().find(|l| l.primary && l.connected) {
        let kind = if l.wireless { "Wi-Fi" } else { "Ethernet" };
        let speed = l.speed_bps / 1_000_000;
        line(&mut s, "Internet link", Some(format!("{kind}, {} ({speed} Mbps)", l.description)));
    }
    s += "\nChanges made by Warden:";
    if i.records_incomplete {
        s += " couldn't be read in full";
    }
    if i.applied.is_empty() && !i.records_incomplete {
        s += " none\n";
    } else {
        s += "\n";
        for a in i.applied {
            s += &format!("- {a}\n");
        }
    }
    let problems: Vec<&Finding> = i
        .findings
        .iter()
        .filter(|f| {
            matches!(f.severity, Severity::Critical | Severity::NeedsAttention | Severity::PotentialImprovement)
        })
        .collect();
    s += "\nFindings that need attention:";
    if problems.is_empty() {
        s += " none\n";
    } else {
        s += "\n";
        for f in problems {
            s += &format!("- [{}] {}\n", f.severity.label(), report_title(f));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysinfo::{DiskInfo, GpuInfo};

    fn inv() -> SystemInfo {
        SystemInfo {
            cpu: Some("AMD Ryzen 7 9800X3D 8-Core Processor".into()),
            cpu_cores: Some(8),
            cpu_threads: Some(16),
            gpus: vec![GpuInfo {
                name: "NVIDIA GeForce RTX 5080".into(),
                driver_version: Some("32.0.15.9144".into()),
                vram_bytes: Some(16 * 1_073_741_824),
                ..Default::default()
            }],
            ram_total_bytes: Some(31 * 1_073_741_824 + 900_000_000),
            memory_modules: vec![
                crate::sysinfo::MemoryModule { capacity: Some(16 * 1_073_741_824), ..Default::default() },
                crate::sysinfo::MemoryModule { capacity: Some(16 * 1_073_741_824), ..Default::default() },
            ],
            system_maker: Some("Micro-Star International Co., Ltd.".into()),
            system_model: Some("MS-7D77".into()),
            ram_speed_mts: Some(6000),
            ram_summary: Some("2 x 16 GB, dual channel".into()),
            board_maker: Some("Micro-Star International Co., Ltd.".into()),
            board_model: Some("PRO B650M-A WIFI (MS-7D77)".into()),
            bios_version: Some("1.R0".into()),
            disks: vec![DiskInfo {
                model: "Samsung SSD 990 PRO 2TB".into(),
                size_bytes: Some(2_000_398_934_016),
                media: Some("SSD".into()),
                ..Default::default()
            }],
            os_edition: Some("Windows 11 Pro".into()),
            os_version: Some("25H2".into()),
            os_build: Some("26200.7462".into()),
            ..Default::default()
        }
    }

    #[test]
    fn report_has_the_useful_parts_and_nothing_private() {
        let i = inv();
        let net = [NetLink {
            description: "Realtek Gaming 2.5GbE Family Controller".into(),
            primary: true,
            connected: true,
            speed_bps: 2_500_000_000,
            ..Default::default()
        }];
        let applied = ["Disable Energy-Efficient Ethernet"];
        let text = build(&Input {
            inventory: Some(&i),
            monitors: &[],
            net: &net,
            applied: &applied,
            records_incomplete: false,
            findings: &[],
        });
        for want in [
            "Windows: Windows 11 Pro 25H2 build 26200.7462",
            "CPU: AMD Ryzen 7 9800X3D 8-Core Processor (8 cores, 16 threads)",
            "GPU: NVIDIA GeForce RTX 5080, driver 32.0.15.9144, 16 GB VRAM",
            "Memory: 32 GB at 6000 MT/s (2 x 16 GB, dual channel)",
            "BIOS: 1.R0",
            "Drive: Samsung SSD 990 PRO 2TB, 2.0 TB, SSD",
            "Internet link: Ethernet, Realtek Gaming 2.5GbE Family Controller (2500 Mbps)",
            "- Disable Energy-Efficient Ethernet",
            "Findings that need attention: none",
        ] {
            assert!(text.contains(want), "missing {want:?} in:\n{text}");
        }
        // Nothing identifying: the inputs carry none, and the report adds none.
        assert!(!text.contains("PC: "), "a self-built PC repeats the board: {text}");
        for no in ["\\Users\\", "192.168.", "MAC", "SSID", "Serial", "COMPUTERNAME"] {
            assert!(!text.contains(no), "{no:?} in:\n{text}");
        }
    }

    #[test]
    fn unread_hardware_and_empty_lists_are_said_plainly() {
        let text = build(&Input {
            inventory: None,
            monitors: &[],
            net: &[],
            applied: &[],
            records_incomplete: false,
            findings: &[],
        });
        assert!(text.contains("Hardware: not read yet"));
        assert!(text.contains("Changes made by Warden: none"));
    }
}

#[cfg(test)]
mod privacy_tests {
    use super::*;
    use crate::findings::Area;

    #[test]
    fn device_names_stay_out_and_unread_records_are_said() {
        let mut f = crate::findings::hardware::base_finding(
            "x",
            Area::Network,
            "Bluetooth: Sam's AirPods",
            Severity::NeedsAttention,
        );
        f.origin = Origin::DriverHealth;
        let found = [f];
        let text = build(&Input {
            inventory: None,
            monitors: &[],
            net: &[],
            applied: &[],
            records_incomplete: true,
            findings: &found,
        });
        assert!(text.contains("- [") && text.contains("] Bluetooth\n"), "{text}");
        assert!(!text.contains("AirPods"), "{text}");
        assert!(text.contains("Changes made by Warden: couldn't be read in full"), "{text}");
        assert!(!text.contains("Changes made by Warden: none"), "{text}");
    }
}
