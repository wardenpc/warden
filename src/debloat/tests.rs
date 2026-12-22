use super::probe::{is_virtual_printer, parse};
use super::*;

fn item(id: &str) -> &'static Item {
    CATALOGUE.iter().find(|i| i.id == id).unwrap_or_else(|| panic!("{id}"))
}

fn svc(name: &str, start: StartType, running: bool) -> Svc {
    Svc { name: name.into(), start, running }
}

fn state() -> State {
    State {
        apps: Some(Ok(vec!["Microsoft.BingNews".into(), "Microsoft.ScreenSketch".into()])),
        services: Some(Ok(vec![
            svc("MapsBroker", StartType::AutomaticDelayed, false),
            svc("Spooler", StartType::Automatic, true),
            svc("wisvc", StartType::Manual, false),
            svc("lfsvc", StartType::Manual, true),
            svc("WalletService", StartType::Disabled, false),
        ])),
        real_printers: Some(Ok(vec![])),
        policies: vec![],
        edition: Some("Professional".into()),
        windows_build: Some(26100),
        changed_by_warden: vec![],
    }
}

#[test]
fn installed_apps_are_offered_and_missing_ones_dont_apply() {
    let s = state();
    assert_eq!(assess(item("app_news"), &s), Offer::Available);
    assert!(matches!(assess(item("app_weather"), &s), Offer::NotApplicable(_)), "absent is not something Warden did");
}

#[test]
fn on_demand_services_that_arent_running_gain_nothing() {
    let s = state();
    assert!(matches!(assess(item("svc_insider"), &s), Offer::NothingToGain(_)), "Manual and stopped: placebo");
    assert_eq!(assess(item("svc_geolocation"), &s), Offer::Available, "running");
    assert!(matches!(assess(item("svc_wallet"), &s), Offer::Done(_)));
    assert!(matches!(assess(item("svc_fax"), &s), Offer::NotApplicable(_)), "not installed");
    assert_eq!(assess(item("svc_maps"), &s), Offer::Available, "automatic by default");
}

#[test]
fn maps_set_to_manual_or_disabled_is_done() {
    let mut s = state();
    s.services = Some(Ok(vec![svc("MapsBroker", StartType::Manual, false)]));
    assert!(matches!(assess(item("svc_maps"), &s), Offer::Done(_)));
    s.services = Some(Ok(vec![svc("MapsBroker", StartType::Disabled, false)]));
    assert!(matches!(assess(item("svc_maps"), &s), Offer::Done(_)));
}

#[test]
fn the_spooler_stays_when_a_real_printer_exists_or_printers_are_unknown() {
    let mut s = state();
    assert_eq!(assess(item("svc_spooler"), &s), Offer::Available);
    s.real_printers = Some(Ok(vec!["HP LaserJet".into()]));
    assert!(matches!(assess(item("svc_spooler"), &s), Offer::NotApplicable(m) if m.contains("HP LaserJet")));
    s.real_printers = Some(Err("x".into()));
    assert!(matches!(assess(item("svc_spooler"), &s), Offer::Unknown(_)));
}

#[test]
fn widgets_policy_needs_pro_and_is_done_when_set() {
    let mut s = state();
    assert_eq!(assess(item("policy_widgets"), &s), Offer::Available);
    s.policies = vec![(r"SOFTWARE\Policies\Microsoft\Dsh".into(), "AllowNewsAndInterests".into(), Some(0))];
    assert!(matches!(assess(item("policy_widgets"), &s), Offer::Done(_)));
    s.policies.clear();
    s.edition = Some("Core".into());
    assert!(matches!(assess(item("policy_widgets"), &s), Offer::NotApplicable(m) if m.contains("Settings")));
    s.edition = None;
    assert!(matches!(assess(item("policy_widgets"), &s), Offer::NotApplicable(_)), "unknown edition: not offered");
    s.edition = Some("Professional".into());
    for old in [Some(19045), None] {
        s.windows_build = old;
        assert!(matches!(assess(item("policy_widgets"), &s), Offer::NotApplicable(m) if m.contains("Windows 11")));
    }
}

#[test]
fn read_failures_are_unknown_never_available() {
    let s = State {
        apps: Some(Err("e".into())),
        services: Some(Err("e".into())),
        real_printers: Some(Err("e".into())),
        ..State::default()
    };
    for i in CATALOGUE.iter().filter(|i| !matches!(i.kind, Kind::Policy { .. })) {
        assert!(matches!(assess(i, &s), Offer::Unknown(_)), "{}", i.id);
    }
    for i in CATALOGUE {
        assert_ne!(assess(i, &State::default()), Offer::Available, "{}: nothing read yet", i.id);
    }
}

