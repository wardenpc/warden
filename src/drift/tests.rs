use super::*;

fn env(build: u32, ubr: u32, dv: &str) -> Env {
    Env {
        build: Some(build),
        ubr: Some(ubr),
        display_version: Some(dv.into()),
        gpus: Some(vec![drv("NVIDIA GeForce RTX 4070", "0000", "32.0.15.6614")]),
        nics: Some(vec![drv("Intel(R) Ethernet Controller I226-V", "0001", "2.1.4.3")]),
    }
}

fn drv(name: &str, key: &str, version: &str) -> Driver {
    Driver {
        name: name.into(),
        key: key.into(),
        version: Some(version.into()),
        date: Some("5-14-2025".into()),
        inf: Some("oem12.inf".into()),
    }
}

fn obs(list: &[(&str, Status)]) -> Vec<(String, Status)> {
    list.iter().map(|(i, s)| (i.to_string(), *s)).collect()
}

fn prev(e: Env) -> Prev {
    Prev { env: e, ..Default::default() }
}

// ---------------------------------------------------------------------------
// Causes
// ---------------------------------------------------------------------------

#[test]
fn a_new_display_version_is_a_feature_update() {
    let c = windows_change(&env(26100, 4349, "24H2"), &env(26200, 1000, "25H2"));
    assert_eq!(c, Some(Cause::FeatureUpdate { from: Some("24H2".into()), to: Some("25H2".into()) }));
    assert_eq!(c.unwrap().short(), "after the 25H2 feature update");
}

#[test]
fn a_new_build_with_the_same_display_version_names_the_builds() {
    let c = windows_change(&env(26100, 4349, "24H2"), &env(26120, 10, "24H2")).unwrap();
    assert_eq!(c, Cause::FeatureUpdate { from: Some("26100.4349".into()), to: Some("26120.10".into()) });
    assert_eq!(c.short(), "after a Windows feature update", "a build number is never called a version");
}

#[test]
fn only_the_revision_changing_is_a_cumulative_update() {
    let c = windows_change(&env(26100, 4061, "24H2"), &env(26100, 4349, "24H2")).unwrap();
    assert_eq!(c, Cause::CumulativeUpdate { from: "26100.4061".into(), to: "26100.4349".into() });
    assert_eq!(c.short(), "after a cumulative update");
}

#[test]
fn nothing_changed_and_unknown_fields_are_not_updates() {
    let a = env(26100, 4349, "24H2");
    assert_eq!(windows_change(&a, &a), None);
    // A Defender definition update (KB2267602) changes none of these.
    let unread = Env { build: None, ubr: None, display_version: None, ..a.clone() };
    assert_eq!(windows_change(&a, &unread), None);
    assert_eq!(windows_change(&unread, &a), None);
    // Case and spaces don't make a change.
    let mut b = a.clone();
    b.display_version = Some(" 24h2 ".into());
    assert_eq!(windows_change(&a, &b), None);
}

#[test]
fn driver_changes_are_new_versions_dates_packages_and_moves() {
    let old = vec![drv("Intel I226-V", "0001", "2.1.4.3"), drv("Realtek Wi-Fi", "0002", "6001.1")];
    let same = old.clone();
    assert!(driver_changes(Some(&old), Some(&same)).is_empty());

    let mut v = old.clone();
    v[0].version = Some("2.1.5.7".into());
    assert_eq!(driver_changes(Some(&old), Some(&v)), vec!["Intel I226-V".to_string()]);

    let mut d = old.clone();
    d[1].date = Some("1-1-2026".into());
    assert_eq!(driver_changes(Some(&old), Some(&d)), vec!["Realtek Wi-Fi".to_string()]);

    let mut p = old.clone();
    p[0].inf = Some("oem99.inf".into());
    assert_eq!(driver_changes(Some(&old), Some(&p)), vec!["Intel I226-V".to_string()]);

    // Reinstalled to a new driver key: same version, still a change.
    let mut moved = old.clone();
    moved[0].key = "0007".into();
    assert_eq!(driver_changes(Some(&old), Some(&moved)), vec!["Intel I226-V".to_string()]);

    // The driver renamed the device.
    let mut named = old.clone();
    named[1].name = "Realtek Wi-Fi 7".into();
    assert_eq!(driver_changes(Some(&old), Some(&named)), vec!["Realtek Wi-Fi 7".to_string()]);
    assert!(new_devices(Some(&old), Some(&moved)).is_empty() && new_devices(Some(&old), Some(&named)).is_empty());

    // A new device (a dock) had no driver updated; nor did a removed one.
    let mut added = old.clone();
    added.push(drv("USB Ethernet", "0009", "1.0"));
    assert!(driver_changes(Some(&old), Some(&added)).is_empty());
    assert_eq!(new_devices(Some(&old), Some(&added)), vec!["USB Ethernet".to_string()]);
    // A second adapter of the same name is new too.
    let mut twin = old.clone();
    twin.push(drv("Intel I226-V", "0009", "2.1.4.3"));
    assert!(driver_changes(Some(&old), Some(&twin)).is_empty());
    assert_eq!(new_devices(Some(&old), Some(&twin)), vec!["Intel I226-V".to_string()]);
    assert!(new_devices(None, Some(&old)).is_empty() && new_devices(Some(&old), None).is_empty());
    assert!(driver_changes(Some(&old), Some(&old[..1])).is_empty());

    // Not read on either side: no comparison.
    assert!(driver_changes(None, Some(&old)).is_empty());
    assert!(driver_changes(Some(&old), None).is_empty());
}

