//! Golden outputs of the BIOS guide for a fixed set of PCs. Everything the
//! page shows from `build` is written out as text and compared with
//! `golden.txt`, so moving the data into the knowledge catalogue can't change
//! what any of these PCs is told. Regenerate only for an intended change:
//! `WARDEN_BLESS_GOLDEN=1 cargo test golden`.

use super::test_build as build;
use super::*;
use crate::hw::{CpuFacts, CpuVendor};
use crate::knowledge::catalogue::Source;
use crate::knowledge::gpu::lookup;
use std::fmt::Write;

fn cpu(vendor: CpuVendor, model: &str, x3d: bool, ccds: Option<u32>) -> CpuFacts {
    CpuFacts { vendor, model: model.into(), cores: Some(8), threads: Some(16), x3d, ccds, hybrid: None }
}

struct Case {
    name: &'static str,
    cpu: CpuFacts,
    maker: Option<&'static str>,
    model: Option<&'static str>,
    memory: Option<(u32, Option<u32>)>,
    gpu: Option<(&'static str, Option<crate::knowledge::gpu::Chip>)>,
    firmware: Option<FirmwareType>,
    secure_boot: Option<bool>,
    laptop: Option<bool>,
    system_maker: Option<&'static str>,
    system_model: Option<&'static str>,
}

const MSI: &str = "Micro-Star International Co., Ltd.";
const ASUS: &str = "ASUSTeK COMPUTER INC.";
const GB: &str = "Gigabyte Technology Co., Ltd.";
const ASROCK: &str = "ASRock";

fn cases() -> Vec<Case> {
    let x3d = || cpu(CpuVendor::Amd, "AMD Ryzen 7 9800X3D 8-Core Processor", true, Some(1));
    let dual = || cpu(CpuVendor::Amd, "AMD Ryzen 9 9950X3D 16-Core Processor", true, Some(2));
    let rdna4 = Some(("AMD Radeon RX 9070 XT", lookup(0x1002, 0x7550)));
    let base = |name, cpu, maker, model| Case {
        name,
        cpu,
        maker: Some(maker),
        model: Some(model),
        memory: Some((6000, Some(6000))),
        gpu: rdna4,
        firmware: Some(FirmwareType::Uefi),
        secure_boot: Some(true),
        laptop: Some(false),
        system_maker: None,
        system_model: None,
    };
    let mut v = vec![
        base("reference pc", x3d(), MSI, "PRO B650M-A WIFI (MS-7D77)"),
        base("msi x870 dual-die", dual(), MSI, "MAG X870 TOMAHAWK WIFI (MS-7E51)"),
        base("asus x870 dual-die", dual(), ASUS, "TUF GAMING X870-PLUS WIFI"),
        base(
            "asus b650 ryzen 7600",
            cpu(CpuVendor::Amd, "AMD Ryzen 5 7600 6-Core Processor", false, Some(1)),
            ASUS,
            "PRIME B650M-A II",
        ),
        base(
            "asus b850 ryzen 9700x",
            cpu(CpuVendor::Amd, "AMD Ryzen 7 9700X 8-Core Processor", false, Some(1)),
            ASUS,
            "ROG STRIX B850-F GAMING WIFI",
        ),
        base("gigabyte x870", dual(), GB, "X870 AORUS ELITE WIFI7"),
        base("gigabyte b650", x3d(), GB, "B650 AORUS ELITE AX"),
        base("asrock b650", x3d(), ASROCK, "B650M Pro RS WiFi"),
        base("asrock x870", x3d(), ASROCK, "X870 Steel Legend WiFi"),
        base(
            "msi am4 5800x3d",
            cpu(CpuVendor::Amd, "AMD Ryzen 7 5800X3D 8-Core Processor", true, Some(1)),
            MSI,
            "MAG B550 TOMAHAWK (MS-7C91)",
        ),
        base("biostar b650", x3d(), "BIOSTAR Group", "B650MT-E PRO"),
        base(
            "asus z790 13900k",
            cpu(CpuVendor::Intel, "13th Gen Intel(R) Core(TM) i9-13900K", false, None),
            ASUS,
            "ROG STRIX Z790-E GAMING WIFI",
        ),
        base(
            "msi z890 285k",
            cpu(CpuVendor::Intel, "Intel(R) Core(TM) Ultra 9 285K", false, None),
            MSI,
            "MPG Z890 CARBON WIFI (MS-7E17)",
        ),
        base(
            "asus b760 12700k",
            cpu(CpuVendor::Intel, "Intel(R) Core(TM) i7-12700K", false, None),
            ASUS,
            "TUF GAMING B760-PLUS WIFI",
        ),
        // 0.8 catalogue: AM4, Intel 600-800 per vendor, ASRock and ASUS presets,
        // NZXT, Gigabyte 800, series-specific keys and exact recovery facts.
        base(
            "gigabyte b850 9700x",
            cpu(CpuVendor::Amd, "AMD Ryzen 7 9700X 8-Core Processor", false, Some(1)),
            GB,
            "B850 AORUS ELITE WIFI7",
        ),
        base("asrock b850 9800x3d", x3d(), ASROCK, "B850M Pro RS WiFi"),
        base("asus rog x870e 9800x3d", x3d(), ASUS, "ROG STRIX X870E-E GAMING WIFI"),
        base("nzxt n7 b650e", x3d(), "NZXT", "N7 B650E"),
        base(
            "asus am4 b550 5800x3d",
            cpu(CpuVendor::Amd, "AMD Ryzen 7 5800X3D 8-Core Processor", true, Some(1)),
            ASUS,
            "ROG STRIX B550-F GAMING WIFI II",
        ),
        base(
            "gigabyte am4 b450 5600x",
            cpu(CpuVendor::Amd, "AMD Ryzen 5 5600X 6-Core Processor", false, Some(1)),
            GB,
            "B450 AORUS ELITE V2",
        ),
        base(
            "asus z790 14900k",
            cpu(CpuVendor::Intel, "Intel(R) Core(TM) i9-14900K", false, None),
            ASUS,
            "ROG STRIX Z790-E GAMING WIFI",
        ),
        base(
            "msi z890 265k",
            cpu(CpuVendor::Intel, "Intel(R) Core(TM) Ultra 7 265K", false, None),
            MSI,
            "MAG Z890 TOMAHAWK WIFI (MS-7E32)",
        ),
        base(
            "msi b760 tomahawk 13600k",
            cpu(CpuVendor::Intel, "13th Gen Intel(R) Core(TM) i5-13600K", false, None),
            MSI,
            "MAG B760 TOMAHAWK WIFI (MS-7D96)",
        ),
        base(
            "gigabyte h610 12400",
            cpu(CpuVendor::Intel, "12th Gen Intel(R) Core(TM) i5-12400", false, None),
            GB,
            "H610M S2H DDR4",
        ),
        base(
            "asrock z790 12700k",
            cpu(CpuVendor::Intel, "Intel(R) Core(TM) i7-12700K", false, None),
            ASROCK,
            "Z790 Pro RS",
        ),
        base(
            "gigabyte b760m ds3h ax",
            cpu(CpuVendor::Intel, "13th Gen Intel(R) Core(TM) i5-13400F", false, None),
            GB,
            "B760M DS3H AX",
        ),
        base(
            "gigabyte z890 ultra 5 225",
            cpu(CpuVendor::Intel, "Intel(R) Core(TM) Ultra 5 225", false, None),
            GB,
            "Z890 UD WIFI7",
        ),
        base(
            "am5 board name with intel cpu",
            cpu(CpuVendor::Intel, "Intel(R) Core(TM) i9-14900K", false, None),
            MSI,
            "PRO B650M-A WIFI (MS-7D77)",
        ),
        base("dell prebuilt", x3d(), "Dell Inc.", "0XYZ12"),
        base("virtual machine", x3d(), "Microsoft Corporation", "Virtual Machine"),
        base("unknown chipset", x3d(), MSI, "Some Board"),
    ];
    let mut c = base("laptop ryzen", x3d(), MSI, "PRO B650M-A WIFI (MS-7D77)");
    c.laptop = Some(true);
    v.push(c);
    let mut c = base(
        "laptop intel 13700h",
        cpu(CpuVendor::Intel, "13th Gen Intel(R) Core(TM) i7-13700H", false, None),
        "LENOVO",
        "LNVNB161216",
    );
    c.laptop = Some(true);
    c.system_maker = Some("LENOVO");
    v.push(c);
    let mut c =
        base("laptop hp 14900hx", cpu(CpuVendor::Intel, "Intel(R) Core(TM) i9-14900HX", false, None), "HP", "8C30");
    c.laptop = Some(true);
    c.system_maker = Some("HP");
    v.push(c);
    let mut c = base(
        "laptop arrow lake z890 maker",
        cpu(CpuVendor::Intel, "Intel(R) Core(TM) Ultra 9 285K", false, None),
        MSI,
        "MPG Z890 CARBON WIFI",
    );
    c.laptop = Some(true);
    v.push(c);
    let mut c = base("legacy boot secure boot off", x3d(), MSI, "PRO B650M-A WIFI (MS-7D77)");
    c.firmware = Some(FirmwareType::Bios);
    c.secure_boot = Some(false);
    v.push(c);
    let mut c = base("secure boot off uefi", x3d(), MSI, "PRO B650M-A WIFI (MS-7D77)");
    c.secure_boot = Some(false);
    v.push(c);
    let mut c = base("everything unknown", x3d(), MSI, "PRO B650M-A WIFI (MS-7D77)");
    c.secure_boot = None;
    c.firmware = None;
    c.memory = None;
    c.gpu = None;
    c.laptop = None;
    c.maker = None;
    c.model = None;
    v.push(c);
    let mut c = base("memory below rating, arc gpu", x3d(), MSI, "PRO B650M-A WIFI (MS-7D77)");
    c.memory = Some((4800, Some(6000)));
    c.gpu = Some(("Intel(R) Arc(TM) B580 Graphics", lookup(0x8086, 0xE20B)));
    v.push(c);
    let mut c = base("memory rating unknown, nvidia gpu", x3d(), ASUS, "TUF GAMING X670E-PLUS");
    c.memory = Some((4800, None));
    c.gpu = Some(("NVIDIA GeForce RTX 4070", lookup(0x10DE, 0x2786)));
    v.push(c);
    let mut c = base("unknown gpu", x3d(), MSI, "PRO B650M-A WIFI (MS-7D77)");
    c.gpu = Some(("Some GPU", None));
    v.push(c);
    // 0.9.0: an older card Warden now names (no Resizable BAR advice, as
    // before), and handhelds (the maker's own BIOS, no ASUS board steps).
    let mut c = base(
        "older card gtx 1080",
        cpu(CpuVendor::Amd, "AMD Ryzen 7 5800X3D 8-Core Processor", true, Some(1)),
        MSI,
        "B450 TOMAHAWK MAX (MS-7C02)",
    );
    c.gpu = Some(("NVIDIA GeForce GTX 1080", lookup(0x10DE, 0x1B80)));
    v.push(c);
    let z1 = || cpu(CpuVendor::Amd, "AMD Ryzen Z1 Extreme", false, Some(1));
    let mut c = base("handheld rog ally x", z1(), ASUS, "RC72LA");
    c.laptop = Some(true);
    c.system_maker = Some(ASUS);
    c.system_model = Some("ROG Ally X RC72LA_RC72LA");
    c.gpu = Some(("AMD Radeon(TM) Graphics", None));
    v.push(c);
    let mut c = base("handheld legion go, battery unread", z1(), "LENOVO", "LNVNB161216");
    c.laptop = None;
    c.system_maker = Some("LENOVO");
    c.system_model = Some("83E1");
    c.gpu = Some(("AMD Radeon(TM) Graphics", None));
    v.push(c);
    v
}

fn status(s: &Status) -> String {
    match s {
        Status::Suggested(w) => format!("Suggested: {w}"),
        Status::AlreadySet(w) => format!("AlreadySet: {w}"),
        Status::Keep(w) => format!("Keep: {w}"),
        Status::Unknown(w) => format!("Unknown: {w}"),
    }
}

fn dump(c: &Case) -> String {
    let i = Input {
        cpu: Some(&c.cpu),
        board_maker: c.maker,
        board_model: c.model,
        bios_version: Some("1.R0"),
        bios_date: Some("2026-04-22"),
        memory: c.memory,
        four_ddr5: false,
        gpu: c.gpu,
        firmware: c.firmware,
        secure_boot: c.secure_boot,
        laptop: c.laptop,
        vmin_outdated: None,
        system_maker: c.system_maker,
        system_model: c.system_model,
        changes: None,
    };
    let g = build(&i);
    let mut o = String::new();
    let _ = writeln!(o, "=== {}", c.name);
    let _ = writeln!(o, "vendor: {:?}", g.vendor);
    let _ = writeln!(o, "platform: {:?}", g.platform);
    let _ = writeln!(o, "limited: {:?}", g.limited);
    if let Some(h) = g.handheld {
        let _ = writeln!(o, "handheld: {} | {} | {:?}", h.name, h.id_source, h.support_url);
    }
    match g.keys {
        Some(k) => {
            let _ = writeln!(o, "keys: {:?} | {} | {} | {} | {}", k.vendor, k.enter, k.defaults, k.profile, k.url);
        }
        None => {
            let _ = writeln!(o, "keys: none");
        }
    }
    match g.oem {
        Some(k) => {
            let _ = writeln!(o, "oem: {} | {} | {:?} | {}", k.maker, k.enter, k.verified, k.urls.join(" "));
        }
        None => {
            let _ = writeln!(o, "oem: none");
        }
    }
    for n in &g.changes {
        let _ = writeln!(o, "change: {n}");
    }
    match g.board {
        Some(b) => {
            let _ = writeln!(
                o,
                "board: {:?} {} | {} | {:?} | {:?} | {}",
                b.vendor, b.model, b.clear_cmos, b.safe_boot, b.flashback, b.url
            );
        }
        None => {
            let _ = writeln!(o, "board: none");
        }
    }
    for a in &g.advice {
        let s = a.setting;
        let _ = writeln!(o, "- {} ({}) [{}]", s.id, s.name, a.class.label());
        let _ = writeln!(o, "  status: {}", status(&a.status));
        for (label, text) in [
            ("what", &s.what),
            ("benefit", &s.benefit),
            ("risks", &s.risks),
            ("start", &s.start),
            ("leave", &s.leave_default),
            ("check", &s.check),
        ] {
            let _ = writeln!(o, "  {label}: {text}");
        }
        for src in s.sources.iter() {
            let _ = writeln!(o, "  source: {}", source_url(src));
        }
        for n in &a.nav {
            let (url, page) = match &n.verified {
                Verified::Documentation { url, page } => (url.to_string(), page.to_string()),
                Verified::Hardware(b) => (format!("hardware {b}"), String::new()),
            };
            let _ = writeln!(o, "  nav: {:?} {} | {} p. {}", n.vendor, n.path, url, page);
        }
    }
    o
}

#[test]
fn golden_outputs_are_unchanged() {
    let mut all = String::new();
    for c in cases() {
        all.push_str(&dump(&c));
    }
    // Compiled in, so the test exe also runs without the repository (Windows
    // Sandbox). Blessing writes the file in the checkout and compares with
    // what was written; the next build compiles the new text in.
    let want = if std::env::var_os("WARDEN_BLESS_GOLDEN").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bios_guide/golden.txt");
        std::fs::write(&path, &all).unwrap();
        all.clone()
    } else {
        include_str!("golden.txt").replace("\r\n", "\n")
    };
    if want != all {
        let first = want.lines().zip(all.lines()).position(|(a, b)| a != b);
        panic!("BIOS guide output changed; first differing line: {first:?}\n--- got:\n{all}");
    }
}

fn source_url(s: &Source) -> &str {
    &s.url
}
