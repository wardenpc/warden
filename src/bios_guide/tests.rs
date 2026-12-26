use super::test_build as build;
use super::*;
use crate::hw::{CpuFacts, CpuVendor};

fn cpu(vendor: CpuVendor, model: &str, x3d: bool, ccds: Option<u32>) -> CpuFacts {
    CpuFacts { vendor, model: model.into(), cores: Some(8), threads: Some(16), x3d, ccds, hybrid: None }
}

fn ids<'c>(g: &Guide<'c>) -> Vec<&'c str> {
    g.advice.iter().map(|a| a.setting.id.as_str()).collect()
}

fn get<'a>(g: &'a Guide, id: &str) -> &'a Advice<'a> {
    g.advice.iter().find(|a| a.setting.id == id).unwrap_or_else(|| panic!("{id} missing"))
}

/// The reference PC: MSI PRO B650M-A WIFI, BIOS 1.R0, Ryzen 7 9800X3D, DDR5-6000
/// at 6000, RX 9070 XT, UEFI with Secure Boot on.
fn reference_pc(c: &CpuFacts) -> Input<'_> {
    Input {
        cpu: Some(c),
        board_maker: Some("Micro-Star International Co., Ltd."),
        board_model: Some("PRO B650M-A WIFI (MS-7D77)"),
        bios_version: Some("1.R0"),
        bios_date: Some("2026-04-22"),
        memory: Some((6000, Some(6000))),
        four_ddr5: false,
        gpu: Some(("AMD Radeon RX 9070 XT", crate::knowledge::gpu::lookup(0x1002, 0x7550))),
        firmware: Some(FirmwareType::Uefi),
        secure_boot: Some(true),
        laptop: Some(false),
        vmin_outdated: None,
        system_maker: Some("Micro-Star International Co., Ltd."),
        system_model: Some("MS-7D77"),
        changes: None,
    }
}

#[test]
fn a_processor_without_intels_fix_is_told_to_update_the_bios() {
    let c = cpu(CpuVendor::Intel, "Intel(R) Core(TM) i7-14700K", false, None);
    let old = crate::findings::hardware::vmin_outdated(Some(&c), &Ok(0x11D));
    assert_eq!(old, Some(0x11D));
    let i = Input { board_model: Some("PRO Z790-P WIFI (MS-7E06)"), vmin_outdated: old, ..reference_pc(&c) };
    let g = build(&i);
    let a = get(&g, "bios_update");
    assert_eq!(a.class, Class::Recommended);
    assert!(matches!(&a.status, Status::Suggested(t) if t.contains("0x11d") && t.contains("BitLocker")));
    // Fixed, unread or another processor: the usual "check the maker's page".
    assert_eq!(crate::findings::hardware::vmin_outdated(Some(&c), &Ok(0x12F)), None);
    assert_eq!(crate::findings::hardware::vmin_outdated(Some(&c), &Err("x".into())), None);
    let amd = cpu(CpuVendor::Amd, "AMD Ryzen 7 9800X3D 8-Core Processor", true, Some(1));
    assert_eq!(crate::findings::hardware::vmin_outdated(Some(&amd), &Ok(1)), None);
}

#[test]
fn a_laptop_isnt_told_to_turn_on_a_memory_profile() {
    let c = cpu(CpuVendor::Intel, "13th Gen Intel(R) Core(TM) i5-13420H", false, None);
    let g = build(&Input { laptop: Some(true), memory: Some((5200, Some(5600))), ..reference_pc(&c) });
    assert!(matches!(get(&g, "memory_profile").status, Status::Keep(_)));
}