#[test]
fn network_settings_blame_the_network_driver_first() {
    let old = env(26100, 4061, "24H2");
    let mut new = env(26100, 4349, "24H2");
    new.nics.as_mut().unwrap()[0].version = Some("2.1.5.7".into());
    let c = cause_for(Relevance::Network, Some(&old), &new);
    assert_eq!(c, Cause::NetworkDriver { adapters: vec!["Intel(R) Ethernet Controller I226-V".into()] });
    assert_eq!(c.short(), "after a network driver update");
    // Another setting on the same PC: the Windows update.
    assert_eq!(cause_for(Relevance::Other, Some(&old), &new).short(), "after a cumulative update");
    // A graphics setting isn't blamed on the network driver.
    assert_eq!(cause_for(Relevance::Graphics, Some(&old), &new).short(), "after a cumulative update");
}

#[test]
fn graphics_scheduling_blames_the_graphics_driver() {
    let old = env(26100, 4349, "24H2");
    let mut new = old.clone();
    new.gpus.as_mut().unwrap()[0].version = Some("32.0.15.7000".into());
    assert_eq!(
        cause_for(Relevance::Graphics, Some(&old), &new),
        Cause::GraphicsDriver { adapters: vec!["NVIDIA GeForce RTX 4070".into()] }
    );
    assert_eq!(relevance("hags"), Relevance::Graphics);
    assert_eq!(relevance("nic_eee_off"), Relevance::Network);
    assert_eq!(relevance("nagle_off"), Relevance::Network);
    assert_eq!(relevance("game_mode"), Relevance::Other);
}

/// Wi-Fi power saving is a power plan value: a network driver install can't
/// have reset it, also when 0.9.0 saved that as the cause.
#[test]
fn wifi_power_saving_never_blames_the_network_driver() {
    let id = crate::corrections::WIFI_POWER;
    let old = env(26100, 4349, "24H2");
    let mut new = old.clone();
    new.nics.as_mut().unwrap()[0].version = Some("99.0".into());
    let observed = [(id.to_string(), Status::NotApplied), ("nic_eee_off".to_string(), Status::NotApplied)];
    let mut p = Prev { env: old, ..Default::default() };
    let (r, _) = evaluate(Some(&p), &new, &observed, 9);
    assert_eq!(r.items[0].cause, Cause::Outside);
    assert!(!r.items[0].cause.sentence().contains("the same"), "a driver did change");
    assert!(matches!(r.items[1].cause, Cause::NetworkDriver { .. }), "an adapter setting still names it");
    p.drifted.insert(id.into(), Seen { since: 5, cause: r.items[1].cause.clone() });
    let (r, keep) = evaluate(Some(&p), &new, &observed, 9);
    assert_eq!((&r.items[0].cause, r.items[0].since), (&Cause::Outside, 5));
    assert_eq!(keep.drifted[id].cause, Cause::Outside);
}

