//! Simulated hardware matrix (maintainer directive 6.6): the BIOS guide built from
//! the bundled catalogue for every simulated PC in `tests/fixtures/hardware`.
//! These are simulated results: they test Warden's logic on the strings such
//! PCs report, not real boards. They never count as hardware validation.

use super::*;
use crate::hw_profile::{compare, load_simulated, HardwareProfile};
use crate::knowledge::catalogue::MenuPath;
use std::path::{Path, PathBuf};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("hardware")
}

/// A snapshot as a test build would read it from a fixture.
fn snapshot(name: &str) -> crate::snapshot::SystemSnapshot {
    let s = load_simulated(&fixture_dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    crate::snapshot::SystemSnapshot {
        facts: s.facts,
        inventory: s.info,
        platform: Default::default(),
        drivers: Default::default(),
        firmware: s.firmware,
        secure_boot: Ok(s.secure_boot),
        new_findings: Vec::new(),
        hardware: Default::default(),
        read_at: std::time::Instant::now(),
    }
}

/// Settings that are only for AMD processors, and only for Intel.
const AMD_ONLY: &[&str] =
    &["pbo", "curve_optimizer", "cppc_preferred", "memory_context_restore", "perf_preset", "x3d_preset"];
const INTEL_ONLY: &[&str] = &["intel_default", "power_limits", "intel_200s_boost", "intel_apo"];

/// What each simulated PC must be told. Every fixture needs a row.
struct Expect {
    file: &'static str,
    vendor: Option<BoardVendor>,
    platform: Option<Platform>,
    /// The board manual's model when recovery facts are expected.
    board: Option<&'static str>,
    limited: bool,
    keys: bool,
    oem: Option<&'static str>,
    /// Resizable BAR's class, or None when it isn't shown.
    rebar: Option<Class>,
    /// Settings that must be shown (beyond the invariants).
    shown: &'static [&'static str],
    /// Settings that must not be shown.
    hidden: &'static [&'static str],
}

