use super::*;
use crate::audit::{GameDvrValues, GameModeValues};
use crate::hw::{CpuVendor, PowerFacts};
use crate::probe::gaming::PsReadings;

const OTHER_PLAN: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";

fn healthy() -> GamingReadings {
    GamingReadings {
        game_mode: Ok(GameModeValues::default()),
        game_dvr: Ok(GameDvrValues::default()),
        historical_capture: Ok(None),
        plan: Ok(PlanReading { guid: BALANCED_PLAN.into(), name: Some("Balanced".into()), min_cores_ac: Some(10) }),
        power_mode: Ok(PowerMode::Balanced),
        indexer_backoff_policy: Ok(None),
        ps: PsReadings {
            vcache_service: Ok(ServiceState::Running),
            game_bar: Ok(Some("7.326.11042.0".into())),
            defender: Ok(DefenderPrefs {
                running_mode: "Normal".into(),
                antivirus_enabled: Some(true),
                scan_only_if_idle: Some(true),
                scan_avg_cpu_load: Some(50),
                real_time: Some(true),
                other_antivirus: Some(Vec::new()),
            }),
            mem_compression: Ok(true),
            memory_integrity: Ok(false),
            store_package: Ok(true),
            gaming_services_package: Ok(true),
            gaming_services: Ok(vec![
                ("GamingServices", Some("Automatic".into())),
                ("GamingServicesNet", Some("Automatic".into())),
            ]),
        },
        shader_caches: Ok(vec![]),
    }
}

fn failed() -> GamingReadings {
    let e = || Err::<(), String>("access denied".into());
    GamingReadings {
        game_mode: e().map(|_| GameModeValues::default()),
        game_dvr: e().map(|_| GameDvrValues::default()),
        historical_capture: e().map(|_| None),
        plan: e().map(|_| PlanReading::default()),
        power_mode: e().map(|_| PowerMode::Balanced),
        indexer_backoff_policy: e().map(|_| None),
        ps: PsReadings {
            vcache_service: e().map(|_| ServiceState::Running),
            game_bar: e().map(|_| None),
            defender: e().map(|_| DefenderPrefs::default()),
            mem_compression: e().map(|_| true),
            memory_integrity: e().map(|_| false),
            store_package: e().map(|_| true),
            gaming_services_package: e().map(|_| true),
            gaming_services: e().map(|_| vec![]),
        },
        shader_caches: e().map(|_| vec![]),
    }
}

fn cpu(model: &str, ccds: Option<u32>) -> CpuFacts {
    let vendor = if model.contains("Intel") { CpuVendor::Intel } else { CpuVendor::Amd };
    CpuFacts {
        vendor,
        model: model.into(),
        cores: Some(16),
        threads: Some(32),
        x3d: model.contains("X3D"),
        ccds,
        hybrid: None,
    }
}

fn facts(model: &str, ccds: Option<u32>) -> HwFacts {
    HwFacts {
        cpu: Some(cpu(model, ccds)),
        windows_build: Some(26100),
        power: PowerFacts { battery_present: Some(false), on_ac: Some(true), battery_saver: Some(false) },
        ..Default::default()
    }
}

fn x3d() -> HwFacts {
    facts("AMD Ryzen 9 9950X3D 16-Core Processor", Some(2))
}

fn find<'a>(out: &'a [Finding], key: &str) -> Option<&'a Finding> {
    out.iter().find(|f| f.key == format!("game:{key}"))
}

fn audit(g: &GamingReadings) -> Finding {
    find(&evaluate(g, &x3d()), "x3d_audit").expect("audit on a dual-CCD X3D").clone()
}

// --- C1 --------------------------------------------------------------------