#[test]
fn a_new_device_is_named_as_new() {
    let old = env(26100, 4349, "24H2");
    let mut new = old.clone();
    new.nics.as_mut().unwrap().push(drv("Dock Ethernet", "0009", "1.0"));
    assert_eq!(cause_for(Relevance::Network, Some(&old), &new), Cause::Outside);
    assert_eq!(env_lines(&old, &new), ["New network adapter since Warden's last start: Dock Ethernet."]);
    // A new card's driver install can reset graphics scheduling.
    new.gpus.as_mut().unwrap().push(drv("Intel(R) Arc(TM) B580", "0001", "32.0.101.1"));
    let c = cause_for(Relevance::Graphics, Some(&old), &new);
    assert_eq!(c, Cause::GraphicsDriver { adapters: vec!["Intel(R) Arc(TM) B580".into()] });
    assert!(!c.sentence().contains("reinstalled"));
}

#[test]
fn nothing_seen_changing_is_outside_warden_and_no_baseline_is_unknown() {
    let e = env(26100, 4349, "24H2");
    assert_eq!(cause_for(Relevance::Network, Some(&e), &e), Cause::Outside);
    assert_eq!(cause_for(Relevance::Other, None, &e), Cause::Unknown);
}

#[test]
fn every_cause_reads_as_likely_or_says_it_cant_tell() {
    let causes = [
        Cause::FeatureUpdate { from: Some("24H2".into()), to: Some("25H2".into()) },
        Cause::FeatureUpdate { from: None, to: None },
        Cause::CumulativeUpdate { from: "26100.1".into(), to: "26100.2".into() },
        Cause::NetworkDriver { adapters: vec!["X".into()] },
        Cause::GraphicsDriver { adapters: vec!["Y".into()] },
        Cause::Outside,
        Cause::Unknown,
    ];
    for c in causes {
        let s = c.sentence();
        assert!(s.starts_with("Likely") || s.contains("likely") || s.contains("can't tell"), "{s}");
        assert!(s.ends_with('.'), "{s}");
        assert!(!c.short().is_empty());
    }
}

// ---------------------------------------------------------------------------
// The comparison
// ---------------------------------------------------------------------------

#[test]
fn first_check_lists_drift_with_an_unknown_cause() {
    let e = env(26100, 4349, "24H2");
    let (r, keep) = evaluate(
        None,
        &e,
        &obs(&[("game_mode", Status::Applied), ("hags", Status::WindowsDefault), ("nagle_off", Status::Partial)]),
        100,
    );
    assert!(r.first_check);
    assert_eq!(r.holding, 1);
    assert_eq!(r.items.len(), 2);
    assert!(r.items.iter().all(|d| d.cause == Cause::Unknown && d.since == 100));
    assert!(r.items.iter().any(|d| d.id == "nagle_off" && d.partial));
    assert!(r.items.iter().any(|d| d.id == "hags" && !d.partial));
    assert_eq!(keep.env, e);
    assert_eq!(keep.drifted.len(), 2);
}

#[test]
fn a_change_found_after_an_update_is_blamed_on_it_and_remembered() {
    let before = env(26100, 4061, "24H2");
    let after = env(26100, 4349, "24H2");
    let (r, keep) = evaluate(Some(&prev(before)), &after, &obs(&[("game_mode", Status::NotApplied)]), 200);
    assert!(!r.first_check);
    assert_eq!(r.items[0].cause.short(), "after a cumulative update");
    assert_eq!(r.since_last, vec!["Windows was updated since Warden's last start: build 26100.4061 to 26100.4349."]);

    // Next start, nothing new: the cause and date found earlier stay.
    let (r2, keep2) = evaluate(Some(&keep), &after, &obs(&[("game_mode", Status::NotApplied)]), 300);
    assert_eq!(r2.items[0].cause.short(), "after a cumulative update");
    assert_eq!(r2.items[0].since, 200);
    assert!(r2.since_last.is_empty());

    // Re-applied: no longer listed, and forgotten.
    let (r3, keep3) = evaluate(Some(&keep2), &after, &obs(&[("game_mode", Status::Applied)]), 400);
    assert!(r3.items.is_empty());
    assert_eq!(r3.holding, 1);
    assert!(keep3.drifted.is_empty());
}

