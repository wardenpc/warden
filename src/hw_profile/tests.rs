//! Identification, certainty and change detection against the simulated
//! hardware profiles in tests/fixtures/hardware. Simulated profiles test
//! Warden's parsing and logic only; they are not hardware validation.

use super::*;
use serde_json::Value;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("hardware")
}

fn raw(name: &str) -> Value {
    let text = std::fs::read_to_string(fixture_dir().join(name)).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn profile_of(v: &Value) -> HardwareProfile {
    let s = simulate("test", &v.to_string()).unwrap();
    HardwareProfile::identify(&s.info, &s.facts)
}

fn profile(name: &str) -> HardwareProfile {
    profile_of(&raw(name))
}

const REFERENCE: &str = "reference-9800x3d-msi-b650m-a.json";

fn gb(bytes: u64) -> u64 {
    (bytes as f64 / (1u64 << 30) as f64).round() as u64
}

#[test]
fn every_fixture_loads_and_is_identified_as_expected() {
    let mut names: Vec<String> = std::fs::read_dir(fixture_dir())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".json"))
        .collect();
    names.sort();
    assert!(names.len() >= 13, "fixtures: {names:?}");
    for name in &names {
        let v = raw(name);
        assert!(v["description"].as_str().is_some_and(|d| !d.is_empty()), "{name}: description");
        let p = profile_of(&v);
        let e = &v["expect"];
        let text = |f: &Field<String>| f.get().cloned();
        let s = |k: &str| e[k].as_str().map(str::to_string);
        let n = |k: &str| e[k].as_u64();
        let ctx = |field: &str| format!("{name}: {field}");

        assert_eq!(text(&p.cpu.vendor), s("cpu_vendor"), "{}", ctx("cpu vendor"));
        assert_eq!(p.cpu.vendor.certainty, Certainty::Exact, "{}", ctx("cpu vendor from Win32_Processor"));
        assert_eq!(text(&p.cpu.model), s("cpu_model"), "{}", ctx("cpu model"));
        assert_eq!(p.cpu.model.certainty, Certainty::Exact, "{}", ctx("cpu model"));

        let gpus: Vec<Option<String>> = p.gpus.iter().map(|g| text(&g.model)).collect();
        let want: Vec<Option<String>> =
            e["gpus"].as_array().unwrap().iter().map(|g| g.as_str().map(str::to_string)).collect();
        assert_eq!(gpus, want, "{}", ctx("gpus"));
        let integrated: Vec<Option<bool>> = p.gpus.iter().map(|g| g.integrated.get().copied()).collect();
        let want: Vec<Option<bool>> = e["integrated"].as_array().unwrap().iter().map(Value::as_bool).collect();
        assert_eq!(integrated, want, "{}", ctx("integrated"));
        for g in &p.gpus {
            assert_eq!(g.vendor.certainty, Certainty::Exact, "{}", ctx("gpu vendor from the PCI id"));
            if g.integrated.get() == Some(&true) {
                assert!(!g.vram_bytes.is_known(), "{}", ctx("built-in graphics have no VRAM of their own"));
            } else {
                assert_eq!(g.vram_bytes.certainty, Certainty::Exact, "{}", ctx("vram"));
            }
        }

        assert_eq!(text(&p.board.brand), s("board_brand"), "{}", ctx("board brand"));
        assert_eq!(text(&p.board.model), s("board_model"), "{}", ctx("board model"));
        assert_eq!(text(&p.board.chipset), s("chipset"), "{}", ctx("chipset"));
        assert_eq!(text(&p.board.socket), s("socket"), "{}", ctx("socket"));
        for (f, label) in [(&p.board.brand, "brand"), (&p.board.chipset, "chipset"), (&p.board.socket, "socket")] {
            let want = if f.is_known() { Certainty::Inferred } else { Certainty::Unknown };
            assert_eq!(f.certainty, want, "{}", ctx(label));
            assert!(!f.source.is_empty(), "{}", ctx("every field says where it came from or why not"));
        }
        assert_eq!(text(&p.bios.version), s("bios_version"), "{}", ctx("bios"));

        assert_eq!(p.memory.total_bytes.get().map(|b| gb(*b)), n("memory_gb"), "{}", ctx("memory size"));
        assert_eq!(p.memory.modules.get().map(|v| *v as u64), n("modules"), "{}", ctx("modules"));
        assert_eq!(p.memory.slots.get().map(|v| *v as u64), n("slots"), "{}", ctx("slots"));
        assert_eq!(p.memory.channels.get().map(|v| *v as u64), n("channels"), "{}", ctx("channels"));
        assert_eq!(text(&p.memory.kind), s("kind"), "{}", ctx("memory type"));
        assert_eq!(p.memory.rated_mts.get().map(|v| *v as u64), n("rated_mts"), "{}", ctx("rated speed"));
        assert_eq!(p.memory.running_mts.get().map(|v| *v as u64), n("running_mts"), "{}", ctx("running speed"));
        assert_eq!(text(&p.system.form_factor), s("form_factor"), "{}", ctx("form factor"));
        assert_eq!(text(&p.system.model), s("system_model"), "{}", ctx("system model"));
        assert_eq!(text(&p.system.handheld), s("handheld"), "{}", ctx("handheld"));
        let want = if p.system.handheld.is_known() { Certainty::Inferred } else { Certainty::Unknown };
        assert_eq!(p.system.handheld.certainty, want, "{}", ctx("handheld certainty"));
    }
}