#[test]
fn the_probe_output_is_parsed_per_part() {
    let out = r#"{"apps":["Microsoft.BingNews"],"appsErr":null,"svc":{"n":"MapsBroker","s":2,"r":false,"d":1},"svcErr":null,"prn":[{"Name":"Microsoft Print to PDF","PortName":"PORTPROMPT:","DriverName":"Microsoft Print To PDF"},{"Name":"Brother HL","PortName":"USB001","DriverName":"Brother HL-L2350DW"}],"prnErr":null}"#;
    let s = parse(out);
    assert_eq!(s.apps, Some(Ok(vec!["Microsoft.BingNews".to_string()])));
    assert_eq!(s.services, Some(Ok(vec![svc("MapsBroker", StartType::AutomaticDelayed, false)])));
    assert_eq!(s.real_printers, Some(Ok(vec!["Brother HL".to_string()])));
    let s = parse(r#"{"apps":null,"appsErr":"Access denied","svc":[],"svcErr":null,"prn":[],"prnErr":null}"#);
    assert!(matches!(s.apps, Some(Err(e)) if e.contains("Access denied")));
    assert_eq!(s.services, Some(Ok(vec![])));
    assert!(matches!(parse("garbage").services, Some(Err(_))));
}

#[test]
fn virtual_printers_are_recognised_and_unknown_ones_count_as_real() {
    assert!(is_virtual_printer("Microsoft Print to PDF", "PORTPROMPT:", "Microsoft Print To PDF"));
    assert!(is_virtual_printer("OneNote (Desktop)", "nul:", "Send to Microsoft OneNote 16 Driver"));
    assert!(is_virtual_printer("Fax", "SHRFAX:", "Microsoft Shared Fax Driver"));
    assert!(!is_virtual_printer("Canon MG3600", "WSD-1234", "Canon MG3600 series"));
    assert!(!is_virtual_printer("Label printer", "nul:", "Zebra ZD420"), "a real driver on a null port stays real");
}

#[test]
fn the_catalogue_is_complete_and_never_touches_protected_components() {
    let mut ids = std::collections::HashSet::new();
    for i in CATALOGUE {
        assert!(ids.insert(i.id), "duplicate {}", i.id);
        for t in [i.what, i.loses, i.benefit, i.restore] {
            assert!(!t.trim().is_empty(), "{}", i.id);
        }
        assert!(!i.sources.is_empty() && i.sources.iter().all(|u| u.starts_with("https://")), "{}", i.id);
        let ident = match i.kind {
            Kind::App { package, .. } => package.to_string(),
            Kind::Service { names, .. } => names.join(","),
            Kind::Policy { path, name, .. } => format!("{path}\\{name}"),
        };
        let lower = ident.to_ascii_lowercase();
        for never in [
            "store",
            "xbox",
            "gaming",
            "desktopappinstaller",
            "windefend",
            "wuauserv",
            "bits",
            "diagtrack",
            "sysmain",
            "wsearch",
            "bthserv",
            "sharedaccess",
            "vgc",
            "easyanticheat",
            "beservice",
            "audiosrv",
            "mpssvc",
            "edge",
        ] {
            assert!(!lower.contains(never), "{} touches {never}", i.id);
        }
        assert_eq!(i.needs_admin, !matches!(i.kind, Kind::App { .. }), "{}", i.id);
        assert!(!NEVER_OFFERED.iter().any(|p| p.eq_ignore_ascii_case(&ident)), "{} is never offered", i.id);
    }
}

#[test]
fn the_never_offered_list_covers_the_research_verdicts() {
    for p in [
        "Microsoft.Windows.DevHome",
        "Microsoft.BingSearch",
        "MicrosoftWindows.Client.WebExperience",
        "Microsoft.StartExperiencesApp",
        "Microsoft.WidgetsPlatformRuntime",
        "MicrosoftWindows.CrossDevice",
        "Microsoft.Edge.GameAssist",
        "Microsoft.MicrosoftEdge.Stable",
        "Microsoft.WindowsStore",
        "Microsoft.GamingApp",
        "Microsoft.XboxGamingOverlay",
        "Microsoft.XboxIdentityProvider",
        "Microsoft.DesktopAppInstaller",
        // Don't-offer apps (A9-A18).
        "Microsoft.WindowsSoundRecorder",
        "Microsoft.PowerAutomateDesktop",
        "Microsoft.WindowsMaps",
        "Microsoft.MSPaint",
        "Microsoft.Microsoft3DViewer",
        "Microsoft.MixedReality.Portal",
        "Microsoft.Office.OneNote",
        "Microsoft.ZuneVideo",
        "Microsoft.People",
        "Microsoft.Getstarted",
        "Microsoft.Windows.Photos",
        "Microsoft.Paint",
        "Microsoft.WindowsNotepad",
        "Microsoft.WindowsCalculator",
        "Microsoft.WindowsCamera",
        "Microsoft.ZuneMusic",
        "Microsoft.WindowsTerminal",
        "Microsoft.WindowsAlarms",
    ] {
        assert!(NEVER_OFFERED.contains(&p), "{p}");
    }
    assert!(NEVER_OFFERED.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')));
}

#[test]
fn every_item_has_an_offer_condition_that_fits_its_kind_and_a_way_back() {
    for i in CATALOGUE {
        match i.kind {
            Kind::App { store_id, .. } => {
                assert!(
                    matches!(i.gate, Gate::Present | Gate::HomeEdition),
                    "{}: apps are offered when installed",
                    i.id
                );
                match store_id {
                    Some(id) => {
                        assert!(id.len() >= 12 && id.chars().all(|c| c.is_ascii_alphanumeric()), "{}: {id}", i.id);
                        assert!(i.restore.contains("Microsoft Store"), "{}: says how to reinstall", i.id);
                    }
                    None => {
                        assert_eq!(i.restore, RETIRED, "{}", i.id);
                        assert!(i.loses.contains("can't be reinstalled"), "{}: says so up front", i.id);
                    }
                }
                assert_eq!(reinstallable(i), store_id.is_some(), "{}", i.id);
            }
            Kind::Service { .. } => {
                assert!(matches!(i.gate, Gate::Present | Gate::AutoOrRunning | Gate::NoRealPrinter), "{}", i.id);
                assert!(i.restore.starts_with("Exact"), "{}", i.id);
            }
            Kind::Policy { .. } => {
                assert_eq!(i.gate, Gate::ProEdition, "{}", i.id);
                assert!(i.restore.starts_with("Exact"), "{}", i.id);
            }
        }
    }
    // Removing an app deletes its local data, and the shared text says so.
    assert!(APP_RESTORE.contains("only on this PC is deleted"));
    for id in ["app_stickynotes", "app_mail"] {
        assert!(item(id).loses.contains("only on this PC are deleted"), "{id}");
    }
}

#[test]
fn the_08_apps_are_offered_only_when_installed() {
    let ids = [
        "app_m365copilot",
        "app_cortana",
        "app_skype",
        "app_quickassist",
        "app_stickynotes",
        "app_todo",
        "app_family",
        "app_mail",
    ];
    let mut s = state();
    s.edition = Some("Core".into());
    for id in ids {
        assert!(matches!(assess(item(id), &s), Offer::NotApplicable(_)), "{id}: not installed");
    }
    s.apps = Some(Ok(ids
        .iter()
        .map(|id| match item(id).kind {
            Kind::App { package, .. } => package.to_ascii_lowercase(),
            _ => unreachable!(),
        })
        .collect()));
    for id in ids {
        assert_eq!(assess(item(id), &s), Offer::Available, "{id}: installed (case-insensitive match)");
    }
}

#[test]
fn family_safety_is_offered_on_home_only() {
    let mut s = state();
    s.apps = Some(Ok(vec!["MicrosoftCorporationII.MicrosoftFamily".into()]));
    for home in ["Core", "CoreSingleLanguage", "CoreN", "CoreCountrySpecific"] {
        s.edition = Some(home.into());
        assert_eq!(assess(item("app_family"), &s), Offer::Available, "{home}");
    }
    for other in [Some("Professional"), Some("Enterprise"), None] {
        s.edition = other.map(Into::into);
        assert!(matches!(assess(item("app_family"), &s), Offer::NotApplicable(m) if m.contains("Home")), "{other:?}");
    }
    // Other apps don't depend on the edition.
    s.apps = Some(Ok(vec!["Microsoft.Todos".into()]));
    assert_eq!(assess(item("app_todo"), &s), Offer::Available);
}

#[test]
fn retired_apps_have_no_store_page_and_say_so_in_history() {
    for id in ["app_cortana", "app_skype"] {
        let i = item(id);
        assert!(matches!(i.kind, Kind::App { store_id: None, .. }) && !reinstallable(i), "{id}");
    }
    assert!(reinstallable(item("app_mail")), "Mail and Calendar still has a Store page");
    assert!(history_note(None).contains("can't be reinstalled") && !history_note(None).contains("Microsoft Store"));
    assert!(history_note(Some("9WZDNCRFHVFW")).contains("Microsoft Store"));
}

#[test]
fn warden_changed_items_are_listed_for_restore_whatever_they_read_now() {
    let mut s = state();
    s.changed_by_warden = vec!["svc_maps".into()];
    assert_eq!(assess(item("svc_maps"), &s), Offer::ChangedByWarden);
    // A restored item is assessed normally again.
    s.changed_by_warden.clear();
    assert_eq!(assess(item("svc_maps"), &s), Offer::Available);
}

#[test]
fn only_services_and_the_policy_reach_the_tweak_engine() {
    for i in CATALOGUE {
        let engine = tweak_info(i.id);
        match i.kind {
            Kind::App { .. } => {
                assert!(engine.is_none() && reg_values(i.id).is_none(), "{}: apps never go through the helper", i.id)
            }
            _ => {
                let ti = engine.unwrap_or_else(|| panic!("{} missing from the engine", i.id));
                assert!(ti.needs_admin && ti.name == i.name, "{}", i.id);
                assert!(crate::tweaks::is_known(i.id), "{}: the helper must accept it", i.id);
                // Machine-independent: a service that isn't installed here (Fax
                // in Windows Sandbox, for one) is refused, and counts as
                // touching a user hive so nothing could write it (fails closed).
                match reg_values(i.id) {
                    Some(Ok(_)) => {
                        assert!(!crate::tweaks::touches_user_hive(i.id), "{}: HKLM only, never a user hive", i.id)
                    }
                    Some(Err(e)) => {
                        assert!(e.contains("isn't installed"), "{}: {e}", i.id);
                        assert!(crate::tweaks::touches_user_hive(i.id), "{}: a refused item fails closed", i.id);
                    }
                    None => panic!("{}: no registry values", i.id),
                }
            }
        }
    }
    assert!(tweak_info("app_news").is_none() && !crate::tweaks::is_known("not_a_thing"));
    // Debloat items never appear in the Tweaks list.
    assert!(crate::tweaks::all().iter().all(|t| !t.id.starts_with("svc_") && !t.id.starts_with("policy_")));
}

#[test]
fn the_policy_writes_exactly_microsofts_documented_value() {
    let v = reg_values("policy_widgets").unwrap().unwrap();
    assert_eq!(v, vec![(r"SOFTWARE\Policies\Microsoft\Dsh".to_string(), "AllowNewsAndInterests", 0)]);
}

#[test]
fn service_start_values_match_the_service_manager() {
    assert_eq!(start_value(StartType::Manual), 3);
    assert_eq!(start_value(StartType::Disabled), 4);
    assert_eq!(start_value(StartType::Automatic), 2);
}

/// End-to-end app removal against a real package. Removes an app for the
/// account that runs it, so it is ignored by default and run only inside
/// Windows Sandbox (`tests/sandbox/debloat.ps1`):
/// `warden-tests.exe debloat::tests::remove_app_e2e --exact --ignored --nocapture`
#[test]
#[ignore]
fn remove_app_e2e() {
    let before = super::probe::read();
    let apps = match &before.apps {
        Some(Ok(a)) => a.clone(),
        other => panic!("installed apps unreadable: {other:?}"),
    };
    println!("catalogue apps installed for this account: {}", apps.len());
    let Some(app) = CATALOGUE
        .iter()
        .find(|i| matches!(i.kind, Kind::App { package, .. } if apps.iter().any(|a| a.eq_ignore_ascii_case(package))))
    else {
        println!("E2E SKIP: no catalogue app is installed for this account");
        return;
    };
    println!("removing: {} ({})", app.name, app.id);
    assert_eq!(assess(app, &before), Offer::Available, "an installed catalogue app is offered");

    // A service or the policy is refused here: those go through the helper.
    assert!(remove_app("svc_maps").is_err(), "remove_app refuses non-apps");
    assert!(remove_app("not_a_thing").is_err());

    remove_app(app.id).unwrap_or_else(|e| panic!("removal failed: {e}"));
    let after = super::probe::read();
    let still = matches!(&after.apps, Some(Ok(a)) if matches!(app.kind, Kind::App { package, .. } if a.iter().any(|x| x.eq_ignore_ascii_case(package))));
    assert!(!still, "the package is gone for this account");
    assert_ne!(assess(app, &after), Offer::Available, "no longer offered");
    println!("after removal the page shows: {:?}", assess(app, &after));

    // A second removal is refused and says why.
    let again = remove_app(app.id).expect_err("second removal refused");
    println!("second removal: {again}");

    // History records it, as not restorable by Warden, pointing to the Store.
    let h = crate::history::list();
    let e = h.iter().find(|e| e.target_id == app.id).expect("History entry for the removal");
    assert!(!e.restorable, "Warden can't restore an app removal");
    let want = if reinstallable(app) { "Microsoft Store" } else { "can't be reinstalled" };
    assert!(e.note.as_deref().unwrap_or("").contains(want), "History says how to get it back: {:?}", e.note);
    println!("E2E PASS: removed {} for this account; History: {:?}", app.name, e.note);
}

/// End-to-end Widgets policy through the tweak engine: apply, read HKLM,
/// restore, read HKLM. Writes HKLM, so ignored by default and run only inside
/// Windows Sandbox, elevated (`tests/sandbox/debloat.ps1`).
#[test]
#[ignore]
fn widgets_policy_e2e() {
    use crate::tweaks::{self, Status};
    use winreg::enums::HKEY_LOCAL_MACHINE;
    let read = || {
        winreg::RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey(r"SOFTWARE\Policies\Microsoft\Dsh")
            .and_then(|k| k.get_value::<u32, _>("AllowNewsAndInterests"))
            .ok()
    };
    let before = read();
    println!(
        "before: {before:?}, status {:?}, backup {}",
        tweaks::status("policy_widgets"),
        tweaks::has_backup("policy_widgets")
    );
    if before == Some(0) {
        println!("E2E SKIP: the policy is already set on this PC");
        return;
    }
    tweaks::apply("policy_widgets").unwrap_or_else(|e| panic!("apply: {e}"));
    assert_eq!(read(), Some(0), "AllowNewsAndInterests = 0 written to HKLM");
    assert_eq!(tweaks::status("policy_widgets"), Status::Applied);
    assert!(tweaks::has_backup("policy_widgets"), "original recorded before the write");
    let s = super::probe::read();
    assert_eq!(assess(item("policy_widgets"), &s), Offer::ChangedByWarden, "the page offers Restore");

    tweaks::revert("policy_widgets").unwrap_or_else(|e| panic!("revert: {e}"));
    assert_eq!(read(), before, "the policy value is exactly as before");
    assert!(!tweaks::has_backup("policy_widgets"), "backup consumed by the restore");
    let s = super::probe::read();
    assert_ne!(assess(item("policy_widgets"), &s), Offer::ChangedByWarden);
    println!("E2E PASS: Widgets policy applied (0), verified, restored to {before:?}");
}

#[test]
fn package_names_are_checked_before_reaching_powershell() {
    for bad in ["", "x'; Remove-Item C:\\ -Recurse; '", "a b", "Microsoft.*", "pkg$env:x"] {
        assert!(remove_package(bad).is_err(), "{bad:?}");
    }
}

/// The removal path against a real package: `tests/sandbox/debloat.ps1`
/// registers a throwaway package `Warden.SandboxTestApp` first (Sandbox ships
/// none of the catalogue apps). Same function `remove_app` uses.
#[test]
#[ignore]
fn remove_package_e2e() {
    const PKG: &str = "Warden.SandboxTestApp";
    let present = crate::util::powershell_timeout(
        &format!("@(Get-AppxPackage -Name '{PKG}').Count"),
        std::time::Duration::from_secs(60),
    )
    .unwrap_or_default();
    if present.trim() != "1" {
        println!("E2E SKIP: {PKG} isn't registered ({})", present.trim());
        return;
    }
    assert_eq!(remove_package(PKG), Ok(Removal::Removed), "removed and checked gone");
    assert_eq!(remove_package(PKG), Ok(Removal::Absent), "a second removal finds nothing");
    println!("E2E PASS: {PKG} removed for this account and verified absent");
}

#[test]
fn every_app_names_its_package_family() {
    // `<Name>_<publisher id>`: the 13-character id is derived from the
    // publisher's certificate name (8wekyb3d8bbwe is Microsoft's).
    for i in CATALOGUE {
        if let Kind::App { package, family, .. } = i.kind {
            let (name, publisher) = family.split_once('_').unwrap_or_else(|| panic!("{}: {family}", i.id));
            assert_eq!(name, package, "{}", i.id);
            assert!(
                publisher.len() == 13 && publisher.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
                "{}",
                i.id
            );
        }
    }
}