#[test]
fn the_reference_pc_gets_am5_advice_without_dual_die_settings() {
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 7 9800X3D 8-Core Processor", true, Some(1));
    let g = build(&reference_pc(&c));
    assert_eq!(g.vendor, Some(BoardVendor::Msi));
    assert_eq!(g.platform, Some(Platform::Am5));
    assert!(g.limited.is_none());
    assert_eq!(
        ids(&g),
        ["bios_update", "memory_profile", "rebar", "pbo", "curve_optimizer", "memory_context_restore", "keep_security"]
    );
    assert!(matches!(get(&g, "memory_profile").status, Status::AlreadySet(_)), "EXPO already at 6000");
    assert!(matches!(get(&g, "pbo").status, Status::Suggested(_)));
    assert_eq!(get(&g, "curve_optimizer").class, Class::Advanced);
    assert!(matches!(get(&g, "keep_security").status, Status::AlreadySet(_)));
    let bios = match &get(&g, "bios_update").status {
        Status::Unknown(s) => s.clone(),
        s => panic!("{s:?}"),
    };
    assert!(bios.contains("1.R0") && bios.contains("2026-04-22") && bios.contains("can't check online"));
}

#[test]
fn memory_below_its_rating_is_suggested_and_unknown_rating_is_not_judged() {
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 7 9800X3D 8-Core Processor", true, Some(1));
    let mut i = reference_pc(&c);
    i.memory = Some((4800, Some(6000)));
    assert!(matches!(get(&build(&i), "memory_profile").status, Status::Suggested(_)));
    i.memory = Some((4800, None));
    assert!(matches!(get(&build(&i), "memory_profile").status, Status::Unknown(_)));
    // Overclocked past the rating: not called its rated speed.
    i.memory = Some((6400, Some(6000)));
    let Status::AlreadySet(s) = get(&build(&i), "memory_profile").status.clone() else { panic!("already set") };
    assert_eq!(s, "Your memory runs at 6400 MT/s, faster than its rated 6000 MT/s.");
    i.memory = None;
    assert!(!ids(&build(&i)).contains(&"memory_profile"));
}

#[test]
fn dual_die_x3d_gets_preferred_cores_and_other_ryzen_isnt_promised_pbo_gains() {
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 9 9950X3D 16-Core Processor", true, Some(2));
    assert!(ids(&build(&reference_pc(&c))).contains(&"cppc_preferred"));
    assert!(matches!(get(&build(&reference_pc(&c)), "pbo").status, Status::Unknown(_)), "measured on the 9800X3D only");
    let c7 = cpu(CpuVendor::Amd, "AMD Ryzen 5 7600 6-Core Processor", false, Some(1));
    assert!(matches!(get(&build(&reference_pc(&c7)), "pbo").status, Status::Unknown(_)));
}

#[test]
fn legacy_boot_keeps_rebar_and_unknown_gpus_get_no_rebar_advice() {
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 7 9800X3D 8-Core Processor", true, Some(1));
    let mut i = reference_pc(&c);
    i.firmware = Some(FirmwareType::Bios);
    assert_eq!(get(&build(&i), "rebar").class, Class::LeaveAsIs);
    i.gpu = Some(("Some GPU", None));
    assert!(!ids(&build(&i)).contains(&"rebar"));
}

#[test]
fn secure_boot_off_is_suggested_on_except_in_legacy_mode() {
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 7 9800X3D 8-Core Processor", true, Some(1));
    let mut i = reference_pc(&c);
    i.secure_boot = Some(false);
    let g = build(&i);
    let a = get(&g, "keep_security");
    assert_eq!(a.class, Class::LeaveAsIs);
    assert!(matches!(&a.status, Status::Suggested(s) if s.contains("anti-cheat") && s.contains("recovery key")));
    i.firmware = Some(FirmwareType::Bios);
    let g = build(&i);
    assert!(matches!(&get(&g, "keep_security").status, Status::Keep(s) if s.contains("MBR2GPT")));
}

