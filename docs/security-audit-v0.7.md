# Warden security and safety audit (pre-0.7)

Date: 2026-12-13. Scope: Warden 0.6.0 on `main` plus the fixes in this commit. Method: four read-only code
audits (change and recovery paths; privileges, subprocesses and installer; privacy and untrusted input;
feature interactions), external research on anti-cheat, signing and updates
(not published), then fixes tested only with fakes
and throwaway data folders. Nothing on a real everyday PC was changed; no registry failure injection was done on
the real machine.

Guiding principles: the project's five product principles (safety above everything; powerful without bloat;
evidence-based and transparent; measurable gains; lightweight by design) and every earlier hard boundary.

## How to read this

**Risk class** (project scale): Low, Moderate, Elevated, High, Unacceptable. Judged on mechanism, scope,
permissions needed, reversibility, evidence and what happens when it fails.

**Verification status** of every safeguard and claim:

| Tag | Meaning |
|---|---|
| **Test** | Covered by a repeatable automated test (named) |
| **Manual** | Tested by hand in an isolated environment (here: `admin_roundtrip`, an `#[ignore]` test run by hand with admin, not on every build) |
| **Doc** | Supported by authoritative documentation |
| **Reviewed** | Code read; not independently tested |
| **Inferred** | Reasoned conclusion without direct verification |
| **Unverified** | Needs investigation or testing |

A safeguard tagged Reviewed or Inferred is not proven, however correct the code looks.

---

## 1. Architecture summary

- One process, egui UI, no services, no drivers, no background polling (idle 0.60% of one core, 107 MB).
- Changes Windows through: registry tweaks (backup in `backup.json`), power plans (`powercfg`), power API
  corrections, page file value, per-app GPU preference, network adapter keywords, Nagle per interface, DNS
  (PowerShell), startup entries, per-game CPU priority (IFEO PerfOptions only), display modes, DISM/SFC
  repairs (one-way, approval-gated), restore points.
- State lives in `%LOCALAPPDATA%\Warden` (user-writable). Admin is obtained by relaunching the whole app
  elevated ("Restart as admin"); the uninstaller runs `warden.exe --revert-all` elevated.
- No telemetry, no update check, no HTTP client crate. All network traffic is user-started (DNS benchmark,
  ping/traceroute, bufferbloat test via System32 `curl.exe`). **Reviewed**
- No game process access, injection, hooks, kernel components or anti-cheat interaction: a source scan found
  no OpenProcess/ReadProcessMemory/CreateRemoteThread/SetWindowsHookEx/process enumeration; DeviceIoControl
  only for storage queries. **Reviewed** (scan repeated for 0.6.0)

## 2. What works (existing safeguards)

| Safeguard | Status |
|---|---|
| Backup saved before any write; a failed backup save means nothing is written | **Test** `apply_backup_rollback_and_history_end_to_end_on_disposable_data`, `backup_is_saved_before_the_write`, `record_is_saved_before_any_registry_write` |
| Absent originals deleted on restore (never a guessed default); value types preserved; REG_EXPAND_SZ and unknown types refused | **Test** `retired_restore_uses_original_types_deletes_new_values_and_repeats_safely`, `every_failure_position_is_an_error_and_restores_exact_values_and_types`, `per_tweak_blocks_and_warnings` |
| First write wins (true original kept across repeated applies) | **Test** `record_is_first_write_wins`, `ownership_first_original_kept_and_plan_bound` |
| Multi-value tweak rolls back on partial failure; a failed rollback keeps the backup and says so | **Test** `failed_rollback_is_reported_and_points_to_revert`, `backup_is_kept_whenever_the_rollback_failed`, `failed_activation_rolls_back` |
| Read-back verification (corrections, GPU preference, priority, display) | **Test** `read_back_mismatch_is_a_failure`, `f6_read_back_mismatch_keeps_foreign_value_and_record` |
| Locked, newer-version and damaged data files never silently overwritten; damaged file copied aside first | **Test** `unreadable_backup_is_never_saved_over`, `newer_backup_is_never_overwritten`, `corrupt_backup_is_preserved_before_anything_can_overwrite_it` |
| Game priority: ownership states, pending journal, never deletes keys it didn't create, refuses Realtime and non-DWORD records | **Test** full `priority/tests.rs` suite, e.g. `unclear_entries_are_never_changed_or_removed`, `change_crash_after_write_is_still_managed_via_pending`, `hand_edited_records_are_unclear` |
| Display changes: countdown, auto-revert unless kept, crash marker | **Test** `session_reverts_unless_kept`, `apply_then_keep_saves_only_on_request` |
| Profiles detect settings changed outside Warden instead of overwriting them; stop at the first failure | **Test** `external_changes_are_conflicts_not_overwritten`, `execution_stops_at_the_first_failure_and_never_reports_success` |
| Repairs need a found problem, an approval token and admin; recorded as one-way | **Test** `repairs_need_approval_a_found_problem_and_the_right_order`, `repairs_are_one_way_entries` |
| DNS inputs validated before reaching PowerShell (no script injection) | **Test** `validation` (net_dns) |
| Import limits for sensor logs; strict file names for own benchmark files | **Test** `limits_are_enforced`, `garbage_never_panics`, `file_name_validation` |
| Uninstaller contract (exit codes, flags, result file) | **Test** `revert_exit_codes_match_the_installer_contract` |
| Full change, verify, undo on a real machine | **Manual** `admin_roundtrip` (run by hand, not on an everyday system) |
| Setup payload written to a fresh temp folder, locked and byte-compared before running | **Test** `verified_file_is_locked_against_changes`, `changed_file_is_rejected_and_deleted` |
| No silent elevation: installer launches Warden as the original user; setup refuses to start Warden elevated | **Reviewed** |