#[test]
fn x3d_audit_only_on_dual_ccd_x3d() {
    let g = healthy();
    assert!(find(&evaluate(&g, &facts("AMD Ryzen 7 9800X3D 8-Core Processor", Some(1))), "x3d_audit").is_none());
    assert!(find(&evaluate(&g, &facts("AMD Ryzen 9 9950X 16-Core Processor", Some(2))), "x3d_audit").is_none());
    assert!(find(&evaluate(&g, &facts("AMD Ryzen 9 9950X3D 16-Core Processor", None)), "x3d_audit").is_none());
    let f = audit(&g);
    assert_eq!(f.severity, Severity::Healthy);
    assert_eq!(f.origin, Origin::GamingSetup);
    assert!(f.found.starts_with("Ryzen 9 9950X3D:"), "{}", f.found);
    assert!(f.evidence.iter().all(|e| e.starts_with("OK:")), "{:?}", f.evidence);
    assert_eq!(f.todo, None);
}

#[test]
fn x3d_audit_problems() {
    let mut g = healthy();
    g.ps.vcache_service = Ok(ServiceState::NotRunning("Stopped".into()));
    let f = audit(&g);
    assert_eq!(f.severity, Severity::NeedsAttention);
    assert!(f.evidence.iter().any(|e| e.starts_with("Problem: BIOS preferred-cores") && e.contains("likely")));
    assert!(f.todo.as_deref().unwrap().contains("CPPC Dynamic Preferred Cores"));

    let mut g = healthy();
    g.ps.vcache_service = Ok(ServiceState::NotInstalled);
    let f = audit(&g);
    assert_eq!(f.severity, Severity::NeedsAttention);
    assert!(f.evidence.iter().any(|e| e.starts_with("Not read: BIOS")), "no CPPC claim without the driver");
    assert!(f.found.contains("1 of AMD's requirements"), "{}", f.found);

    let mut g = healthy();
    g.game_mode = Ok(GameModeValues { auto_game_mode: Some(0), allow_auto_game_mode: None });
    g.ps.game_bar = Ok(None);
    g.plan.as_mut().unwrap().min_cores_ac = Some(100);
    let f = audit(&g);
    assert_eq!(f.severity, Severity::NeedsAttention);
    assert!(f.found.contains("3 of AMD's requirements") && f.found.ends_with("are not met."), "{}", f.found);
    let todo = f.todo.unwrap();
    assert!(todo.contains("Game Mode") && todo.contains("Xbox Game Bar") && todo.contains("core parking"));
}

#[test]
fn x3d_audit_plan_and_capture_cautions() {
    let mut g = healthy();
    g.plan = Ok(PlanReading { guid: OTHER_PLAN.into(), name: Some("High performance".into()), min_cores_ac: Some(10) });
    let f = audit(&g);
    assert_eq!(f.severity, Severity::PotentialImprovement);
    assert!(f.evidence.iter().any(|e| e.starts_with("Check: Power plan: \"High performance\"")));

    let mut g = healthy();
    g.game_dvr = Ok(GameDvrValues { gamedvr_enabled: Some(0), app_capture: None });
    let f = audit(&g);
    assert_eq!(f.severity, Severity::Informational, "capture off is a caution only");
    assert!(f.evidence.iter().any(|e| e.starts_with("Note:") && e.contains("hasn't been verified")));
}

#[test]
fn x3d_audit_unknown_paths() {
    let mut g = healthy();
    let mut dvr = healthy();
    dvr.game_dvr = Err("access denied".into());
    assert_eq!(audit(&dvr).severity, Severity::UnableToVerify, "unreadable Game DVR is not \"all in place\"");
    g.ps.game_bar = Err("PowerShell failed".into());
    let f = audit(&g);
    assert_eq!(f.severity, Severity::UnableToVerify);
    assert_eq!(f.confidence, None);
    // A note doesn't hide that something wasn't read.
    let mut g2 = healthy();
    g2.ps.vcache_service = Err("access denied".into());
    g2.game_dvr = Ok(GameDvrValues { gamedvr_enabled: Some(0), app_capture: None });
    let f = audit(&g2);
    assert_eq!(f.severity, Severity::UnableToVerify);
    assert!(f.found.contains("couldn't be read"), "{}", f.found);
    // No word that the driver is in place when it wasn't read.
    g2.plan =
        Ok(PlanReading { guid: OTHER_PLAN.into(), name: Some("High performance".into()), min_cores_ac: Some(10) });
    let f = audit(&g2);
    assert_eq!(f.severity, Severity::PotentialImprovement);
    assert!(!f.found.contains("in place") && f.found.contains("couldn't be read"), "{}", f.found);
    // A real problem still shows when something else couldn't be read.
    g.plan.as_mut().unwrap().min_cores_ac = Some(100);
    assert_eq!(audit(&g).severity, Severity::NeedsAttention);
    let f = audit(&failed());
    assert_eq!(f.severity, Severity::UnableToVerify);
    assert!(f.evidence.iter().all(|e| e.starts_with("Not read:")), "{:?}", f.evidence);
}