#[test]
fn the_reference_board_gets_msi_click_bios_5_paths_and_its_own_manual() {
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 7 9800X3D 8-Core Processor", true, Some(1));
    let g = build(&reference_pc(&c));
    let pbo = &get(&g, "pbo").nav;
    assert_eq!(pbo.len(), 1);
    assert!(pbo[0].path.starts_with("OC > Advanced CPU Configuration"), "Click BIOS 5, not the 800 series menus");
    assert!(matches!(&pbo[0].verified, Verified::Documentation { url, .. } if url.ends_with("AMDAM5BIOS.pdf")));
    assert_eq!(get(&g, "rebar").nav.len(), 1);
    assert_eq!(get(&g, "memory_context_restore").nav[0].path, "OC > Memory Context Restore", "Click BIOS 5 guide p.32");
    assert_eq!(g.keys.map(|k| k.vendor), Some(BoardVendor::Msi));
    let b = g.board.expect("PRO B650M-A manual");
    assert!(b.clear_cmos.contains("JBAT1") && b.safe_boot.as_deref().is_some_and(|s| s.contains("JOCFS1")));
}

#[test]
fn paths_follow_the_chipset_series_and_unknown_boards_get_none() {
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 9 9950X3D 16-Core Processor", true, Some(2));
    let mut i = reference_pc(&c);
    i.board_model = Some("MAG X870 TOMAHAWK WIFI (MS-7E51)");
    let g = build(&i);
    assert!(get(&g, "pbo").nav[0].path.starts_with("Overclocking >"), "800 series menus");
    assert!(get(&g, "cppc_preferred").nav.is_empty(), "MSI documents no CPPC path");
    assert_eq!(g.board.map(|b| b.model.as_str()), Some("MAG X870 TOMAHAWK WIFI"));
    assert!(g.keys.is_some_and(|k| k.url.contains("AMDAM5800BIOS")), "800 series keys");
    i.board_maker = Some("ASUSTeK COMPUTER INC.");
    i.board_model = Some("TUF GAMING X870-PLUS WIFI");
    let g = build(&i);
    assert_eq!(get(&g, "cppc_preferred").nav.len(), 1, "ASUS 800 manual");
    i.board_maker = Some("Gigabyte Technology Co., Ltd.");
    i.board_model = Some("X870 AORUS ELITE WIFI7");
    assert!(!get(&build(&i), "pbo").nav.is_empty(), "catalogue v4 has the Gigabyte 800 series manual");
    i.board_maker = Some("Microsoft Corporation");
    i.board_model = Some("Virtual Machine");
    let g = build(&i);
    assert!(g.keys.is_none() && g.board.is_none() && g.advice.iter().all(|a| a.nav.is_empty()));
}

#[test]
fn laptops_and_unknown_boards_are_limited_and_get_no_overclocking() {
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 7 9800X3D 8-Core Processor", true, Some(1));
    let mut i = reference_pc(&c);
    i.laptop = Some(true);
    let g = build(&i);
    assert!(g.limited.as_deref().is_some_and(|s| s.contains("laptop")));
    assert!(!ids(&g).contains(&"pbo") && !ids(&g).contains(&"curve_optimizer"));
    let mut i = reference_pc(&c);
    i.board_maker = Some("Dell Inc.");
    assert!(build(&i).limited.is_some());
}

#[test]
fn intel_generations() {
    assert_eq!(intel_generation("13th Gen Intel(R) Core(TM) i9-13900K"), Some(IntelGen::RaptorLake));
    assert_eq!(intel_generation("Intel(R) Core(TM) i7-14700KF"), Some(IntelGen::RaptorLake));
    assert_eq!(intel_generation("13th Gen Intel(R) Core(TM) i7-13700H"), None, "laptop part");
    assert_eq!(intel_generation("Intel(R) Core(TM) i7-12700K"), None);
    assert_eq!(intel_generation("Intel(R) Core(TM) Ultra 9 285K"), Some(IntelGen::ArrowLake));
    assert_eq!(intel_generation("Intel(R) Core(TM) Ultra 5 225"), Some(IntelGen::ArrowLake));
    assert_eq!(intel_generation("Intel(R) Core(TM) Ultra 7 258V"), None, "Lunar Lake laptop");
    assert_eq!(intel_generation("Intel(R) Core(TM) Ultra 7 155H"), None);
    assert_eq!(ryzen_series("AMD Ryzen 7 9800X3D 8-Core Processor"), Some(9));
    assert_eq!(ryzen_series("AMD Ryzen 5 7600 6-Core Processor"), Some(7));
    assert_eq!(ryzen_series("AMD Ryzen 7 PRO 9745 8-Core Processor"), Some(9));
    assert_eq!(ryzen_series("AMD Ryzen 5 PRO 4650G with Radeon Graphics"), Some(4));
    assert_eq!(ryzen_series("AMD Athlon 3000G"), None);
}