const MATRIX: &[Expect] = &[
    Expect {
        file: "conflicting-board-name.json",
        vendor: Some(BoardVendor::Asrock),
        platform: None,
        board: None,
        limited: true,
        keys: false,
        oem: None,
        rebar: None,
        shown: &["bios_update", "keep_security"],
        hidden: &["pbo", "curve_optimizer", "memory_context_restore"],
    },
    Expect {
        file: "core-i5-12400-asrock-b660m-igpu.json",
        vendor: Some(BoardVendor::Asrock),
        platform: Some(Platform::Lga1700),
        board: None,
        limited: false,
        // ASRock's Intel 600 series guide wasn't available.
        keys: false,
        oem: None,
        rebar: None,
        shown: &["memory_profile", "power_limits"],
        hidden: &["intel_default", "intel_200s_boost", "intel_apo"],
    },
    Expect {
        file: "core-i5-13400f-asus-prime-b760m-a.json",
        vendor: Some(BoardVendor::Asus),
        platform: Some(Platform::Lga1700),
        // PRIME B760M-A D4 is not the PRIME B760M-A WIFI in the catalogue.
        board: None,
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Recommended),
        shown: &["intel_default", "power_limits", "memory_profile"],
        hidden: &["intel_200s_boost", "intel_apo"],
    },
    Expect {
        file: "core-i7-14700k-msi-z790-a.json",
        vendor: Some(BoardVendor::Msi),
        platform: Some(Platform::Lga1700),
        board: Some("PRO Z790-A WIFI"),
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Recommended),
        shown: &["intel_default", "power_limits", "intel_apo"],
        hidden: &["intel_200s_boost"],
    },
    Expect {
        file: "core-i9-14900k-asus-rog-strix-z790-e.json",
        vendor: Some(BoardVendor::Asus),
        platform: Some(Platform::Lga1700),
        board: Some("ROG STRIX Z790-E GAMING WIFI"),
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Optional),
        shown: &["intel_default", "power_limits", "intel_apo"],
        hidden: &["intel_200s_boost"],
    },
    Expect {
        file: "core-ultra7-265k-msi-z890-tomahawk.json",
        vendor: Some(BoardVendor::Msi),
        platform: Some(Platform::Lga1851),
        board: Some("MAG Z890 TOMAHAWK WIFI"),
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Optional),
        shown: &["intel_200s_boost", "power_limits", "intel_apo"],
        hidden: &["intel_default"],
    },
    Expect {
        file: "core-ultra9-285k-gigabyte-z890-aorus-elite.json",
        vendor: Some(BoardVendor::Gigabyte),
        platform: Some(Platform::Lga1851),
        // No manual for this board in the catalogue.
        board: None,
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Optional),
        shown: &["intel_200s_boost", "power_limits", "intel_apo"],
        hidden: &["intel_default"],
    },
    Expect {
        file: "laptop-hp-omen-16-7840hs.json",
        vendor: None,
        platform: None,
        board: None,
        limited: true,
        keys: false,
        oem: Some("HP"),
        // 0.9.0: the RTX 4070 Laptop GPU is now named (Ada), so Resizable BAR is
        // shown as for any Ada card; the laptop notice says what the maker allows.
        rebar: Some(Class::Optional),
        shown: &["bios_update", "keep_security"],
        hidden: &["pbo", "curve_optimizer", "memory_context_restore", "intel_default", "power_limits"],
    },
    Expect {
        // A handheld: ASUS is the board maker, but the BIOS is the device's
        // own, so no ASUS desktop keys, paths or board facts.
        file: "handheld-rog-ally-x.json",
        vendor: None,
        platform: None,
        board: None,
        limited: true,
        keys: false,
        oem: None,
        rebar: None,
        shown: &["bios_update", "keep_security"],
        hidden: &["pbo", "curve_optimizer", "memory_context_restore", "x3d_preset", "memory_profile"],
    },
    Expect {
        file: "missing-bios-data.json",
        vendor: Some(BoardVendor::Msi),
        platform: Some(Platform::Am4),
        board: Some("MAG B550 TOMAHAWK"),
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Optional),
        // No memory modules were read: no memory profile advice.
        shown: &["pbo", "curve_optimizer", "bios_update"],
        hidden: &["memory_profile", "memory_context_restore"],
    },
    Expect {
        file: "oem-dell-xps-8960.json",
        vendor: None,
        platform: None,
        board: None,
        limited: true,
        keys: false,
        oem: Some("Dell"),
        rebar: Some(Class::Optional),
        shown: &["intel_default"],
        hidden: &["power_limits", "intel_200s_boost"],
    },
    Expect {
        file: "reference-9800x3d-msi-b650m-a.json",
        vendor: Some(BoardVendor::Msi),
        platform: Some(Platform::Am5),
        board: Some("PRO B650M-A"),
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Optional),
        shown: &["pbo", "curve_optimizer", "memory_context_restore"],
        hidden: &["x3d_preset", "perf_preset"],
    },
    Expect {
        file: "ryzen5-7600-gigabyte-b650-aorus-elite-ax.json",
        vendor: Some(BoardVendor::Gigabyte),
        platform: Some(Platform::Am5),
        board: Some("B650 AORUS ELITE AX"),
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Optional),
        shown: &["pbo", "memory_context_restore"],
        hidden: &[],
    },
    Expect {
        file: "ryzen5-5600g-asrock-b550-apu.json",
        vendor: Some(BoardVendor::Asrock),
        platform: Some(Platform::Am4),
        board: Some("B550M Pro4"),
        limited: false,
        keys: true,
        oem: None,
        rebar: None,
        shown: &["pbo"],
        hidden: &["x3d_preset", "cppc_preferred"],
    },
    Expect {
        file: "ryzen7-2700x-asrock-b450-radeon-vii.json",
        vendor: Some(BoardVendor::Asrock),
        platform: Some(Platform::Am4),
        // 0.8.4 catalogue: the B450 Steel Legend manual's recovery facts.
        board: Some("B450 Steel Legend"),
        limited: false,
        keys: true,
        oem: None,
        rebar: None,
        shown: &["pbo"],
        hidden: &["x3d_preset", "cppc_preferred"],
    },
    Expect {
        file: "ryzen7-5800x3d-asrock-b550.json",
        vendor: Some(BoardVendor::Asrock),
        platform: Some(Platform::Am4),
        board: None,
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Optional),
        shown: &["pbo", "curve_optimizer"],
        hidden: &["memory_context_restore", "perf_preset"],
    },
    Expect {
        file: "ryzen7-9700x-gigabyte-b850-aorus-elite.json",
        vendor: Some(BoardVendor::Gigabyte),
        platform: Some(Platform::Am5),
        board: Some("B850 AORUS ELITE WIFI7"),
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Optional),
        shown: &["pbo", "curve_optimizer"],
        hidden: &[],
    },
    Expect {
        file: "ryzen9-9950x3d-asus-x870e-e.json",
        vendor: Some(BoardVendor::Asus),
        platform: Some(Platform::Am5),
        board: Some("ROG STRIX X870E-E GAMING WIFI"),
        limited: false,
        keys: true,
        oem: None,
        rebar: Some(Class::Optional),
        shown: &["cppc_preferred", "x3d_preset", "pbo"],
        hidden: &["perf_preset"],
    },
    Expect {
        file: "unknown-board-maker.json",
        vendor: None,
        platform: Some(Platform::Lga1700),
        board: None,
        limited: true,
        keys: false,
        oem: None,
        rebar: Some(Class::Optional),
        shown: &["intel_default", "power_limits"],
        hidden: &["intel_apo"],
    },
];