// --- C4 --------------------------------------------------------------------

#[test]
fn background_recording_states() {
    let f = |g: &GamingReadings| find(&evaluate(g, &x3d()), "background_recording").unwrap().clone();
    let mut g = healthy();
    assert_eq!(f(&g).severity, Severity::Healthy);
    g.historical_capture = Ok(Some(0));
    assert_eq!(f(&g).severity, Severity::Healthy);
    g.historical_capture = Ok(Some(1));
    let on = f(&g);
    assert_eq!(on.severity, Severity::PotentialImprovement);
    assert_eq!(on.confidence.unwrap().0, Confidence::Likely);
    assert!(on.todo.unwrap().contains("Settings > Gaming > Captures"));
    assert_eq!(on.fix, Some(Fix::Tweak("game_dvr_off")), "reaches the switch that turns it off");
    // Judged like the switch (HistoricalCaptureEnabled only): with capture
    // turned off as a whole it still reads as set, because the switch is
    // offered then too. 0.8.0 said Healthy here while Tweaks said Not applied.
    g.game_dvr = Ok(GameDvrValues { gamedvr_enabled: None, app_capture: Some(0) });
    let both = f(&g);
    assert_eq!(both.severity, Severity::PotentialImprovement);
    assert_eq!(crate::tweaks::background_recording_status(Some(1)), crate::tweaks::Status::NotApplied);
    for v in [None, Some(0), Some(1), Some(7)] {
        g.historical_capture = Ok(v);
        let flagged = f(&g).severity == Severity::PotentialImprovement;
        let offered = crate::tweaks::background_recording_status(v) == crate::tweaks::Status::NotApplied;
        assert_eq!(flagged, offered, "{v:?}: Diagnostics and Tweaks agree");
    }
    g.historical_capture = Ok(Some(7));
    assert_eq!(f(&g).severity, Severity::UnableToVerify);
    g.historical_capture = Err("denied".into());
    assert_eq!(f(&g).severity, Severity::UnableToVerify);
}

// --- C5 --------------------------------------------------------------------

#[test]
fn power_mode_on_balanced_windows_11_only() {
    let fs = x3d();
    let mut g = healthy();
    let f = find(&evaluate(&g, &fs), "power_mode").unwrap().clone();
    assert_eq!(f.severity, Severity::Informational);
    assert!(f.todo.unwrap().contains("Best performance"));
    g.power_mode = Ok(PowerMode::MaxPerformance);
    let f = find(&evaluate(&g, &fs), "power_mode").unwrap().clone();
    assert_eq!((f.found.as_str(), f.todo), ("Power mode is Best performance.", None));
    g.power_mode = Err("timeout".into());
    assert_eq!(find(&evaluate(&g, &fs), "power_mode").unwrap().severity, Severity::UnableToVerify);
    // Not Balanced, Windows 10, on battery, plan unknown: nothing said.
    let mut g = healthy();
    g.plan.as_mut().unwrap().guid = OTHER_PLAN.into();
    assert!(find(&evaluate(&g, &fs), "power_mode").is_none());
    let g = healthy();
    let mut w10 = x3d();
    w10.windows_build = Some(19045);
    assert!(find(&evaluate(&g, &w10), "power_mode").is_none());
    let mut battery = x3d();
    battery.power.on_ac = Some(false);
    assert!(find(&evaluate(&g, &battery), "power_mode").is_none());
    assert!(find(&evaluate(&failed(), &fs), "power_mode").is_none());
}