#[test]
fn every_setting_has_text_and_a_source_and_every_path_a_page() {
    let c = super::built_in_catalogue();
    for s in &c.settings {
        for t in [&s.what, &s.benefit, &s.risks, &s.start, &s.leave_default, &s.check] {
            assert!(!t.trim().is_empty(), "{}", s.id);
        }
        assert!(!s.sources.is_empty() && s.sources.iter().all(|u| u.url.starts_with("https://")), "{}", s.id);
    }
    for n in &c.menu_paths {
        let Verified::Documentation { url, page } = &n.verified else { panic!("{}", n.setting) };
        assert!(url.starts_with("https://") && !page.is_empty() && !n.path.is_empty(), "{}", n.setting);
    }
}

#[test]
fn the_9800x3d_measurement_is_shown_as_measured_only_for_that_processor() {
    for model in [
        "AMD Ryzen 9 9950X3D 16-Core Processor",
        "AMD Ryzen 7 9850X3D 8-Core Processor",
        "AMD Ryzen 7 7800X3D 8-Core Processor",
        "AMD Ryzen 7 9700X 8-Core Processor",
    ] {
        let c = cpu(CpuVendor::Amd, model, model.contains("X3D"), Some(1));
        let g = build(&reference_pc(&c));
        match &get(&g, "pbo").status {
            Status::Unknown(s) => assert!(!s.contains("on your processor"), "{model}: {s}"),
            s => panic!("{model}: {s:?}"),
        }
    }
}

#[test]
fn vendor_keys_need_the_vendor_and_the_platform() {
    // An MSI Intel board gets MSI's Intel 800 series keys, never the AM5 ones.
    let c = cpu(CpuVendor::Intel, "Intel(R) Core(TM) Ultra 9 285K", false, None);
    let mut i = reference_pc(&c);
    i.board_model = Some("MPG Z890 CARBON WIFI (MS-7E17)");
    let g = build(&i);
    assert_eq!(g.platform, Some(Platform::Lga1851));
    let k = g.keys.expect("MSI Intel 800 keys");
    assert_eq!((k.vendor, k.platform.as_str()), (BoardVendor::Msi, "lga1851"));
    assert!(k.url.contains("Intel800BIOS"));
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 7 5800X3D 8-Core Processor", true, Some(1));
    let mut i = reference_pc(&c);
    i.board_model = Some("MAG B550 TOMAHAWK (MS-7C91)");
    assert!(build(&i).keys.is_some_and(|k| k.platform == "am4" && k.url.contains("AMDX570BIOS")), "AM4 series guide");
    // A series without a documented guide gets none (ASRock Intel 600).
    let c = cpu(CpuVendor::Intel, "12th Gen Intel(R) Core(TM) i5-12400", false, None);
    let mut i = reference_pc(&c);
    i.board_maker = Some("ASRock");
    i.board_model = Some("B660M Pro RS");
    assert!(build(&i).keys.is_none());
}

#[test]
fn the_board_manual_needs_the_exact_model() {
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 7 9800X3D 8-Core Processor", true, Some(1));
    let mut i = reference_pc(&c);
    for (model, found) in [
        ("PRO B650M-A WIFI (MS-7D77)", true),
        ("PRO B650M-A (MS-7D77)", true),
        ("pro b650m-a wifi", true),
        ("PRO B650M-A II", false),
        ("PRO B650M-P", false),
    ] {
        i.board_model = Some(model);
        assert_eq!(build(&i).board.is_some(), found, "{model}");
    }
}