## 3. Findings and fixes

### Fixed in this commit

| ID | Finding | Class before | Fix | Status now |
|---|---|---|---|---|
| S1 | An elevated Revert (Restart as admin, or the uninstaller's `--revert-all`) wrote whatever registry location `backup.json` named. Any program running as the user could plant an entry (e.g. an IFEO `Debugger`) and have Warden write it as admin. Unknown ids were restored as raw data. | **High** | Every restore is checked against the values that tweak can ever write (fixed lists; Tcpip interface GUID keys; network class `NNNN` keys; the program's own GPU preference value; retired tweaks' old targets). Anything else is never written, stays in the file, and is reported. Unknown ids are never restored. | **Test** `entries_outside_the_tweak_are_never_written_and_stay_in_the_file`, `unknown_ids_restore_nothing`, `fixed_targets_case_insensitive_and_nothing_else`, `per_adapter_targets_must_have_the_right_shape`, `per_app_values_only_for_their_own_program` |
| S1b | The page file record could carry arbitrary text into an HKLM value. | **Elevated** | Only entries of the shape Windows writes (`X:\pagefile.sys [min max]`, `?:\pagefile.sys`) are restored. | **Test** `tampered_pagefile_record_is_never_written`, `only_windows_shaped_entries_pass` |
| C2 | Reverting a processor or page file correction overwrote a value the user had changed afterwards (e.g. put "boost disabled" back over the user's own choice). | **Moderate** | Revert first checks the value is still what Warden wrote; otherwise it leaves it, stops managing it and says so. | **Test** `revert_keeps_a_value_changed_after_warden`, `pagefile_revert_keeps_a_later_change` |
| C1 | Backup, History and DNS backup were renamed into place without flushing, so a power cut could leave an empty or cut-off file (and then Revert has nothing). The display pending marker was written in place. | **Moderate** | Data flushed to disk (`sync_all`) before the rename; display marker now temp file then rename. | **Test** `durable_save_round_trips` (round trip only). Power-loss behaviour itself: **Inferred** from Windows file semantics, not simulated |
| C4 | A failed read of static DNS servers was recorded as "automatic", so Restore would wipe the user's static servers. | **Moderate** | Only "not found" means automatic; any other read error stops the change. | **Reviewed** (registry-dependent; no fake for this reader yet) |
| C5 | DNS Restore fell back to a saved interface index when the adapter was gone; indexes are reused, so another adapter's DNS could be reset. | **Moderate** | A missing adapter is skipped and reported. | **Reviewed** |
| P2 | A second, unelevated Warden could start while an elevated one ran (the mutex check failed open on "access denied"), and both would save `backup.json`. | **Moderate** | "Access denied" now means Warden is already running. | **Reviewed**; elevated + unelevated together: **Unverified** (needs a UAC prompt; not run on a reference PC) |
| P3 | Windows tools (`powershell.exe`, `powercfg`, `sfc`, `pnputil`, `ipconfig`, `explorer`) were started by bare name; the launcher looks in Warden's own folder first, so a planted copy next to a portable `warden.exe` would run, elevated if Warden was. | **Moderate** (Low when installed in Program Files) | Every tool runs by full path from `GetSystemDirectoryW`/`GetSystemWindowsDirectoryW`. | **Test** `windows_tools_resolve_to_the_system_folders`; **Manual** (read-only) live hardware read through the new path returned no errors |
| P5 | `--revert-all` (elevated) wrote its summary to a fixed `%TEMP%` name, following any planted link. | **Low** | Existing file or link removed first, then created only if nothing reappeared. | **Reviewed** |

All tests: 744 passed, 0 failed (24 ignored hardware/admin tests), clippy clean.

### Open: need a decision or larger change (not done)

| ID | Finding | Class | Recommendation | Status |
|---|---|---|---|---|
| A1 | **Elevated Warden trusts user-writable state.** S1 narrows what a tampered `backup.json` can do to "restore one of Warden's own settings to an attacker-chosen value" (e.g. a chosen DNS server via `dns_backup.json`, an arbitrary power plan deleted via `extras`). The data folder can also be swapped for a junction to redirect elevated file writes. | **Elevated** | Option 1 (recommended): keep authoritative backups for machine-wide changes in `%ProgramData%\Warden` with an admin-only ACL, written only when elevated; per-user data stays where it is. Option 2: refuse to read state from a reparse-point folder and check file ownership when elevated (smaller, partial). | **Done** (maintainer approved 2026-12-13): `%ProgramData%\Warden` protected store, see `docs/security-model.md`. Verified end to end in Windows Sandbox (elevated creation, install, migration, standard-user attempts, restore under failure, uninstall cleanup, squatting): 74 of 74 checks, see "Windows Sandbox results" there |
| A1b | **Elevated writes to user folders followed links** (found while verifying A1): backups, History, settings and copies in `%LOCALAPPDATA%\Warden` and `%TEMP%` were written by path, so a planted link or junction could turn an elevated save into a write to an arbitrary file. Also: the uninstaller's Pascal deletes trusted fixed paths, and two fallbacks let per-user machine records count after the move. | **High** (needs a program already running as the user) | `safe_fs` (folder locked, chain checked elevated, no link followed); one-step store setup; uninstaller deletes via `--delete-data`. | **Done** (Test; **VM**: links at and inside both folders, junctioned folders, a squatted store, all in Windows Sandbox) |
| A2 | **Whole app runs elevated** after "Restart as admin": UI, file pickers, browser links and Explorer all run as admin. | **Moderate** | Done in 0.7: the window always runs unelevated; machine-wide changes go to an on-demand helper (`warden.exe --helper`, one UAC prompt per session) over a private pipe only elevated processes can open. It accepts a closed list of Warden's own operations, revalidates each, and never reads or writes per-user files. "Restart as admin" removed. Architecture, threat model and gaps: `docs/admin-helper.md`. | **Test** (`helper::`, `elevated::`), **AccessCheck** (pipe refuses unelevated, error 5), **VM** (Sandbox, standard user and administrator, UAC on and off), **Reviewed** (independent review; findings fixed or documented) |
| A3 | **Custom install folders are not locked down.** A folder like `D:\Warden` inherits "users can modify", so anyone could replace `warden.exe`, which the uninstaller later runs as admin. | **High** for custom folders, none for Program Files | Done in 0.7 (custom folders kept), lock first: before copying files, setup (running its own temporary copy of warden.exe) creates the folder with an administrators-only access list, so every file inherits it; an existing folder must already pass the full check. The folder must be named `Warden`, on a local fixed drive, inside an existing folder no other account can rename or replace; after copying, it must hold only setup's files, with no links or hard links. Permissions of existing folders are never changed. The window won't start the administrator helper (A2) from a folder that fails the check. Gap: the uninstaller trusts a 0.6 install's unsafe custom folder. Details: `docs/admin-helper.md`, "The install folder". | **Test** (`install_dir::`), **AccessCheck** (this PC: Program Files passes, Documents refused), **VM** (32/32 Sandbox checks), **Reviewed** (independent review; findings fixed or documented) |
| C3 | **Revert overwrites outside changes for registry tweaks, startup, DNS, power plan and History/Revert-all.** Profiles detect these; the other paths don't (C2 fixed it for corrections). | **Moderate** | Store the written value with each backup entry and compare before restoring, like Game priority and windowed games. Changes `backup.json` format (version bump). | **Fixed for registry tweaks in 0.7**: each backup entry keeps the value Warden wrote; Revert (and Undo everything) keeps a value changed since and says so. **Startup, DNS and power plan fixed too (0.7.0)**: startup entries record the on/off state Warden set (`startup_written:<id>`, compared by state, not bytes); DNS backup entries record the servers Warden set (`written`, compared in order); the power plan is only switched back while the plan Warden set is still active, and Warden's copy is deleted either way. **Test** `revert_keeps_a_value_changed_after_warden`, `revert_without_a_recorded_write_restores_as_before`, `dns_changed_after_warden_is_detected_in_order`, `entry_switched_after_warden_is_detected_by_state_only`, `power_plan_chosen_after_warden_is_kept`; in Windows Sandbox `e2e_startup_undo_keeps_a_later_switch`, `e2e_power_plan_revert_keeps_a_later_choice` (DNS not run: the Sandbox has no network). |
| C6 | **Damaged backup is replaced by an empty one** (copy kept aside). The next apply records Warden's own values as "originals". | **Elevated** | Block changes while a damaged copy exists until the user chooses: restore the copy, or start fresh knowingly. Needs a small UI. | **Fixed in 0.7**: a damaged backup.json is kept (copy beside it) and nothing is saved over it; Preflight and every change say so and how to continue (put back an earlier copy, or delete it to start fresh). **Test** `corrupt_backup_is_preserved_before_anything_can_overwrite_it`, `invalid_utf8_backup_is_preserved_once_and_never_saved_over` |
| C7 | **No intent journal for multi-step changes** except priority and display. A crash mid-profile leaves some steps done (each still revertable); a crash after duplicating a power plan orphans it. | **Moderate** | A `pending` entry written before each change and reconciled on start-up. | **Fixed (0.7.0):** profile switches recorded before the first step and folded on load (`ProfileStore::switching`); the power plan copy is found from a list of plans saved before duplicating (`power_plan.pending`). Priority and display already had journals. |
| C8 | Network adapter restores write to `Class\NNNN`; if the adapter was replaced, the number may belong to another device (S1 limits this to Warden's own keywords). Keys are created if missing. | **Low** | Record the adapter's instance id and check it; never create keys on restore. | **Mostly fixed in 0.7**: restores of adapter and TCP/IP interface settings never create the key (a removed adapter is reported, not recreated), and with C3 a value that differs from what Warden wrote (usually the case on a replaced adapter) is left alone. Open: an adapter replaced at the same `Class\NNNN` whose value happens to equal Warden's gets Warden's original back (only Warden's own keyword). Recording the adapter's instance id would close it. **Reviewed** (needs administrator rights to test; no Sandbox adapter) |
| C9 | HKCU changes and the uninstaller use the elevating account's profile when a standard user elevates with a different admin account. | **Moderate** | Refuse per-user tweaks when the elevated user differs from the signed-in user; run the uninstall revert as the original user. | **Fixed (0.7.0):** the process account is compared with the owner of the desktop shell (`util::runs_as_other_account`); on a mismatch, changes that touch HKCU (`elevated::apply_tweak`/`revert_tweak`, user startup entries) are refused with an explanation. The uninstall revert goes through the same paths, so it never changes the administrator's own HKCU either; the signed-in user's per-user changes stay as they are until undone in Warden. Verified in Windows Sandbox with a second administrator (`e2e_other_account_refuses_per_user_changes`). |
| C10 | Profiles couldn't apply the processor and page file corrections: preflight's "can the originals be read" check only knew registry tweaks, so it blocked them as "can't be backed up". | **Low** | **Fixed in 0.7**: `tweaks::originals_readable` reads corrections through their own readers (power API, page file setting). | **Test** `every_correction_can_check_its_originals` (Sandbox unit suite) |
| C11 | "Needs restart" is only a message; status shows Applied before a restart-dependent change takes effect. | **Low** | Track pending restart per change. | **Fixed (0.7.0):** changes to `needs_reboot` tweaks recorded with the boot time (`restart_pending.rs`, in `elevated::apply_tweak`/`revert_tweak`, only when the status changed); the Tweaks table shows "Restart needed" until the next boot; apply then undo in one boot cancels out. Checked on screen in Windows Sandbox. |
| D1 | No code signing; SmartScreen warnings; users can't verify origin. | **Moderate** | Sign app and installer. Options include a commercial certificate or a free signing service for open-source projects. No certificate gives instant SmartScreen trust. | Open |
| D2 | No update process. | n/a | Manual "check for updates" against the project's download site: Ed25519 (minisign) signed manifest with a public key built into Warden, SHA-256 of the download, a version sequence to block rollback, Authenticode check once signed, user starts the installer. Never auto-install. | Design only |
| D3 | Supply chain: 289 crates, no audit in the build. | **Low** | `cargo audit` and `cargo deny` before each release; `cargo auditable` to embed the dependency list. `cargo vet` is the only tool that covers malicious updates (needs human review). | Recommended |
| D4 | Inno Setup: CVE-2025-15595 affects 6.2.1 and earlier (**Doc**). | **Low** | **Done in 0.7**: built with Inno Setup 6.7.3 (May 2026), which also has the private SYSTEM temp folder (6.5), random temp names and a random uninstaller temp folder (6.6) and RedirectionGuard against junctions planted by unprivileged users (6.7) (**Doc**, its release notes). `warden.iss` refuses to compile with anything older. | **Tested**: compiles on 6.7.3; the guard stops a build when the bound is raised |
| D5 | Setup's temp folder is in the installing user's TEMP, which that user's programs can write, and was the elevated installer's working directory. | **Low** | **Accepted, mitigated in 0.7**: another account can't write in a user's TEMP; under SYSTEM Inno uses the private SystemTemp. A program already running as the installing user could equally replace the setup file before it was run, so that case isn't a boundary setup can hold. Warden's steps now run with `{tmp}` as working directory, names are random (CSPRNG), and RedirectionGuard blocks junctions from unprivileged processes. | **Doc** (Inno release notes), **Reviewed** |
| I1 | PresentMon CSV import: file capped at 512 MB but number of application groups, header line length and label length are not capped (a crafted file could use several GB of RAM). No garbage/fuzz test for frame captures. | **Low** (local file the user picks) | Cap groups, line and label length; add garbage and size-limit tests. | **Fixed in 0.7**: header 64 KB, 1,000 applications, labels 260 characters. **Test** `import_limits_on_header_groups_and_labels`, `garbage_input_never_panics` (400 generated inputs) |
| I2 | No global panic hook; a UI-thread panic closes Warden silently. 14 worker threads lack `catch_unwind`. Writes are atomic, so no half-written backups (**Reviewed**). | **Low** | Panic hook writing a short local crash note; wrap remaining threads. | **Fixed in 0.7.0**: a panic hook writes `crash.txt` in the data folder (version, time, thread, message, source line; no personal data) and a panic on the window thread shows a message. Worker threads: every thread a page waits on now ends with an error message on a panic (traceroute, bufferbloat, DNS benchmark via `crash::guarded`; investigation, live monitor and ping clear their running state), the rest already caught panics (history, audit, display reads, GPU pick, bench and compare imports, `spawn_read`). Fire-and-forget threads (settings save, notices) need nothing. **Test** `crash::tests` |
| V1 | History export embeds raw `backup.json`/`dns_backup.json`: full program paths with the Windows user name, adapter names and GUIDs, private DNS addresses. Saved to Documents without a dialog. | **Moderate** (privacy) | Redact user profile paths, GUIDs and private addresses; Save dialog; say what's inside. | **Fixed (0.7.0):** Save dialog (title says what is replaced); every string and key redacted: profile folder to %USERPROFILE%, other `\Users\<name>` to (user), GUIDs to numbered placeholders, local addresses masked; a note in the file. Checked on screen in Windows Sandbox. |
| V2 | Network reports store hop and router IPs in the saved Markdown text, contradicting the privacy note in code. | **Low** | Mask private addresses (existing helper) in saved and exported text. | **Fixed in 0.7**: the saved report text replaces local addresses (router, hops, this PC) with "(local address)"; the on-screen report still names them. **Test** `saved_text_hides_local_addresses_only` |
| V3 | CSV export: a field starting with spaces then `=` isn't escaped against spreadsheet formulas. | **Low** | Escape after leading whitespace. | **Fixed in 0.7**: checked after leading spaces and line breaks. **Test** `csv_field` cases |

### Independent adversarial audit of A2 and A3 (2026-12-13)

Four independent reviews audited the committed A2/A3 code (`7531436`, `5d2a0f6`) without the design
documents, earlier reviews or commit messages: one each for the helper, the install folder and the test
evidence, and a red team that ran attacks in Windows Sandbox. Verdict: **conditional pass**. Another standard
user could not reach or take over the helper, or plant files in a folder 0.7 created; three Medium findings
needed fixing. Every Medium and High claim was then re-checked against the code.

| ID | Finding | Class | Status |
|---|---|---|---|
| M1 | The uninstaller ran `{app}\warden.exe` (and anything planted beside it) elevated without checking the folder. Red team **reproduced** administrator code execution once the folder was writable. | **Medium** | **Fixed**: setup records the SHA-256 of the warden.exe it installed (admin-only HKLM key, only after the folder check passes); the uninstaller copies `{app}\warden.exe` into its private `{tmp}`, runs the copy only if the hash matches, from `{tmp}` (so a planted DLL or `.local` beside it isn't loaded), and otherwise runs nothing and says why. Limit: in a folder others can write, `unins000.exe` itself can be replaced; nothing in Warden can protect an uninstaller started from such a folder (0.7 never creates one). |
| M2 | PowerShell started by the helper inherited the user's environment: a module planted in the user's Documents modules folder, or .NET profiler variables, could run with administrator rights. | **Medium** | **Fixed**: every Windows tool Warden starts gets a cleared environment with a fixed set of variables from Windows' folder APIs (`util::tool_env`), `PSModulePath` set to the administrator-only module folders, and every script starts by resetting `PSModulePath` again. |
| M3 | `WARDEN_TEST_INSTANCE` still worked in release builds: an elevated `--revert-all`, `--delete-data`, `--init-store` or window would use a "protected" store in the user's own folder with ownership checks off. | **Medium** | **Fixed**: only in builds made with `--features test-instance`, and ignored in elevated processes even there; the helper still refuses outright. |
| A2-02 | The one-time move of 0.6 backups into the protected store trusts per-user files (same-user attacker). | Low | **Superseded: resolved in 0.8.0.** 0.7.0 (a private build) accepted the risk. Since 0.8.0, records of older versions are no longer moved into the protected store; they are set aside and undone only after live checks (`docs/decisions/A2-02-migration.md`). |
| A2-03 | The helper creates `%LOCALAPPDATA%\Warden` before sealing, following links, path from the environment. | Low | **Fixed (0.7.0):** while the helper reads 0.6's per-user files (before sealing) `data_dir()` never creates the folder (`helper::pre_seal`); a missing folder holds nothing to move. |
| A2-04 | The helper has no hard lifetime limit; keep-alives or a duplicated pipe handle keep it alive; "End admin permission" doesn't stop the process. | Low | **Fixed (0.7.0):** hard lifetime of 30 minutes (`MAX_LIFETIME`), checked like the idle exit (never during a request) and, since 0.9.1, after every answer too, so requests sent back to back can't outlast it; the window starts a new helper (Windows asks again) when needed. "End admin permission" closes the window's side, so the helper ends at its next read; a duplicated handle can keep it at most until the lifetime ends. |
| A2-05 | Link-safe writes lock the resolved folder, not the path; two narrow junction races (same user, per-user folders). Needs verification. | Low | **Fixed in 0.7.0** (by analysis, not reproduced: with a junction above the folder at lock time, the lock landed on its target and the folders on the path stayed free to swap). Elevated writes now lock hand over hand from the drive root down (`safe_fs::lock_chain`), each folder refused if it is a link, so every open resolves only through folders already locked and checked. Test: `the_chain_lock_holds_the_folder_at_the_path_and_refuses_links`. |
| A2-06 / A3-06 | Denial of service by pre-creating `C:\ProgramData\Warden` or `C:\Warden`, or holding the folder open (fails safe). | Low | Accepted; documented |
| A3-01 | A subst drive letter counts as a volume root, so the real folders above it aren't checked. | Low | **Fixed (0.7.0):** a drive letter whose DOS device isn't `\Device\...` (a subst letter) is refused for installing and by `verify` (`is_subst_target`); `e2e_subst_drive_is_refused` in Windows Sandbox. |
| A3-03 | A failed post-install check doesn't roll the install back; silent installs exit 0. | Low | **Partly fixed (0.7.0):** setup now exits with code 9 (`EXIT_FOLDER_UNSAFE`) instead of 0. Rollback isn't possible after Inno's last step; the installed copy never asks for administrator permission from a folder that fails the check, and the message says to uninstall. |
| A3-04 | The refusal text recommends the old uninstaller, which ran unchecked. | Low | Mitigated by M1 for 0.7+ uninstallers |
| R-02 / A3-07 | Elevated runs without a fixed working directory or restricted DLL search (not exploitable today: all imports are System32). | Low | Partly fixed: setup and uninstaller now run warden.exe with `{tmp}` as working directory |
| T-01 … T-16 | Test evidence: "0 passed" counted as a pass (T-02); per-file `verify` rules never reached (T-04); no negative tests for the pipe's identity checks (T-05); UAC-on run not scored (T-03); "never re-locks" compared only the read-only bit (T-09); and others. | Test gaps | T-02, T-04, T-05 (both process id checks, identification level, owner-rights entry, first instance), T-09, T-13 (oversized and cut-off frames, disconnects, 21 more malformed requests) fixed; T-07 partly (0.7.0: priority refusals match their exact messages and the lsass.exe IFEO value is checked afterwards; access-denied checks match "(error 5)" exactly; a2.ps1 in Sandbox, failures=0); T-03 scored in 0.7.0 (`tests/sandbox/a2-uac.ps1`: every check PASS or FAIL in `results-uac.md`, each expected `E2E PASS` line required, "0 passed" fails, phase-1 failures carried over the restart, `done.txt` with `failures=N`; Windows Sandbox 2026-12-14: both phases with UAC on after a restart, 0 failures); T-06 covered in 0.7.0 except restore points (`helper::tests::e2e_window_more_operations`, section 3b of `tests/sandbox/a2.ps1`: the window as a standard user sends each request to the real elevated helper, reads the machine state back, restores it and reads it again: Widgets policy (`AllowNewsAndInterests`) set and restored; the Windows Insider Service set to Disabled and restored with its delayed-start flag unchanged; a catalogue service that isn't installed refused with no key created; game priority High then Above normal (IFEO `CpuPriorityClass` 3, 6), Forget refused while in place, Remove deletes the value and the keys Warden created, Forget afterwards finds nothing; an all-users startup entry disabled, enabled back to the exact original switch, disabled and restored with Restore; a DNS preset set and restored exactly, or refused cleanly with nothing changed when the Sandbox has no network; the read-only component store check runs in the helper and returns its result. The script requires each step's `E2E PASS` line and compares the policy, service, startup switch, IFEO key and DNS state before and after with PowerShell. `CreateRestorePoint` isn't covered: a restore point can't be undone and Sandbox has System Restore off. Windows Sandbox 2026-12-14: `a2.ps1` 0 failures, after the refusal fix in 7eccf02); the rest open (see the roadmap) |

## 4. Feature interactions

| Interaction | Current behaviour | Adequate? | Status |
|---|---|---|---|
| Profile fails midway | Stops at the first failure, reports it, earlier steps stay applied with their own backups, "Previous" is saved so the user can switch back. No automatic rollback. | Acceptable; clearly reported. A "roll back this switch" button would be better. | **Test** (engine), **Reviewed** (UI) |
| Crash or forced close during a multi-step change | Per-tweak backup survives (Revert works). Half-applied multi-adapter tweaks stay half-applied until reverted. Power plan duplicate can be orphaned. Priority and display have journals. | Partly (C7) | **Reviewed** |
| Revert after the user changed a setting externally | Profiles: detected as a conflict. Priority, windowed games, corrections (now): kept. Registry tweaks, DNS, startup, power plan, History, Revert-all: overwritten. | No (C3) | **Test** for the covered paths; **Reviewed** for the gaps |
| Two features managing the same setting | No current overlap (windowed games and GPU preference use different value names; corrections bound to one plan). Nothing would detect a future overlap. | Adequate today; add a test that no two ids share a target | **Reviewed** |
| Conflicting Windows, GPU and display settings | Display changes are confirmed per change; HAGS, windowed optimisations and per-app GPU preference are independent values. GPU driver profiles are not touched. | Adequate | **Reviewed** |
| Debloat removing something another feature needs | Debloat not built. Design makes Game Bar, Store, Xbox Identity and Gaming Services "Never" because Game Mode detection, X3D parking and app restore depend on them. | Designed | **Inferred** |
| Competitive profile turns off Game DVR on dual-CCD X3D | AMD's core parking relies on Game Bar's game detection; turning off capture isn't documented to break it, but this is untested. | Unclear | **Unverified** (needs testing on a dual-CCD X3D; the reference PC's 9800X3D is single CCD) |
| Elevated and unelevated Warden together | Prevented by the mutex fix (P2). | Likely | **Unverified** |

## 5. Anti-cheat compatibility of sensitive mechanisms

No anti-cheat vendor publishes a list of allowed tweaks; vendors publish only requirements. "No reported
bans" is never treated as proof. Warden makes no compatibility guarantee.

| Mechanism (used or proposed) | Class | Evidence |
|---|---|---|
| Driver signature enforcement off / test signing | **Known incompatible** | BattlEye FAQ (**Doc**); EAC error via a studio support page (**Doc**, not first-party) |
| Memory Integrity (HVCI/VBS) off, `hypervisorlaunchtype off` | **Known incompatible** with Vanguard and FACEIT | Riot VAN:RESTRICTION 5, FACEIT requirement (**Doc**) |
| Exploit Protection (CFG) off | **Known incompatible** with Vanguard | Riot VAN 9002 (**Doc**) |
| Disabling anti-cheat services (vgc, EasyAntiCheat, BEService) | **Known incompatible** | Riot VAN 57 (**Doc**); others **Inferred** |
| Driver features that hook games (AMD Anti-Lag+ 2023) | **Known incompatible** (precedent: VAC bans, later reversed) | Valve statement (**Doc**) |
| IFEO PerfOptions CPU priority (Warden 0.4+) | **Low apparent risk** | Widely used by Process Lasso; no reports found (**Inferred**); Warden never writes Debugger/GlobalFlag/VerifierDlls (**Test**) |
| Power plans, per-app GPU preference, HAGS, Game Mode | **Low apparent risk** | Windows' own settings (**Inferred**) |
| Network adapter, TCP, DNS changes | **Low apparent risk** for detection; the real risk is connectivity | **Inferred** |
| Display mode changes while a game runs | **Low apparent risk** | **Inferred** |
| Read-only PDH, WMI, event log, ETW-free reads | **Low apparent risk** | **Inferred** |
| GPU driver profile writes (NVAPI DRS, ADLX) | **Uncertain** | No confirmed reports; Anti-Lag+ precedent (**Unverified**) |
| ETW kernel traces (DPC/ISR) | **Uncertain** | No sources either way (**Unverified**); still blocked pending review |
| Timer and tick changes (`disabledynamictick`) | **Uncertain** | No sources (**Unverified**) |
| Overlays that hook the game (RTSS) | **Uncertain**; Warden doesn't do this and recommends no hooking | Anecdotal |

## 6. Features to exclude or defer

- **Exclude (crosses hard boundaries):** anything in the "Known incompatible" rows; any game process access,
  injection or hooks; turning off security protections as debloat.
- **Defer until A1 is decided:** debloat of services and machine-wide policies (more elevated restore
  surface), GPU driver profile writes, and the BIOS guide's "Restart to BIOS" with BitLocker suspension
  (needs testing for which privileges it requires).
- **Recommend instead of building** (principle 2): stability testing (OCCT, y-cruncher, TestMem5), driver
  cleanup (DDU), detailed sensors (HWiNFO), frame capture (PresentMon, CapFrameX). Warden imports and
  explains their output.

## 7. Prioritised roadmap

1. ~~A1~~ done (protected store). **Decide A3** (install folder): it closes the remaining
   escalation path through a user-writable install folder.
2. **C6, C3**: refuse changes after backup damage; check every revert for outside changes.
3. **C7, C8, C9, C10**: journal, adapter identity, account mismatch, preflight bug.
4. **V1, V2, I1, I2, V3**: privacy of exports, import limits and tests, panic handling.
5. **D3, D4, D5** before the next installer build; **D1, D2** before public distribution.
6. Test gaps to close: (done for A1 in Windows Sandbox: elevated and standard-user runs); DNS restore against a fake adapter
   list; power-loss simulation for saves (kill during write in a VM); the Competitive profile on a dual-CCD
   X3D.

## 8. Unresolved risks and testing gaps

- No failure injection has been run against a real registry other than `admin_roundtrip` by hand. Real-PC
  failure injection is forbidden; a disposable VM would be the place.
- Power-loss durability (C1) is inferred, not simulated.
- The mutex fix (P2), DNS fixes (C4, C5) and the uninstall summary fix (P5) are code-reviewed only.
- Anti-cheat classifications beyond the documented rows are inferences; they can change with any anti-cheat
  update.
- Inno Setup's `DelTree` handling of junctions is no longer relied on: the elevated uninstaller deletes nothing itself and runs `warden.exe --delete-data` (link-safe, fails closed; see `docs/security-model.md`).
- `cargo audit` has not been run (**Unverified**: no known advisories against these versions).