fn ids<'c>(g: &Guide<'c>) -> Vec<&'c str> {
    g.advice.iter().map(|a| a.setting.id.as_str()).collect()
}

/// The catalogue row a shown path came from.
fn source_row<'c>(cat: &'c Catalogue, setting: &str, nav: &Nav) -> &'c MenuPath {
    cat.menu_paths
        .iter()
        .find(|m| m.setting == setting && m.vendor == nav.vendor && m.path == nav.path && m.verified == nav.verified)
        .expect("every shown path is a catalogue row")
}

#[test]
fn every_simulated_pc_gets_the_guide_its_hardware_calls_for() {
    let cat = super::built_in_catalogue();
    let mut names: Vec<String> = std::fs::read_dir(fixture_dir())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".json"))
        .collect();
    names.sort();
    assert!(names.len() >= 16, "{names:?}");
    for name in &names {
        let e = MATRIX.iter().find(|e| e.file == name).unwrap_or_else(|| panic!("{name}: add it to the matrix"));
        let snap = snapshot(name);
        let i = input(&snap);
        let f = facts(&i);
        let g = build(cat, &i);
        let shown = ids(&g);
        let cpu = i.cpu.expect("every fixture has a processor");
        let ctx = |what: &str| format!("{name}: {what} (shown: {shown:?})");

        // The table.
        assert_eq!(g.vendor, e.vendor, "{}", ctx("board vendor"));
        assert_eq!(g.platform, e.platform, "{}", ctx("platform"));
        assert_eq!(g.board.map(|b| b.model.as_str()), e.board, "{}", ctx("recovery facts"));
        assert_eq!(g.limited.is_some(), e.limited, "{}", ctx("limited notice"));
        assert_eq!(g.keys.is_some(), e.keys, "{}", ctx("vendor keys"));
        assert_eq!(g.oem.map(|o| o.maker.as_str()), e.oem, "{}", ctx("PC maker keys"));
        assert_eq!(g.advice.iter().find(|a| a.setting.id == "rebar").map(|a| a.class), e.rebar, "{}", ctx("rebar"));
        for id in e.shown {
            assert!(shown.contains(id), "{}", ctx(&format!("{id} must be shown")));
        }
        for id in e.hidden {
            assert!(!shown.contains(id), "{}", ctx(&format!("{id} must not be shown")));
        }

        // Processor maker: AMD-only advice never on Intel and the reverse.
        let wrong: &[&str] = match cpu.vendor {
            CpuVendor::Intel => AMD_ONLY,
            CpuVendor::Amd => INTEL_ONLY,
            _ => &[],
        };
        for id in wrong {
            assert!(!shown.contains(id), "{}", ctx(&format!("{id} is for the other processor maker")));
        }
        // X3D-only advice only on X3D; preferred cores only on dual-die X3D.
        if !cpu.x3d {
            assert!(!shown.contains(&"x3d_preset"), "{}", ctx("x3d preset on a non-X3D processor"));
        }
        assert_eq!(shown.contains(&"cppc_preferred"), cpu.dual_ccd_x3d(), "{}", ctx("CPPC only on dual-die X3D"));
        // The 9800X3D measurement is shown as measured only on that processor.
        if let Some(pbo) = g.advice.iter().find(|a| a.setting.id == "pbo") {
            let measured = matches!(&pbo.status, Status::Suggested(s) if s.contains("on your processor"));
            assert_eq!(measured, cpu.model.contains("9800X3D"), "{}", ctx("9800X3D measurement"));
        }
        // 200S Boost only for the processors Intel lists (K and KF).
        if shown.contains(&"intel_200s_boost") {
            assert!(
                ["285K", "265K", "245K"].iter().any(|m| cpu.model.contains(m)),
                "{}",
                ctx("200S Boost on an unlisted processor")
            );
        }
        // Graphics: Intel Arc needs Resizable BAR.
        let arc = i.gpu.and_then(|(_, c)| c).is_some_and(|c| matches!(c.arch, Arch::Alchemist | Arch::Battlemage));
        if arc {
            assert_eq!(e.rebar, Some(Class::Recommended), "{}", ctx("Arc: Recommended"));
        }

        // Menu paths match the board's vendor and platform/chipset.
        for a in &g.advice {
            for n in &a.nav {
                assert_eq!(Some(n.vendor), g.vendor, "{}", ctx("path for another vendor"));
                let row = source_row(cat, &a.setting.id, n);
                let p = g.platform.expect("paths only when the platform is known").id();
                assert!(row.applies.platform.iter().any(|x| x == p), "{}", ctx(&format!("{}: platform", a.setting.id)));
                if !row.applies.chipset.is_empty() {
                    let c = f.chipset.expect("chipset known");
                    assert!(
                        row.applies.chipset.iter().any(|x| x.eq_ignore_ascii_case(c)),
                        "{}",
                        ctx(&format!("{}: chipset {c}", a.setting.id))
                    );
                }
            }
        }
        if let Some(k) = g.keys {
            assert_eq!(Some(k.vendor), g.vendor, "{}", ctx("keys vendor"));
            assert_eq!(Some(k.platform.as_str()), g.platform.map(Platform::id), "{}", ctx("keys platform"));
        }
        // Recovery facts only for this exact board.
        if let Some(b) = g.board {
            let model = rules::normalize_model(i.board_model.unwrap());
            assert!(b.match_models.iter().any(|m| rules::normalize_model(m) == model), "{}", ctx("exact board"));
            assert_eq!(Some(b.vendor), g.vendor, "{}", ctx("board vendor"));
        }
        // Unknown, prebuilt and laptop: a notice, no invented paths, keys or board facts.
        if g.limited.is_some() {
            assert!(g.advice.iter().all(|a| a.nav.is_empty()), "{}", ctx("no paths when limited"));
            assert!(g.keys.is_none() && g.board.is_none(), "{}", ctx("no board keys or recovery facts"));
        }
        if let Some(o) = g.oem {
            // Catalogue v4: Dell, HP and Lenovo come from their own support pages.
            let documented = ["Dell", "HP", "Lenovo"].contains(&o.maker.as_str());
            let want = if documented { OemVerified::Documentation } else { OemVerified::Unverified };
            assert_eq!(o.verified, want, "{}", ctx("PC maker keys: documented makers only"));
        }
    }
}