#[test]
fn a_board_name_that_contradicts_the_processor_gets_no_board_steps() {
    let c = cpu(CpuVendor::Intel, "Intel(R) Core(TM) i9-14900K", false, None);
    let g = build(&reference_pc(&c));
    assert_eq!(g.platform, None);
    assert!(g.board.is_none() && g.keys.is_none() && g.advice.iter().all(|a| a.nav.is_empty()));
    assert!(g.limited.as_deref().is_some_and(|s| s.contains("doesn't fit the processor")));
}

#[test]
fn prebuilts_and_laptops_get_the_makers_entry_key_marked_unverified() {
    let c = cpu(CpuVendor::Intel, "13th Gen Intel(R) Core(TM) i7-13700", false, None);
    let mut i = reference_pc(&c);
    i.board_maker = Some("Dell Inc.");
    i.board_model = Some("0H2N4R");
    i.system_maker = Some("Dell Inc.");
    let g = build(&i);
    let o = g.oem.expect("Dell");
    assert_eq!((o.maker.as_str(), o.verified), ("Dell", OemVerified::Documentation), "from Dell's support pages");
    assert!(g.limited.as_deref().is_some_and(|s| s.contains("Dell")));
    assert!(g.keys.is_none() && g.board.is_none());
    // A retail board never gets a PC maker's keys.
    let c = cpu(CpuVendor::Amd, "AMD Ryzen 7 9800X3D 8-Core Processor", true, Some(1));
    let mut i = reference_pc(&c);
    i.system_maker = Some("HP");
    assert!(build(&i).oem.is_none());
}

#[test]
fn h610_boards_are_told_the_profile_may_be_missing() {
    let c = cpu(CpuVendor::Intel, "12th Gen Intel(R) Core(TM) i5-12400", false, None);
    let mut i = reference_pc(&c);
    i.board_maker = Some("Gigabyte Technology Co., Ltd.");
    i.board_model = Some("H610M S2H DDR4");
    i.memory = Some((2133, Some(3200)));
    let g = build(&i);
    assert!(matches!(&get(&g, "memory_profile").status, Status::Suggested(s) if s.contains("H610")));
}

#[test]
fn intel_200s_boost_is_for_the_listed_k_and_kf_processors_only() {
    let shows = |name: &str| {
        let c = cpu(CpuVendor::Intel, name, false, None);
        let mut i = reference_pc(&c);
        i.board_model = Some("MAG Z890 TOMAHAWK WIFI (MS-7E32)");
        build(&i).advice.iter().any(|a| a.setting.id == "intel_200s_boost")
    };
    // `cpu_model` matches part of the name, so 265K also covers 265KF.
    for listed in
        ["Intel(R) Core(TM) Ultra 9 285K", "Intel(R) Core(TM) Ultra 7 265KF", "Intel(R) Core(TM) Ultra 5 245KF"]
    {
        assert!(shows(listed), "{listed}");
    }
    for unlisted in ["Intel(R) Core(TM) Ultra 5 225", "Intel(R) Core(TM) Ultra 7 265", "Intel(R) Core(TM) Ultra 9 285"]
    {
        assert!(!shows(unlisted), "{unlisted}");
    }
}