#[test]
fn unreadable_changes_are_not_judged_but_keep_their_cause() {
    let e = env(26100, 4349, "24H2");
    let mut p = prev(e.clone());
    p.drifted.insert("power_plan".into(), Seen { since: 5, cause: Cause::Outside });
    let (r, keep) =
        evaluate(Some(&p), &e, &obs(&[("power_plan", Status::Unknown), ("nic_eee_off", Status::Unsupported)]), 9);
    assert!(r.items.is_empty());
    assert_eq!(r.holding, 0);
    assert_eq!(r.unreadable, vec!["power_plan".to_string()]);
    assert_eq!(keep.drifted.get("power_plan"), Some(&Seen { since: 5, cause: Cause::Outside }));
}

#[test]
fn a_failed_read_keeps_the_earlier_baseline() {
    let before = env(26100, 4061, "24H2");
    let unread = Env::default();
    let (r, keep) = evaluate(Some(&prev(before.clone())), &unread, &obs(&[]), 1);
    assert!(r.since_last.is_empty(), "nothing read is never a change");
    assert_eq!(keep.env, before);
}

// ---------------------------------------------------------------------------
// The state file
// ---------------------------------------------------------------------------

#[test]
fn older_partial_and_newer_files_are_read_as_far_as_possible() {
    // Fields this version doesn't know, and a cause a newer Warden added.
    let newer = br#"{"version": 9, "env": {"build": 26100, "ubr": 1, "future": true},
        "drifted": {"a": {"since": 3, "cause": {"kind": "outside"}},
                    "b": {"since": 4, "cause": {"kind": "something_new"}}},
        "extra": 1}"#;
    let (p, is_newer) = parse(newer).unwrap();
    assert!(is_newer);
    assert_eq!(p.env.build, Some(26100));
    assert_eq!(p.env.nics, None);
    assert_eq!(p.drifted.len(), 1, "an unreadable entry is dropped and worked out again");

    // An older or partial file: no drift map, no drivers.
    let (p, is_newer) = parse(br#"{"version": 1, "env": {"display_version": "23H2"}}"#).unwrap();
    assert!(!is_newer);
    assert_eq!(p.env.display_version.as_deref(), Some("23H2"));
    assert!(p.drifted.is_empty());

    // No version, env of the wrong shape: still read, nothing kept.
    let (p, _) = parse(br#"{"env": 5}"#).unwrap();
    assert_eq!(p.env, Env::default());

    assert!(parse(b"not json").is_err());
}

fn scratch(tag: &str) -> (crate::util::ScratchDir, PathBuf) {
    let guard = crate::util::scratch_data_dir(tag);
    let path = guard.0.join(FILE);
    let _ = std::fs::create_dir_all(&guard.0);
    (guard, path)
}

#[test]
fn the_state_file_round_trips_and_a_damaged_one_is_replaced() {
    let (_g, path) = scratch("drift-cycle");
    let before = env(26100, 4061, "24H2");
    let after = env(26100, 4349, "24H2");
    let first = check_at(&path, &before, &obs(&[("game_mode", Status::Applied)]), 1);
    assert!(first.first_check && first.problem.is_none(), "{first:?}");
    let second = check_at(&path, &after, &obs(&[("game_mode", Status::NotApplied)]), 2);
    assert!(!second.first_check);
    assert_eq!(second.items[0].cause.short(), "after a cumulative update");

    std::fs::write(&path, b"{damaged").unwrap();
    let third = check_at(&path, &after, &obs(&[("game_mode", Status::NotApplied)]), 3);
    assert!(third.first_check && third.problem.is_some());
    let (p, _) = parse(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(p.env, after, "saved anew");
}

#[test]
fn a_newer_wardens_file_is_never_overwritten() {
    let (_g, path) = scratch("drift-newer");
    let text = br#"{"version": 99, "env": {"build": 26100, "ubr": 1}, "drifted": {}}"#;
    std::fs::write(&path, text).unwrap();
    let r = check_at(&path, &env(26100, 2, "24H2"), &obs(&[("game_mode", Status::NotApplied)]), 1);
    assert_eq!(r.items[0].cause.short(), "after a cumulative update", "still compared");
    assert!(r.problem.is_some());
    assert_eq!(std::fs::read(&path).unwrap(), text.to_vec());
}

#[test]
fn reapply_leaves_out_opt_in_and_unknown_changes() {
    let all = crate::tweaks::all();
    assert!(can_reapply("game_mode", &all));
    assert!(!can_reapply("nic_im_off", &all), "Performance Experimental: its own opt-in");
    assert!(!can_reapply("not_a_tweak", &all));
}

/// Read-only: what this PC reports (run by hand with --ignored --nocapture).
#[test]
#[ignore = "reads this PC's registry; run by hand"]
fn print_this_pc() {
    println!("{:#?}", read_env());
}

// ---------------------------------------------------------------------------
// Forget
// ---------------------------------------------------------------------------

#[test]
fn a_forgotten_change_is_not_reported_until_it_holds_again() {
    let (_g, path) = scratch("drift-forget");
    let e = env(26100, 4349, "24H2");
    let drifted = obs(&[("game_mode", Status::NotApplied), ("hags", Status::NotApplied)]);
    let r = check_at(&path, &e, &drifted, 1);
    assert_eq!(r.items.len(), 2);

    forget(&path, "game_mode", 5).unwrap();
    let (p, _) = parse(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(p.accepted.get("game_mode"), Some(&5));
    assert!(!p.drifted.contains_key("game_mode") && p.drifted.contains_key("hags"));
    assert_eq!(p.env, e, "only the Forget changed");

    // Still changed at the next starts: not reported, still remembered.
    for now in [6, 7] {
        let r = check_at(&path, &e, &drifted, now);
        assert_eq!(r.items.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["hags"]);
        assert_eq!(r.accepted, ["game_mode"]);
    }
    // Couldn't be read at one start: the Forget is kept.
    check_at(&path, &e, &obs(&[("game_mode", Status::Unknown)]), 8);
    assert!(check_at(&path, &e, &drifted, 9).accepted.contains(&"game_mode".to_string()));

    // Warden applied it again: the Forget ends, and a later change is reported.
    let r = check_at(&path, &e, &obs(&[("game_mode", Status::Applied)]), 10);
    assert!(r.accepted.is_empty() && r.holding == 1);
    let r = check_at(&path, &e, &obs(&[("game_mode", Status::NotApplied)]), 11);
    assert_eq!(r.items.len(), 1);
    assert_eq!(r.items[0].since, 11);
}

#[test]
fn a_forget_ends_when_the_backup_is_gone_or_warden_applies_it() {
    let (_g, path) = scratch("drift-forget-end");
    let e = env(26100, 4349, "24H2");
    check_at(&path, &e, &obs(&[("game_mode", Status::NotApplied)]), 1);
    forget(&path, "game_mode", 2).unwrap();
    // Reverted: no backup, so not observed; the Forget is dropped.
    check_at(&path, &e, &[], 3);
    let (p, _) = parse(&std::fs::read(&path).unwrap()).unwrap();
    assert!(p.accepted.is_empty());

    forget(&path, "game_mode", 4).unwrap();
    unforget(&path, "game_mode").unwrap();
    let (p, _) = parse(&std::fs::read(&path).unwrap()).unwrap();
    assert!(p.accepted.is_empty());
    let before = std::fs::read(&path).unwrap();
    unforget(&path, "hags").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before, "nothing to end: nothing written");
}

#[test]
fn forget_never_writes_over_a_newer_or_damaged_state() {
    let (_g, path) = scratch("drift-forget-bad");
    for text in [&br#"{"version": 99, "env": {}, "drifted": {}}"#[..], b"{damaged"] {
        std::fs::write(&path, text).unwrap();
        assert!(forget(&path, "game_mode", 1).is_err());
        assert!(unforget(&path, "game_mode").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), text.to_vec());
    }
    // No state yet: a Forget alone is saved, and the next start is still a
    // first check (no reading to compare with).
    std::fs::remove_file(&path).unwrap();
    forget(&path, "game_mode", 1).unwrap();
    let r = check_at(&path, &env(26100, 1, "24H2"), &obs(&[("game_mode", Status::NotApplied)]), 2);
    assert!(r.first_check && r.items.is_empty() && r.accepted == ["game_mode"]);
    // An older Warden's file (no "accepted") reads as nothing forgotten.
    let (p, _) = parse(br#"{"version":1,"env":{},"drifted":{}}"#).unwrap();
    assert!(p.accepted.is_empty());
}