#[test]
fn the_reference_pc_is_identified_with_the_right_certainty() {
    let p = profile(REFERENCE);
    assert_eq!(p.board_label().as_deref(), Some("MSI PRO B650M-A WIFI (MS-7D77)"));
    assert_eq!(p.board.model.certainty, Certainty::Exact);
    assert_eq!(p.board.model.source, "Win32_BaseBoard.Product");
    assert_eq!(p.bios.version.certainty, Certainty::Exact);
    assert_eq!(p.bios.date.get().map(String::as_str), Some("2026-04-23"));
    assert_eq!(p.board.chipset.certainty, Certainty::Inferred);
    assert!(p.board.chipset.source.contains("board name"));
    assert_eq!(p.board.socket.certainty, Certainty::Inferred);
    assert_eq!(p.memory.total_bytes.certainty, Certainty::Exact, "sum of the modules");
    assert_eq!(p.memory.rated_mts.certainty, Certainty::Inferred, "from the part number");
    assert_eq!(p.memory.channels.certainty, Certainty::Inferred, "from the slot labels");
    assert_eq!(p.memory.running_mts.certainty, Certainty::Exact);
    let card = &p.gpus[0];
    assert_eq!(card.pci_id.get().map(String::as_str), Some("1002:7550"));
    assert_eq!(card.chip.get().map(String::as_str), Some("Navi 48 (RDNA 4)"));
    assert_eq!(card.chip.certainty, Certainty::Inferred);
    assert_eq!(card.vram_bytes.get(), Some(&17_095_983_104));
    assert!(p.simulated.is_none(), "identify never marks a profile simulated by itself");
}

#[test]
fn placeholders_and_conflicts_are_unknown_not_exact() {
    let p = profile("conflicting-board-name.json");
    assert_eq!(p.board.chipset.certainty, Certainty::Unknown);
    assert!(p.board.chipset.source.contains("two different ones"), "{}", p.board.chipset.source);
    assert_eq!(p.board.socket.certainty, Certainty::Unknown);
    assert_eq!(p.bios.version.certainty, Certainty::Unknown);
    assert!(p.bios.version.source.contains("placeholder"), "{}", p.bios.version.source);
    assert!(p.bios.version.source.contains("To Be Filled By O.E.M."));
    assert_eq!(p.system.maker.certainty, Certainty::Unknown);
    assert_eq!(p.system.model.certainty, Certainty::Unknown);

    let asus = profile("ryzen9-9950x3d-asus-x870e-e.json");
    assert!(asus.system.model.source.contains("System Product Name"), "{}", asus.system.model.source);
    assert_eq!(asus.system.maker.get().map(String::as_str), Some("ASUS"));

    let missing = profile("missing-bios-data.json");
    assert_eq!(missing.bios.version.certainty, Certainty::Unknown);
    assert!(missing.bios.version.source.contains("not reported"));
    assert_eq!(missing.memory.total_bytes.certainty, Certainty::Inferred, "usable total, not the modules");
    assert_eq!(missing.memory.modules.certainty, Certainty::Unknown);

    let dell = profile("oem-dell-xps-8960.json");
    assert_eq!(dell.board.brand.certainty, Certainty::Unknown, "Dell isn't a retail board maker");
    assert_eq!(dell.board.maker.certainty, Certainty::Exact);
    assert_eq!(dell.memory.channels.certainty, Certainty::Unknown, "DIMM1/DIMM2 don't name channels");
}