#[test]
fn board_change_note_names_prebuilts_naturally() {
    use crate::hw_profile::{Change, ChangeKind};
    let report = ChangeReport {
        changes: vec![Change {
            category: Category::Board,
            kind: ChangeKind::Replaced,
            summary: String::new(),
            meaning: "",
        }],
        ..Default::default()
    };
    let c = cpu(CpuVendor::Intel, "13th Gen Intel(R) Core(TM) i7-13700", false, None);
    let mut i = reference_pc(&c);
    i.changes = Some(&report);
    assert!(build(&i).changes[0].contains("describes the MSI PRO B650M-A WIFI (MS-7D77);"), "{:?}", build(&i).changes);
    i.board_maker = Some("Dell Inc.");
    i.board_model = Some("0H2N4R");
    i.system_maker = Some("Dell Inc.");
    let g = build(&i);
    assert!(g.changes[0].contains("describes your Dell PC (model 0H2N4R);"), "{:?}", g.changes);
    // Unknown maker, not a known PC maker: the company suffix is dropped.
    i.board_maker = Some("Example Technology Co., Ltd.");
    i.board_model = Some("X1");
    i.system_maker = Some("System manufacturer");
    let g = build(&i);
    assert!(g.changes[0].contains("describes the Example Technology X1;"), "{:?}", g.changes);
    assert_eq!(plain_maker("Dell Inc."), "Dell");
    assert_eq!(plain_maker("NZXT, Inc."), "NZXT");
    assert_eq!(plain_maker("Inc."), "Inc");
}

/// The status shown for setting `id` on this processor and board.
fn shown(model: &str, maker: &str, board: &str, id: &str) -> Status {
    let vendor = if model.contains("Intel") { CpuVendor::Intel } else { CpuVendor::Amd };
    let c = cpu(vendor, model, model.contains("X3D"), None);
    let i = Input { board_maker: Some(maker), board_model: Some(board), ..reference_pc(&c) };
    get(&build(&i), id).status.clone()
}

const MSI: &str = "Micro-Star International Co., Ltd.";

#[test]
fn chipsets_without_overclocking_keep_pbo_and_curve_optimizer_as_they_are() {
    use crate::knowledge::chipset::{Support, CHIPSETS};
    let amd = CHIPSETS.iter().filter(|c| c.socket.starts_with("AM"));
    for c in amd {
        let model = if c.socket == "AM5" { "AMD Ryzen 7 9800X3D" } else { "AMD Ryzen 7 5700X" };
        for id in ["pbo", "curve_optimizer"] {
            let keep = matches!(shown(model, MSI, &format!("PRO {}M-A", c.name), id), Status::Keep(_));
            assert_eq!(keep, c.cpu_oc == Support::No, "{} {id}", c.name);
        }
    }
}

#[test]
fn asrock_am5_with_ryzen_9000_updates_the_bios_before_any_pbo() {
    for id in ["pbo", "curve_optimizer", "perf_preset"] {
        for model in ["AMD Ryzen 7 9800X3D", "AMD Ryzen 7 9700X"] {
            let s = shown(model, "ASRock", "X870 Steel Legend WiFi", id);
            assert!(matches!(&s, Status::Keep(t) if t.contains("Install the newest BIOS")), "{model} {id}: {s:?}");
        }
        let s = shown("AMD Ryzen 7 7800X3D", "ASRock", "X870 Steel Legend WiFi", id);
        assert!(matches!(s, Status::Unknown(_)), "Ryzen 7000 {id}: {s:?}");
    }
    assert!(matches!(shown("AMD Ryzen 7 9800X3D", MSI, "PRO B650M-A", "pbo"), Status::Suggested(_)));
}

#[test]
fn asus_800_series_with_a_9800x3d_updates_the_bios_before_any_pbo() {
    const ASUS: &str = "ASUSTeK COMPUTER INC.";
    for id in ["pbo", "curve_optimizer"] {
        let s = shown("AMD Ryzen 7 9800X3D", ASUS, "ROG STRIX X870E-E GAMING WIFI", id);
        assert!(matches!(&s, Status::Keep(t) if t.contains("install the latest BIOS")), "{id}: {s:?}");
        for (model, board) in
            [("AMD Ryzen 7 9700X", "TUF GAMING B850-PLUS WIFI"), ("AMD Ryzen 7 9800X3D", "PRIME B650-PLUS")]
        {
            let s = shown(model, ASUS, board, id);
            assert!(!matches!(&s, Status::Keep(t) if t.contains("ASUS")), "{model} {board} {id}: {s:?}");
        }
    }
}