#[test]
fn after_a_board_swap_the_guide_describes_only_the_new_board() {
    let cat = super::built_in_catalogue();
    let profile = |snap: &crate::snapshot::SystemSnapshot| HardwareProfile::identify(&snap.inventory, &snap.facts);
    let old = snapshot("reference-9800x3d-msi-b650m-a.json");
    let mut new = snapshot("ryzen5-7600-gigabyte-b650-aorus-elite-ax.json");
    new.hardware.changes.changes = compare(&profile(&old), &profile(&new));
    assert!(new.hardware.changes.affects(Category::Board) && new.hardware.changes.affects(Category::Cpu));

    let g = build(cat, &input(&new));
    let b = g.board.expect("the new board's manual");
    assert_eq!(b.model, "B650 AORUS ELITE AX");
    assert!(!b.clear_cmos.contains("JBAT1") && b.safe_boot.is_none(), "nothing from the MSI board");
    assert_eq!(g.keys.map(|k| k.vendor), Some(BoardVendor::Gigabyte));
    assert!(g.advice.iter().flat_map(|a| &a.nav).all(|n| n.vendor == BoardVendor::Gigabyte));
    assert_eq!(g.changes.len(), 2, "{:?}", g.changes);
    assert!(g.changes[0].contains("Gigabyte B650 AORUS ELITE AX") && g.changes[0].contains("previous board"));
    assert!(g.changes[1].contains("Ryzen 5 7600"));
    // The PBO measurement followed the processor.
    let pbo = g.advice.iter().find(|a| a.setting.id == "pbo").unwrap();
    assert!(!matches!(&pbo.status, Status::Suggested(s) if s.contains("on your processor")));

    // A graphics or BIOS change alone adds no note; the advice follows the reading.
    let mut gpu_only = snapshot("reference-9800x3d-msi-b650m-a.json");
    let mut swapped = profile(&gpu_only);
    swapped.gpus = profile(&snapshot("ryzen9-9950x3d-asus-x870e-e.json")).gpus;
    gpu_only.hardware.changes.changes = compare(&swapped, &profile(&gpu_only));
    assert!(gpu_only.hardware.changes.affects(Category::Gpu));
    let g = build(cat, &input(&gpu_only));
    assert!(g.changes.is_empty());
    assert_eq!(g.board.map(|b| b.model.as_str()), Some("PRO B650M-A"));
    // No report (first start): no notes.
    assert!(build(cat, &input(&old)).changes.is_empty());
}

/// The guide and Diagnostics judge four DDR5 modules the same way.
#[test]
fn four_ddr5_modules_below_their_rating_are_left_as_they_are() {
    let cat = super::built_in_catalogue();
    let mut snap = snapshot("reference-9800x3d-msi-b650m-a.json");
    for m in &mut snap.inventory.memory_modules {
        m.configured_mts = Some(4800);
    }
    let status = |s: &crate::snapshot::SystemSnapshot| {
        let g = build(cat, &input(s));
        let a = g.advice.iter().find(|a| a.setting.id == "memory_profile").unwrap();
        (a.class, a.status.clone())
    };
    assert_eq!(snap.inventory.memory_modules.len(), 2);
    assert!(matches!(status(&snap), (Class::Recommended, Status::Suggested(_))));
    let two = snap.inventory.memory_modules.clone();
    snap.inventory.memory_modules.extend(two);
    assert!(matches!(status(&snap), (Class::LeaveAsIs, Status::Keep(s)) if s.contains("four")));
}