#[test]
fn a_board_name_that_contradicts_the_processor_is_not_trusted() {
    let mut v = raw("core-i5-12400-asrock-b660m-igpu.json");
    v["cim"]["board"]["Product"] = "B650M Pro RS".into();
    let p = profile_of(&v);
    assert_eq!(p.board.chipset.certainty, Certainty::Unknown);
    assert_eq!(p.board.socket.certainty, Certainty::Unknown);
    assert!(p.board.socket.source.contains("Intel"), "{}", p.board.socket.source);
}

#[test]
fn the_processor_vendor_falls_back_to_the_name_as_inferred() {
    let mut v = raw(REFERENCE);
    v["cim"]["cpu"][0]["Manufacturer"] = Value::Null;
    let p = profile_of(&v);
    assert_eq!(p.cpu.vendor.get().map(String::as_str), Some("AMD"));
    assert_eq!(p.cpu.vendor.certainty, Certainty::Inferred);
}

#[test]
fn a_laptop_is_identified_from_the_pc_system_type_or_the_battery() {
    let p = profile("laptop-hp-omen-16-7840hs.json");
    assert_eq!(p.system.form_factor.get().map(String::as_str), Some("Laptop"));
    assert_eq!(p.system.form_factor.certainty, Certainty::Exact);
    let mut v = raw("laptop-hp-omen-16-7840hs.json");
    v["cim"]["cs"]["PCSystemType"] = 0.into();
    let p = profile_of(&v);
    assert_eq!(p.system.form_factor.get().map(String::as_str), Some("Laptop"));
    assert_eq!(p.system.form_factor.certainty, Certainty::Inferred, "from the battery");
}

/// A UPS on USB looks like a battery to Windows. Only a PC that says desktop
/// twice (system type and board name) is one; anything less stays a laptop,
/// because a laptop must never get desktop power-limit advice.
#[test]
fn a_ups_doesnt_make_a_desktop_a_laptop_and_a_laptop_never_becomes_a_desktop() {
    let check = |file: &str, system_type: u64, laptop: bool| {
        let mut v = raw(file);
        v["battery"] = true.into();
        v["cim"]["cs"]["PCSystemType"] = system_type.into();
        let s = simulate("test", &v.to_string()).unwrap();
        assert_eq!(s.facts.is_laptop(), Some(laptop), "{file}, type {system_type}");
        let form = HardwareProfile::identify(&s.info, &s.facts).system.form_factor;
        assert_eq!(form.get().map(String::as_str), Some(if laptop { "Laptop" } else { "Desktop" }), "{file}");
    };
    check(REFERENCE, 1, false);
    check(REFERENCE, 3, false);
    check(REFERENCE, 0, true);
    check(REFERENCE, 2, true);
    // Laptops and handhelds whose firmware wrongly says desktop, and a PC
    // maker's own board, whose name shows no chipset: the battery decides.
    for file in ["laptop-hp-omen-16-7840hs.json", "handheld-rog-ally-x.json", "oem-dell-xps-8960.json"] {
        check(file, 1, true);
    }
}

#[test]
fn intel_controller_labels_count_as_separate_channels() {
    let p = profile("core-ultra9-285k-gigabyte-z890-aorus-elite.json");
    assert_eq!(p.memory.channels.get(), Some(&2), "Controller0-ChannelA and Controller1-ChannelA");
}