#[test]
fn every_ryzen_5000_x3d_keeps_pbo_and_curve_optimizer_as_they_are() {
    for model in ["5800X3D", "5700X3D", "5600X3D", "5500X3D"] {
        for id in ["pbo", "curve_optimizer"] {
            let s = shown(&format!("AMD Ryzen 7 {model} 8-Core Processor"), MSI, "MAG B550 TOMAHAWK", id);
            assert!(matches!(&s, Status::Keep(t) if t.contains("may not offer it")), "{model} {id}: {s:?}");
        }
    }
}

#[test]
fn curve_optimizer_is_not_suggested_before_ryzen_5000() {
    for model in ["AMD Ryzen 7 1700X", "AMD Ryzen 7 2700X", "AMD Ryzen 5 3600", "AMD Ryzen 5 4500"] {
        let s = shown(model, MSI, "MAG B550 TOMAHAWK", "curve_optimizer");
        assert!(matches!(&s, Status::Keep(t) if t.contains("may not offer it")), "{model}: {s:?}");
    }
    assert!(matches!(shown("AMD Ryzen 5 5600X", MSI, "MAG B550 TOMAHAWK", "curve_optimizer"), Status::Unknown(_)));
}

#[test]
fn rebar_is_suggested_only_with_a_processor_known_to_support_it() {
    let rebar = |model: &str, board: &str, gpu: (u16, u16)| {
        let c = cpu(CpuVendor::Amd, model, false, None);
        let chip = crate::knowledge::gpu::lookup(gpu.0, gpu.1);
        assert!(chip.is_some());
        let i = Input { board_model: Some(board), gpu: Some(("card", chip)), ..reference_pc(&c) };
        get(&build(&i), "rebar").status.clone()
    };
    let (radeon, geforce, arc) = ((0x1002, 0x7550), (0x10DE, 0x2786), (0x8086, 0xE20B));
    for gpu in [radeon, geforce, arc] {
        for (model, board) in [
            ("AMD Ryzen 7 2700X", "B450 TOMAHAWK MAX"),
            ("AMD Ryzen 5 3400G with Radeon Vega Graphics", "B450 TOMAHAWK MAX"),
            ("AMD Ryzen 7 9700X", "Some Board"),
        ] {
            let s = rebar(model, board, gpu);
            assert!(matches!(&s, Status::Unknown(t) if t.contains("processor and BIOS")), "{model}: {s:?}");
        }
        assert!(matches!(rebar("AMD Ryzen 5 5600X", "MAG B550 TOMAHAWK", gpu), Status::Suggested(_)));
    }
    // AMD and Intel list Ryzen 3000; NVIDIA lists Ryzen 5000 only.
    assert!(matches!(rebar("AMD Ryzen 5 3600", "MAG B550 TOMAHAWK", radeon), Status::Suggested(_)));
    assert!(matches!(rebar("AMD Ryzen 5 3600", "MAG B550 TOMAHAWK", geforce), Status::Unknown(_)));
}

#[test]
fn intel_microcode_advice_is_for_the_affected_processors_only() {
    for (maker, board) in [("ASUSTeK COMPUTER INC.", "PRIME B760M-A"), (MSI, "PRO B760M-A")] {
        for model in [
            "i3-13100F",
            "i5-13400F",
            "i5-13500",
            "i5-13600",
            "i5-14400",
            "i5-14600T",
            "i5-13600K",
            "i5-14600KF",
            "i7-13700",
            "i7-14700KF",
            "i9-13900K",
            "i9-14900",
        ] {
            let name = format!("Intel(R) Core(TM) {model}");
            let Status::Suggested(s) = shown(&name, maker, board, "intel_default") else { panic!("{model}") };
            assert!(s.contains("Intel Default Settings"), "{model}: {s}");
            assert_eq!(s.contains("0x12F"), crate::findings::hardware::vmin_affected(&name), "{model}: {s}");
        }
    }
}