#[test]
fn store_missing_is_information_only() {
    let with = |r: Result<bool, String>| {
        let mut g = healthy();
        g.ps.store_package = r;
        find(&evaluate(&g, &x3d()), "store_missing").cloned()
    };
    assert!(with(Ok(true)).is_none(), "installed");
    assert!(with(Err("Access denied".into())).is_none(), "unreadable: quiet, never a false alarm");
    let f = with(Ok(false)).expect("not installed");
    assert_eq!(f.severity, Severity::Informational);
    assert!(f.why.contains("LTSC") && f.why.contains("never removes the Store"));
    assert!(f.todo.unwrap().contains("doesn't change it") && f.fix.is_none(), "explains, never fixes");
    assert_eq!(f.link, Some(STORE_MISSING_PAGE));
}

#[test]
fn gaming_services_flagged_only_when_half_present() {
    type Svcs = Result<Vec<(&'static str, Option<String>)>, String>;
    let svcs = |a: Option<&str>, b: Option<&str>| -> Svcs {
        Ok(vec![("GamingServices", a.map(String::from)), ("GamingServicesNet", b.map(String::from))])
    };
    let with = |pkg: Result<bool, String>, s: Svcs| {
        let mut g = healthy();
        g.ps.gaming_services_package = pkg;
        g.ps.gaming_services = s;
        let out = evaluate(&g, &x3d());
        let hits: Vec<Finding> = out.into_iter().filter(|f| f.key.starts_with("game:gaming_services")).collect();
        assert!(hits.len() <= 1, "one card at most");
        hits.into_iter().next()
    };
    let auto = Some("Automatic");
    // Present and working, or absent altogether (normal without the Xbox app).
    assert!(with(Ok(true), svcs(auto, auto)).is_none());
    assert!(with(Ok(true), svcs(Some("Manual"), auto)).is_none(), "Manual isn't broken");
    assert!(with(Ok(false), svcs(None, None)).is_none(), "absent is normal");
    // Unreadable: quiet.
    assert!(with(Err("x".into()), svcs(None, None)).is_none());
    assert!(with(Err("x".into()), svcs(Some("Disabled"), None)).is_none());
    assert!(with(Ok(true), Err("RPC unavailable".into())).is_none());
    assert!(with(Ok(false), Err("RPC unavailable".into())).is_none());
    // Package present, a service disabled or missing.
    let f = with(Ok(true), svcs(Some("Disabled"), auto)).expect("disabled service");
    assert_eq!(f.key, "game:gaming_services_broken");
    assert_eq!(f.severity, Severity::NeedsAttention);
    assert!(f.found.contains("GamingServices service is set to Disabled"), "{}", f.found);
    assert!(f.evidence[0].contains("GamingServicesNet Automatic"));
    assert!(f.fix.is_none() && f.todo.unwrap().contains("Xbox app"));
    let f = with(Ok(true), svcs(None, Some("Disabled"))).unwrap();
    assert!(f.found.contains("GamingServices service isn't installed") && f.found.contains("GamingServicesNet"));
    let f = with(Ok(true), svcs(None, None)).unwrap();
    assert!(f.found.contains("GamingServices and GamingServicesNet services aren't installed"), "{}", f.found);
    // Services present, package missing for this account.
    let f = with(Ok(false), svcs(auto, None)).expect("leftover services");
    assert_eq!(f.key, "game:gaming_services_leftover");
    assert_eq!(f.severity, Severity::Informational);
    assert!(f.why.contains("another account"));
    assert_eq!(f.link, Some(GAMING_SERVICES_KB));
}

#[test]
fn no_antivirus_flagged_only_when_defender_is_in_charge_and_off() {
    let with = |rtp: Option<bool>, mode: &str, others: Option<Vec<String>>| {
        let mut g = healthy();
        if let Ok(d) = g.ps.defender.as_mut() {
            d.real_time = rtp;
            d.running_mode = mode.into();
            d.other_antivirus = others;
        }
        find(&evaluate(&g, &x3d()), "antivirus_off").cloned()
    };
    assert!(with(Some(true), "Normal", Some(vec![])).is_none(), "protection on");
    let f = with(Some(false), "Normal", Some(vec![])).expect("Defender in charge, real-time off, nothing else");
    assert_eq!(f.severity, Severity::NeedsAttention);
    assert!(f.todo.unwrap().contains("Real-time protection") && f.fix.is_none(), "explains, never changes Defender");
    assert!(with(Some(false), "Normal", Some(vec!["Norton 360".into()])).is_none(), "another antivirus listed");
    assert!(with(Some(false), "Passive Mode", Some(vec![])).is_none(), "passive: another product is in charge");
    assert!(with(Some(false), "Normal", None).is_none(), "Security Center unreadable: quiet");
    assert!(with(None, "Normal", Some(vec![])).is_none(), "real-time state unknown: quiet");
    let mut g = healthy();
    g.ps.defender = Err("Invalid class".into());
    assert!(find(&evaluate(&g, &x3d()), "antivirus_off").is_none());
}

#[test]
fn memory_integrity_is_information_only() {
    let mut g = healthy();
    let facts = x3d();
    let all = evaluate(&g, &facts);
    let off = find(&all, "memory_integrity").unwrap();
    assert_eq!(off.severity, Severity::Informational);
    assert!(off.found.contains("isn't running"));
    assert!(off.why.contains("VAN: RESTRICTION 5"), "off: the anti-cheat consequence is named");
    assert_eq!(off.link, Some("https://support.riotgames.com/riot/penalties/error-van-restriction-5"));
    assert!(off.fix.is_none() && off.todo.is_none(), "never offers to change it");
    g.ps.memory_integrity = Ok(true);
    let all = evaluate(&g, &facts);
    let on = find(&all, "memory_integrity").unwrap();
    assert_eq!(on.severity, Severity::Informational);
    assert!(on.found.contains("is running"));
    assert!(on.fix.is_none() && on.todo.is_none(), "never offers to turn it off");
    assert!(on.why.contains("ComputerBase") && on.why.contains("October 2026"));
    g.ps.memory_integrity = Err("Invalid namespace".into());
    assert!(find(&evaluate(&g, &facts), "memory_integrity").is_none(), "not readable: not reported");
}

#[test]
fn battery_saver_is_reported_as_a_state() {
    let g = healthy();
    let mut facts = x3d();
    assert!(find(&evaluate(&g, &facts), "battery_saver").is_none(), "off");
    facts.power.battery_saver = None;
    assert!(find(&evaluate(&g, &facts), "battery_saver").is_none(), "unknown isn't reported");
    facts.power.battery_saver = Some(true);
    let all = evaluate(&g, &facts);
    let f = find(&all, "battery_saver").unwrap();
    assert_eq!(f.severity, Severity::PotentialImprovement);
    assert!(f.found.contains("plugged in"), "{}", f.found);
    assert!(!f.why.contains('%'), "a state, not a percentage");
    facts.power.on_ac = Some(false);
    assert!(!find(&evaluate(&g, &facts), "battery_saver").unwrap().found.contains("plugged in"));
}

// --- C6 --------------------------------------------------------------------

#[test]
fn core_ultra_200s_names() {
    for yes in [
        "Intel(R) Core(TM) Ultra 9 285K",
        "Intel(R) Core(TM) Ultra 7 265KF",
        "Intel(R) Core(TM) Ultra 5 245",
        "Intel(R) Core(TM) Ultra 9 285T",
    ] {
        assert!(core_ultra_200s(yes), "{yes}");
    }
    for no in [
        "Intel(R) Core(TM) Ultra 7 155H",
        "Intel(R) Core(TM) Ultra 9 275HX",
        "Intel(R) Core(TM) Ultra 7 258V",
        "Intel(R) Core(TM) i9-14900K",
        "AMD Ryzen 9 9950X3D 16-Core Processor",
    ] {
        assert!(!core_ultra_200s(no), "{no}");
    }
}

#[test]
fn arrow_lake_needs_24h2() {
    let g = healthy();
    let mut fs = facts("Intel(R) Core(TM) Ultra 9 285K", None);
    assert!(find(&evaluate(&g, &fs), "arrow_lake").is_none(), "24H2: nothing claimed");
    fs.windows_build = Some(22631);
    let f = find(&evaluate(&g, &fs), "arrow_lake").unwrap().clone();
    assert_eq!(f.severity, Severity::PotentialImprovement);
    assert!(f.found.contains("22631"));
    fs.windows_build = None;
    assert_eq!(find(&evaluate(&g, &fs), "arrow_lake").unwrap().severity, Severity::UnableToVerify);
    let mut other = facts("Intel(R) Core(TM) i9-14900K", None);
    other.windows_build = Some(19045);
    assert!(find(&evaluate(&g, &other), "arrow_lake").is_none());
}

// --- C9 --------------------------------------------------------------------

#[test]
fn defender_scan_flags() {
    let f = |g: &GamingReadings| find(&evaluate(g, &x3d()), "defender_scans").cloned();
    let mut g = healthy();
    assert_eq!(f(&g).unwrap().severity, Severity::Healthy);
    let prefs = |g: &mut GamingReadings| g.ps.defender.as_mut().unwrap().clone();
    let mut d = prefs(&mut g);
    d.scan_only_if_idle = Some(false);
    g.ps.defender = Ok(d.clone());
    let x = f(&g).unwrap();
    assert_eq!(x.severity, Severity::PotentialImprovement);
    assert!(x.todo.as_deref().unwrap().contains("-ScanOnlyIfIdleEnabled $true"));
    for (load, flagged) in [(0, true), (5, false), (50, false), (51, true), (100, true)] {
        d.scan_only_if_idle = Some(true);
        d.scan_avg_cpu_load = Some(load);
        g.ps.defender = Ok(d.clone());
        assert_eq!(f(&g).unwrap().severity == Severity::PotentialImprovement, flagged, "load {load}");
    }
    // Another antivirus in charge: not judged.
    d.running_mode = "Passive Mode".into();
    g.ps.defender = Ok(d.clone());
    assert!(f(&g).is_none());
    // Unknown activity or values: unable to verify.
    d.running_mode = String::new();
    d.antivirus_enabled = None;
    g.ps.defender = Ok(d.clone());
    assert_eq!(f(&g).unwrap().severity, Severity::UnableToVerify);
    d.running_mode = "Normal".into();
    d.scan_avg_cpu_load = None;
    g.ps.defender = Ok(d);
    assert_eq!(f(&g).unwrap().severity, Severity::UnableToVerify);
    g.ps.defender = Err("Invalid class".into());
    assert_eq!(f(&g).unwrap().severity, Severity::UnableToVerify);
}

// --- C10 -------------------------------------------------------------------

#[test]
fn indexer_backoff_policy() {
    let f = |v: Result<Option<u32>, String>| {
        let mut g = healthy();
        g.indexer_backoff_policy = v;
        find(&evaluate(&g, &x3d()), "indexer_backoff").unwrap().severity
    };
    assert_eq!(f(Ok(None)), Severity::Healthy);
    assert_eq!(f(Ok(Some(0))), Severity::Healthy);
    assert_eq!(f(Ok(Some(1))), Severity::PotentialImprovement);
    assert_eq!(f(Ok(Some(3))), Severity::UnableToVerify);
    assert_eq!(f(Err("denied".into())), Severity::UnableToVerify);
}

// --- C14 -------------------------------------------------------------------

#[test]
fn memory_compression_states() {
    let f = |m: Result<bool, String>| {
        let mut g = healthy();
        g.ps.mem_compression = m;
        find(&evaluate(&g, &x3d()), "memory_compression").unwrap().clone()
    };
    let on = f(Ok(true));
    assert_eq!((on.severity, on.confidence.unwrap().0), (Severity::Healthy, Confidence::Confirmed));
    let off = f(Ok(false));
    assert_eq!(off.severity, Severity::Informational, "restoring the default is offered as information only");
    assert!(off.todo.unwrap().contains("Enable-MMAgent"));
    // A real read error keeps the generic "couldn't read" card.
    let failed = f(Err("x".into()));
    assert_eq!(failed.severity, Severity::UnableToVerify);
    assert!(failed.found.contains("couldn't read"));
    // Not elevated: an honest "not checked" note, not a malfunction.
    let unelevated = f(Err(crate::probe::gaming::MC_NEEDS_ADMIN.into()));
    assert_eq!(unelevated.severity, Severity::Informational);
    assert!(unelevated.found.starts_with("Not checked"), "{}", unelevated.found);
    assert!(unelevated.why.contains("administrator") && !unelevated.found.contains("couldn't read"));
    assert!(unelevated.confidence.is_none());
    assert!(unelevated.todo.unwrap().contains("Get-MMAgent"));
}

// --- C12 -------------------------------------------------------------------

#[test]
fn shader_cache_sizes() {
    let mut g = healthy();
    assert!(find(&evaluate(&g, &x3d()), "shader_caches").is_none(), "no cache folders: nothing to say");
    g.shader_caches = Ok(vec![
        CacheDir { label: "DirectX (Windows)", rel: "D3DSCache", bytes: Ok(1536 << 20), partial: false },
        CacheDir { label: "AMD DirectX", rel: r"AMD\DxCache", bytes: Ok(300 << 20), partial: true },
    ]);
    let f = find(&evaluate(&g, &x3d()), "shader_caches").unwrap().clone();
    assert_eq!(f.severity, Severity::Informational);
    assert!(
        f.found.contains("DirectX (Windows) 1.5 GB") && f.found.contains("AMD DirectX at least 300 MB"),
        "{}",
        f.found
    );
    assert_eq!(f.confidence.unwrap().0, Confidence::Likely, "a lower bound is not confirmed");
    g.shader_caches = Ok(vec![
        CacheDir { label: "DirectX (Windows)", rel: "D3DSCache", bytes: Ok(10 << 20), partial: false },
        CacheDir {
            label: "NVIDIA DirectX",
            rel: r"NVIDIA\DXCache",
            bytes: Err("Access is denied.".into()),
            partial: false,
        },
    ]);
    let f = find(&evaluate(&g, &x3d()), "shader_caches").unwrap().clone();
    assert!(f.found.contains("NVIDIA DirectX couldn't be read"), "{}", f.found);
    assert_eq!(f.confidence.unwrap().0, Confidence::Likely);
    g.shader_caches = Ok(vec![CacheDir {
        label: "AMD DirectX",
        rel: r"AMD\DxCache",
        bytes: Err("Access is denied.".into()),
        partial: false,
    }]);
    assert_eq!(find(&evaluate(&g, &x3d()), "shader_caches").unwrap().severity, Severity::UnableToVerify);
    let all_ok = vec![CacheDir { label: "DirectX (Windows)", rel: "D3DSCache", bytes: Ok(1), partial: false }];
    g.shader_caches = Ok(all_ok);
    assert_eq!(find(&evaluate(&g, &x3d()), "shader_caches").unwrap().confidence.unwrap().0, Confidence::Confirmed);
    g.shader_caches = Err("LOCALAPPDATA isn't set".into());
    assert_eq!(find(&evaluate(&g, &x3d()), "shader_caches").unwrap().severity, Severity::UnableToVerify);
}

// --- Evidence rules --------------------------------------------------------

#[test]
fn nothing_read_claims_no_problem_and_nothing_healthy() {
    let fs = x3d();
    let out = evaluate(&failed(), &fs);
    assert!(!out.is_empty());
    for f in &out {
        assert_eq!(f.severity, Severity::UnableToVerify, "{}", f.key);
        assert!(f.confidence.is_none(), "{}", f.key);
        assert!(f.key.starts_with("game:"));
    }
}

#[test]
fn a_healthy_pc_has_nothing_to_act_on() {
    let out = evaluate(&healthy(), &x3d());
    for f in &out {
        assert!(matches!(f.severity, Severity::Healthy | Severity::Informational), "{} {:?}", f.key, f.severity);
        assert!(f.fix.is_none(), "{}: read-only", f.key);
    }
}

#[test]
fn reads_this_pc() {
    let mut fs = crate::hw::collect_all().0;
    fs.windows_build = fs.windows_build.or(Some(26100));
    for f in evaluate(&crate::probe::gaming::read(), &fs) {
        println!("{} [{:?}] {}: {} {:?}", f.key, f.severity, f.title, f.found, f.evidence);
    }
}