/// Review B L3: hw_profile counted channels with looser rules than the
/// Diagnostics memory finding, so it could record "dual channel" where the
/// finding can't tell. Both now use `findings::channels_of`.
#[test]
fn ambiguous_slot_labels_give_unknown_channels_like_the_memory_finding() {
    let labelled = |labels: [(&str, &str); 2]| {
        let mut v = raw(REFERENCE);
        for (i, (bank, loc)) in labels.into_iter().enumerate() {
            v["cim"]["mem"][i]["BankLabel"] = bank.into();
            v["cim"]["mem"][i]["DeviceLocator"] = loc.into();
        }
        let s = simulate("test", &v.to_string()).unwrap();
        let finding = crate::findings::channels_of(&s.info.memory_modules).map(|l| l.len() as u32);
        (HardwareProfile::identify(&s.info, &s.facts).memory.channels, finding)
    };
    for labels in [
        // A controller named on one module but not the other.
        [("BANK 0", "Controller1-ChannelA-DIMM0"), ("P0 CHANNEL A", "DIMMA2")],
        // "Controller" with no number.
        [("BANK 0", "Controller-ChannelA-DIMM0"), ("BANK 1", "Controller-ChannelA-DIMM1")],
        // "Controller 0" with a space before a two-digit number on the other module.
        [("BANK 0", "Controller 0-ChannelA-DIMM0"), ("BANK 1", "Controller10-ChannelA-DIMM0")],
        // Labels that name different controllers for one module.
        [
            ("Controller0-ChannelA", "Controller1-ChannelA-DIMM0"),
            ("Controller1-ChannelA", "Controller1-ChannelA-DIMM1"),
        ],
    ] {
        let (channels, finding) = labelled(labels);
        if finding.is_none() {
            assert_eq!(channels.certainty, Certainty::Unknown, "{labels:?}: {channels:?}");
            assert_eq!(channels.get(), None, "{labels:?}: never a channel count");
        } else {
            assert_eq!(channels.get().copied(), finding, "{labels:?}: the same count as the finding");
        }
    }
    let (mixed, finding) = labelled([("BANK 0", "Controller1-ChannelA-DIMM0"), ("P0 CHANNEL A", "DIMMA2")]);
    assert_eq!((mixed.get(), finding), (None, None), "0.8.0 recorded dual channel here");
    let (bare, _) = labelled([("BANK 0", "Controller-ChannelA-DIMM0"), ("BANK 1", "Controller-ChannelA-DIMM1")]);
    assert_eq!(bare.get(), None, "0.8.0 recorded one channel here");

    // Clear labels still count, per controller (B-015).
    let (two, finding) = labelled([("BANK 0", "Controller0-ChannelA-DIMM1"), ("BANK 0", "Controller1-ChannelA-DIMM1")]);
    assert_eq!((two.get(), finding), (Some(&2), Some(2)));
    assert_eq!(two.certainty, Certainty::Inferred);
    let (one, finding) = labelled([("P0 CHANNEL A", "DIMMA1"), ("P0 CHANNEL A", "DIMMA2")]);
    assert_eq!((one.get(), finding), (Some(&1), Some(1)));
}

// ---------------------------------------------------------------------------
// Change detection
// ---------------------------------------------------------------------------

fn categories(changes: &[Change]) -> Vec<Category> {
    ChangeReport { changes: changes.to_vec(), ..Default::default() }.categories()
}

#[test]
fn no_change_and_noise_report_nothing() {
    let old = profile(REFERENCE);
    assert!(compare(&old, &old).is_empty());

    let mut v = raw(REFERENCE);
    // Driver update, a slightly different running speed, the adapters listed
    // in the other order, a different usable total: all noise.
    v["cim"]["gpu"][0]["DriverVersion"] = "32.0.21030.2001".into();
    v["cim"]["gpu"][0]["DriverDate"] = "2025-09-01".into();
    v["cim"]["mem"][0]["ConfiguredClockSpeed"] = 5998.into();
    v["cim"]["mem"][1]["ConfiguredClockSpeed"] = 5998.into();
    let gpus = v["cim"]["gpu"].as_array().unwrap().iter().rev().cloned().collect::<Vec<_>>();
    v["cim"]["gpu"] = Value::Array(gpus);
    v["cim"]["cs"]["TotalPhysicalMemory"] = 32_900_000_000u64.into();
    v["cim"]["board"]["Product"] = "pro b650m-a  wifi (ms-7d77)".into();
    let new = profile_of(&v);
    assert_eq!(compare(&old, &new), Vec::new());
}

#[test]
fn a_processor_swap_is_reported() {
    let old = profile(REFERENCE);
    let mut v = raw(REFERENCE);
    v["cim"]["cpu"][0]["Name"] = "AMD Ryzen 9 9950X3D 16-Core Processor".into();
    v["cim"]["cpu"][0]["NumberOfCores"] = 16.into();
    let changes = compare(&old, &profile_of(&v));
    assert_eq!(categories(&changes), vec![Category::Cpu]);
    assert_eq!(changes[0].kind, ChangeKind::Changed);
    assert!(changes[0].summary.contains("9800X3D") && changes[0].summary.contains("9950X3D"));
}

#[test]
fn a_board_swap_is_reported_once_with_the_bios_guide_note() {
    let old = profile(REFERENCE);
    let new = profile("ryzen5-7600-gigabyte-b650-aorus-elite-ax.json");
    let changes = compare(&old, &new);
    let report = ChangeReport { changes: changes.clone(), ..Default::default() };
    assert!(report.affects(Category::Board));
    assert!(!report.affects(Category::Bios), "a new board brings its own BIOS: not a separate change");
    let board = changes.iter().find(|c| c.category == Category::Board).unwrap();
    assert_eq!(board.kind, ChangeKind::Replaced);
    assert_eq!(board.summary, "Motherboard replaced: MSI PRO B650M-A WIFI (MS-7D77) to Gigabyte B650 AORUS ELITE AX.");
    assert!(board.meaning.contains("BIOS guide documentation and recovery instructions now refer to the new board"));
    assert_eq!(report.categories(), vec![Category::Cpu, Category::Gpu, Category::Board]);
}

#[test]
fn bios_updates_and_downgrades_are_told_apart() {
    let old = profile(REFERENCE);
    let mut v = raw(REFERENCE);
    v["cim"]["bios"]["SMBIOSBIOSVersion"] = "1.S0".into();
    v["cim"]["bios"]["ReleaseDate"] = "2026-09-20".into();
    let up = compare(&old, &profile_of(&v));
    assert_eq!(categories(&up), vec![Category::Bios]);
    assert_eq!(up[0].kind, ChangeKind::Updated);
    assert_eq!(up[0].summary, "BIOS updated: 1.R0 (2026-04-23) to 1.S0 (2026-09-20).");
    assert!(up[0].meaning.contains("EXPO/XMP"));

    v["cim"]["bios"]["SMBIOSBIOSVersion"] = "1.P0".into();
    v["cim"]["bios"]["ReleaseDate"] = "2024-11-02".into();
    let down = compare(&old, &profile_of(&v));
    assert_eq!(down[0].kind, ChangeKind::Downgraded);

    // No dates: numeric versions still order; others are just "changed".
    let mut a = raw("core-i5-13400f-asus-prime-b760m-a.json");
    a["cim"]["bios"]["ReleaseDate"] = Value::Null;
    let mut b = a.clone();
    b["cim"]["bios"]["SMBIOSBIOSVersion"] = "1904".into();
    assert_eq!(compare(&profile_of(&a), &profile_of(&b))[0].kind, ChangeKind::Updated);
    let mut c = raw(REFERENCE);
    c["cim"]["bios"]["ReleaseDate"] = Value::Null;
    let mut d = c.clone();
    d["cim"]["bios"]["SMBIOSBIOSVersion"] = "1.S0".into();
    assert_eq!(compare(&profile_of(&c), &profile_of(&d))[0].kind, ChangeKind::Changed);
}

#[test]
fn a_memory_upgrade_is_reported() {
    let old = profile(REFERENCE);
    let mut v = raw(REFERENCE);
    let mut mods = v["cim"]["mem"].as_array().unwrap().clone();
    for (m, (bank, slot)) in mods.iter_mut().zip([("P0 CHANNEL A", "DIMMA2"), ("P0 CHANNEL B", "DIMMB2")]) {
        m["PartNumber"] = "F5-6400J3239G16G".into();
        m["BankLabel"] = bank.into();
        m["DeviceLocator"] = slot.into();
    }
    let mut extra = mods.clone();
    extra[0]["DeviceLocator"] = "DIMMA1".into();
    extra[1]["DeviceLocator"] = "DIMMB1".into();
    mods.extend(extra);
    v["cim"]["mem"] = Value::Array(mods);
    let changes = compare(&old, &profile_of(&v));
    assert_eq!(categories(&changes), vec![Category::Memory]);
    assert_eq!(
        changes[0].summary,
        "Memory changed: 32 GB in 2 modules to 64 GB in 4 modules; rated 6000 MT/s to 6400 MT/s."
    );

    // One module taken out: size and channels.
    let mut one = raw(REFERENCE);
    one["cim"]["mem"].as_array_mut().unwrap().pop();
    let changes = compare(&old, &profile_of(&one));
    assert_eq!(
        changes[0].summary,
        "Memory changed: 32 GB in 2 modules to 16 GB in 1 module; dual channel to single channel."
    );
}

#[test]
fn graphics_swaps_additions_and_removals_are_reported() {
    let old = profile(REFERENCE);
    let mut v = raw(REFERENCE);
    v["cim"]["gpu"][0]["Name"] = "NVIDIA GeForce RTX 4070".into();
    v["cim"]["gpu"][0]["PNPDeviceID"] = r"PCI\VEN_10DE&DEV_2786&SUBSYS_51361462&REV_A1\4&1&0&0009".into();
    let changes = compare(&old, &profile_of(&v));
    assert_eq!(categories(&changes), vec![Category::Gpu]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].summary, "Graphics card changed: AMD Radeon RX 9070 XT to NVIDIA GeForce RTX 4070.");

    // Built-in graphics turned off in the BIOS: removed.
    const TWO: &str = "ryzen5-7600-gigabyte-b650-aorus-elite-ax.json";
    let both = profile(TWO);
    let mut v = raw(TWO);
    v["cim"]["gpu"].as_array_mut().unwrap().pop();
    let changes = compare(&both, &profile_of(&v));
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].kind, ChangeKind::Removed);
    assert_eq!(changes[0].summary, "Graphics adapter removed: AMD Radeon(TM) Graphics.");
    // And back on.
    let back = compare(&profile_of(&v), &both);
    assert_eq!(back[0].kind, ChangeKind::Added);
    // No adapter read at all is a failed read, not a removal.
    let mut none = raw(TWO);
    none["cim"]["gpu"] = Value::Null;
    assert!(compare(&both, &profile_of(&none)).is_empty());

    // A driver rename (same PCI ids) is not a new card.
    let mut v = raw(REFERENCE);
    v["cim"]["gpu"][0]["Name"] = "AMD Radeon RX 9070 XT (Pro driver)".into();
    assert!(compare(&old, &profile_of(&v)).is_empty());
}

#[test]
fn an_unknown_side_is_never_reported_as_a_change() {
    let old = profile(REFERENCE);
    let mut v = raw(REFERENCE);
    v["cim"]["bios"] = Value::Null;
    v["cim"]["board"]["Product"] = "To Be Filled By O.E.M.".into();
    v["cim"]["mem"] = Value::Null;
    assert!(compare(&old, &profile_of(&v)).is_empty());
}

// ---------------------------------------------------------------------------
// The saved profile
// ---------------------------------------------------------------------------

fn scratch(tag: &str) -> (crate::util::ScratchDir, PathBuf) {
    let guard = crate::util::scratch_data_dir(tag);
    let path = guard.0.join("hardware-profile.json");
    let _ = std::fs::create_dir_all(&guard.0);
    (guard, path)
}

#[test]
fn first_run_saves_quietly_then_changes_are_reported_once() {
    let (_g, path) = scratch("hwprofile-cycle");
    let reference = profile(REFERENCE);
    let first = check_at(&path, &reference);
    assert!(first.first_run && first.changes.is_empty() && first.problem.is_none(), "{first:?}");
    assert!(path.exists());

    let same = check_at(&path, &reference);
    assert!(!same.first_run && same.changes.is_empty());

    let mut v = raw(REFERENCE);
    v["cim"]["bios"]["SMBIOSBIOSVersion"] = "1.S0".into();
    v["cim"]["bios"]["ReleaseDate"] = "2026-09-20".into();
    let updated = profile_of(&v);
    let r = check_at(&path, &updated);
    assert_eq!(r.categories(), vec![Category::Bios]);
    // Saved: the next start is quiet again.
    assert!(check_at(&path, &updated).changes.is_empty());
}

#[test]
fn a_partly_failed_read_changes_nothing_and_keeps_the_saved_values() {
    let (_g, path) = scratch("hwprofile-partial");
    let reference = profile(REFERENCE);
    check_at(&path, &reference);
    let mut v = raw(REFERENCE);
    v["cim"]["bios"] = Value::Null;
    v["cim"]["mem"] = Value::Null;
    v["cim"]["gpu"] = Value::Null;
    let partial = profile_of(&v);
    assert!(check_at(&path, &partial).changes.is_empty());
    // The saved profile still has the BIOS, memory and graphics: a full read
    // afterwards is quiet.
    assert!(check_at(&path, &reference).changes.is_empty());

    // Nothing identified at all: not compared, not saved.
    let r = check_at(&path, &HardwareProfile::default());
    assert!(r.problem.is_some() && r.changes.is_empty());
    let other = profile("ryzen5-7600-gigabyte-b650-aorus-elite-ax.json");
    assert!(check_at(&path, &other).affects(Category::Board), "the reference profile was still saved");
}

#[test]
fn a_newer_or_damaged_profile_file_is_handled() {
    let (_g, path) = scratch("hwprofile-files");
    let newer = br#"{"version": 99, "profile": {}}"#;
    std::fs::write(&path, newer).unwrap();
    let r = check_at(&path, &profile(REFERENCE));
    assert!(r.problem.as_deref().unwrap().contains("newer Warden"));
    assert_eq!(std::fs::read(&path).unwrap(), newer, "left as it is");

    std::fs::write(&path, b"{ not json").unwrap();
    let r = check_at(&path, &profile(REFERENCE));
    assert!(r.first_run && r.changes.is_empty() && r.problem.is_some());
    assert!(check_at(&path, &profile(REFERENCE)).problem.is_none(), "saved anew");
}

/// Regression (adversarial pass, 0.9.0): a byte-order mark (Notepad adds one)
/// made a newer Warden's profile look damaged, so it was saved over, and made
/// this version's own profile look damaged, so changes since it went unseen.
#[test]
fn a_profile_file_with_a_byte_order_mark_is_read_not_replaced() {
    let (_g, path) = scratch("hwprofile-bom");
    // A newer Warden's file: left exactly as it is.
    let mut newer = b"\xEF\xBB\xBF".to_vec();
    newer.extend_from_slice(br#"{"version": 99, "profile": {}}"#);
    std::fs::write(&path, &newer).unwrap();
    let r = check_at(&path, &profile(REFERENCE));
    assert!(r.problem.as_deref().is_some_and(|p| p.contains("newer Warden")), "{r:?}");
    assert!(!r.first_run, "not treated as damaged");
    assert_eq!(std::fs::read(&path).unwrap(), newer, "a newer Warden's file is never saved over");

    // This version's own file with a mark added: still compared, so a change
    // since it was saved is reported (not "saved anew" as if damaged).
    let _ = std::fs::remove_file(&path);
    check_at(&path, &profile(REFERENCE));
    let mut ours = b"\xEF\xBB\xBF".to_vec();
    ours.extend_from_slice(&std::fs::read(&path).unwrap());
    std::fs::write(&path, &ours).unwrap();
    let mut v = raw(REFERENCE);
    v["cim"]["bios"]["SMBIOSBIOSVersion"] = "1.S0".into();
    let r = check_at(&path, &profile_of(&v));
    assert!(!r.first_run && r.problem.is_none(), "{r:?}");
    assert_eq!(r.categories(), vec![Category::Bios]);
}

#[test]
fn the_profile_file_round_trips_and_holds_no_serial_numbers() {
    let (_g, path) = scratch("hwprofile-roundtrip");
    let reference = profile(REFERENCE);
    check_at(&path, &reference);
    let text = std::fs::read_to_string(&path).unwrap();
    let stored: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(stored["version"], PROFILE_VERSION);
    assert_eq!(stored["profile"]["board"]["chipset"]["certainty"], "inferred");
    let back: HardwareProfile = serde_json::from_value(stored["profile"].clone()).unwrap();
    assert_eq!(back, reference);
    assert!(!text.to_ascii_lowercase().contains("serial"));
}

// ---------------------------------------------------------------------------
// Simulated profiles feed the same structures
// ---------------------------------------------------------------------------

#[test]
fn simulated_profiles_reject_bad_files() {
    assert!(simulate("x", "{ not json").is_err());
    assert!(simulate("x", r#"{"cim": []}"#).is_err());
    let empty = simulate("x", r#"{"cim": {}}"#).unwrap();
    assert!(HardwareProfile::identify(&empty.info, &empty.facts).is_empty());
}

#[test]
fn a_simulated_profile_feeds_the_bios_guide_and_the_facts() {
    let s = load_simulated(&fixture_dir().join(REFERENCE)).unwrap();
    assert_eq!(s.name, REFERENCE);
    assert!(s.facts.cpu.as_ref().is_some_and(|c| c.x3d), "hw facts see the X3D part");
    assert_eq!(s.facts.is_laptop(), Some(false));
    let snap = crate::snapshot::SystemSnapshot {
        facts: s.facts,
        inventory: s.info,
        platform: Default::default(),
        drivers: Default::default(),
        firmware: s.firmware,
        secure_boot: Ok(s.secure_boot),
        new_findings: Vec::new(),
        hardware: Default::default(),
        read_at: std::time::Instant::now(),
    };
    let catalogue = crate::knowledge::catalogue::built_in().unwrap();
    let guide = crate::bios_guide::build(&catalogue, &crate::bios_guide::input(&snap));
    assert_eq!(guide.vendor, Some(crate::knowledge::board::BoardVendor::Msi));
    assert_eq!(guide.platform, Some(crate::bios_guide::Platform::Am5));

    let laptop = load_simulated(&fixture_dir().join("laptop-hp-omen-16-7840hs.json")).unwrap();
    assert_eq!(laptop.facts.is_laptop(), Some(true));
}

#[test]
fn the_test_hardware_switch_needs_a_test_instance() {
    // Unit tests are never a test instance (no WARDEN_TEST_INSTANCE), so the
    // simulated hardware switch is off however the variable is set.
    if !crate::util::test_instance() {
        assert_eq!(crate::util::test_hardware(), None);
    }
    let util = include_str!("../util.rs");
    let at = util.find("pub fn test_hardware()").unwrap();
    assert!(
        util[at..].lines().nth(1).unwrap().contains("if !test_instance() || !cfg!(debug_assertions)"),
        "checked first"
    );
}

/// Read-only: print this PC's identification. `cargo test live_profile -- --ignored --nocapture`
#[test]
#[ignore]
fn live_profile() {
    let (facts, info) = crate::hw::collect_all();
    let p = HardwareProfile::identify(&info, &facts);
    println!("{}", serde_json::to_string_pretty(&p).unwrap());
    println!("placeholders = {:?}\nerrors = {:?}", info.placeholders, info.errors);
}

/// Review B L4: an AMD card without "RX" in its name was labelled built-in
/// graphics, with "built-in graphics share system memory" for its VRAM.
#[test]
fn older_amd_cards_are_not_taken_for_built_in_graphics() {
    const VII: &str = "ryzen7-2700x-asrock-b450-radeon-vii.json";
    let p = profile(VII);
    let g = &p.gpus[0];
    assert_eq!(g.integrated.get(), Some(&false));
    // Named from the PCI id table since 0.9.0 (Vega 20); the id decides either way.
    assert!(g.integrated.source.contains("PCI"), "{}", g.integrated.source);
    assert_eq!(g.vram_bytes.get(), Some(&17_163_091_968));

    let apu = profile("ryzen5-5600g-asrock-b550-apu.json");
    assert_eq!(apu.gpus[0].integrated.get(), Some(&true), "Cezanne by its device id");
    assert!(apu.gpus[0].vram_bytes.source.contains("share system memory"));

    // The device id wins over the name: a renamed APU is still built in.
    let mut v = raw("ryzen5-5600g-asrock-b550-apu.json");
    v["cim"]["gpu"][0]["Name"] = "AMD Radeon RX Vega 7".into();
    assert_eq!(profile_of(&v).gpus[0].integrated.get(), Some(&true));

    // No PCI id reported: the name, as a last resort.
    let by_name = |name: &str| {
        let mut v = raw(VII);
        v["cim"]["gpu"][0]["Name"] = name.into();
        v["cim"]["gpu"][0]["PNPDeviceID"] = Value::Null;
        v["vram"][0][0] = name.into();
        let p = profile_of(&v);
        let g = &p.gpus[0];
        assert!(!g.integrated.source.contains("PCI"), "{name}: {}", g.integrated.source);
        (g.integrated.get().copied(), g.vram_bytes.is_known())
    };
    for card in
        ["AMD Radeon VII", "Radeon R9 390 Series", "AMD Radeon HD 7970", "AMD Radeon Pro WX 7100", "Radeon RX7600"]
    {
        assert_eq!(by_name(card), (Some(false), true), "{card}: a card, with its own memory");
    }
    for apu in ["AMD Radeon(TM) Graphics", "AMD Radeon(TM) Vega 8 Graphics", "AMD Radeon 780M Graphics"] {
        assert_eq!(by_name(apu), (Some(true), false), "{apu}: built in");
    }
    // A name that doesn't say: unknown, and the memory the driver reports is shown.
    assert_eq!(by_name("AMD Radeon Vega Frontier Edition"), (None, true));
}
