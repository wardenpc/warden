# Warden security model: where backups live and who can change them

Status: A1 implemented (approved 2026-12-13), its verification gaps worked through, and verified end to end in Windows
Sandbox (2026-12-13, four runs; the last passed all 74 checks).
Companion to `docs/security-audit-v0.7.md`.

## Evidence tags used here

| Tag | Meaning |
|---|---|
| **Test** | An automated test (`cargo test`) checks it, unelevated, on this PC: real folders under `%TEMP%`, real junctions and hard links, real Windows access checks. |
| **AccessCheck** | Windows' own `AccessCheck`, run in a test with this account's real tokens (the unelevated one, and its linked administrator token, which can be used for access checks without elevating), against the production security descriptor or the *real* descriptors of `C:\ProgramData` and `C:\`, read only. This is what Windows itself would decide, without trying the operation on system folders. |
| **VM** | Done for real in a disposable Windows Sandbox (Windows 11 build 26100, networking off): elevated as the Sandbox administrator, and as a separate standard (non-admin) local account created inside the Sandbox. Script: `tests/sandbox/run.ps1`. Results: "Windows Sandbox results" below. |
| **Reviewed** | Code read and reasoned about; no test exercises it. |
| **Assumption** | Relied on without our own verification. |

## The problem it solves

Warden sometimes runs with administrator rights (its administrator helper, see `docs/admin-helper.md`; the installer's options). Reverting
means writing originals back from a backup. Before 0.7, every backup lived in `%LOCALAPPDATA%\Warden`, which
any program running as the signed-in user can change. Such a program could plant or edit records and have an
elevated Warden write them (audit S1, A1).

Verifying A1 turned up three more issues of the same kind, all fixed here:

1. **Fallbacks to per-user records after the move** (found by tracing every restore path):
   - a planted per-user `dns_backup.json` was used whenever the protected store held no DNS backup, which is
     the normal state before any DNS change and after every DNS restore;
   - a missing `machine-backup.json` made per-user machine records count again;
   - on a fresh 0.7 install, records planted before the first elevated run would have been "moved" in as if
     they were Warden 0.6's.
2. **The uninstaller trusted fixed paths.** Its Pascal code deleted `{commonappdata}\Warden\<name>`, which
   follows a junction placed there. It also ran `DelTree` elevated on the per-user folder; how Inno handles
   junctions inside it is unverified.
3. **Elevated writes into the per-user folder followed links.** Backups, History, settings, copies and the
   uninstaller's summary file were written by path, so a link could turn them into writes to arbitrary files.
   This finding is not in the audit's original list.

## Two stores

| Store | Location | Holds | Who can change it |
|---|---|---|---|
| Per-user | `%LOCALAPPDATA%\Warden` (unchanged) | Backups of per-user changes: tweaks whose values are all under HKCU (Game Mode, Game DVR, windowed games), per-app graphics preferences, per-user startup switches. Plus settings, History, profiles, benchmarks, everything else as before | The user and their programs |
| Protected | `%ProgramData%\Warden\machine-backup.json`, `dns-backup.json` | Backups of machine-wide changes: HKLM tweaks, power plan, processor and page file corrections, TRIM, network adapter settings, game priorities (IFEO), machine startup switches, DNS | SYSTEM and Administrators; signed-in users can read (status and History) |

`%ProgramData%` comes from the Known Folder API, never from an environment variable. Tests and
`WARDEN_TEST_INSTANCE` runs use throwaway folders and never touch ProgramData. An unclassifiable record goes to
the protected store, never the other way round (`backup::tweak_is_machine`, `extra_is_machine`).

## The protected folder

Security descriptor (`protected::DIR_SDDL`):

```
O:BA G:SY D:PAI (A;OICI;FA;;;SY) (A;OICI;FA;;;BA) (A;OICI;0x1200a9;;;AU)
```

Owner Administrators; nothing inherited from ProgramData; SYSTEM and Administrators full control;
authenticated users read and list. Files created inside inherit only those three entries.

**Every use** opens it as a `protected::Store`. A `Store` holds the folder open without `FILE_SHARE_DELETE`
for the whole operation, so it can't be renamed, replaced or deleted mid-operation, and Windows also refuses
to rename any folder above it. Before anything is read or written, these are checked through handles that
never follow links:

1. The folder is a real directory: not a symbolic link, junction, mount point or other reparse point, and not
   a file.
2. Its owner is SYSTEM, Administrators or TrustedInstaller (an owner can always change the access list).
3. Its access list exists. No allow entry gives another account any right to write, append, add files or
   folders, delete, change attributes, change permissions or take ownership. Inherit-only entries are ignored,
   deny entries only remove rights, and any other entry type is refused.
4. **Every folder above it** (ProgramData, the drive root) is a real folder, owned by one of those accounts.
   No other account may delete, rename or take control of it, or delete or rename what's in it. Others may add
   items there, which ProgramData allows; that's why rule 2 exists. For the drive root only, `DELETE` on the
   root itself is accepted: a root can't be deleted or renamed, and freshly formatted volumes give
   Authenticated Users Modify on it (Windows Sandbox's `C:` does; found in the first Sandbox run, where every
   store was wrongly refused). Delete-child, change permissions and take ownership on the root still count.

Files are read and deleted through one handle each, and only if they are ordinary files with a single name.
Links of any kind and hard links are refused. Writes go through `safe_fs::replace_file` (below).

**Setup happens in one step** (`protected::initialize`):

1. A folder with the protected descriptor is created under a temporary name next to the store
   (`Warden.setup-<random>`).
2. Its files are written and flushed.
3. It is renamed to `Warden` without replacing anything.

So "the folder exists" always means "set up completely". Since 0.8.0 it starts with an empty machine backup:
records of Warden versions before 0.7.0 are never moved in (see "Clean migration" below). If another
program created `Warden` first, the rename fails and nothing is used. If setup fails, no store exists and the
temporary folder is removed.

**Squatting.** If `ProgramData\Warden` exists but fails the checks (for example another program created it),
Warden never uses or "repairs" it. Machine-wide changes are refused with a message saying why; per-user
changes still work.

**Unelevated, nothing writes.** Every write path in `protected` (setup, write, remove, damaged-file copies,
uninstall delete) refuses unless elevated. An unelevated Warden that created the folder would own it, so it
could never be trusted.

**Why no privileged service.** Nothing needs to run for the protection to work: Windows enforces the access
list, and Warden writes to the store only while it is already elevated for the change itself. A service would
add a permanently running privileged component (against the lightweight principle) without stopping anything
this design doesn't. Splitting the UI from an elevated helper is the separate, undecided question A2.

## When per-user records of machine-wide changes count

**Never** (since 0.8.0). Until 0.7.0 they counted while the protected folder didn't exist yet, and 0.7.0 moved
Warden 0.6's records into it as they were (A2-02). Both are gone.

The store is set up by:

- the installer: `warden.exe --init-store`, run elevated right after installing;
- every elevated normal start of Warden, and the administrator helper when it starts. Not the uninstaller's
  options (`--uninstall-check`, `--revert-all`, `--delete-data`): uninstalling must never leave a new folder
  behind. The Sandbox run found that it did (fixed: `revert::sets_up_store_at_start`);
- the first elevated save of a machine-wide change.

Before or after setup:

- Machine-wide records found in the per-user file are not used. They are written back unchanged (never
  silently discarded) and never moved in.
- A per-user `dns_backup.json` is never used for a restore, even when the store has no DNS backup.
- A store missing `machine-backup.json` pauses machine-wide changes. It never falls back to the per-user file
  and is never recreated from it.

`backup.json` format version 2: Warden 0.6 opens it read-only, so a downgrade can't overwrite records it
doesn't know.

## Clean migration from versions before 0.7.0 (`legacy`)

Maintainer design 2026-12-14; resolves A2-02 for 0.8.0 (`docs/decisions/A2-02-migration.md`). The records of Warden
0.3 to 0.6 are per-user files any program the user runs can edit, so they are **never trusted for a value to
write**. They only say what Warden might have changed; the live system decides.

**Detection.** `backup.json` with format version 0 or 1 (every record in it), machine-wide records in
`backup.json` while the protected store isn't set up (a 0.7.0 that never got administrator rights kept 0.6's
records there), and `dns_backup.json`. A 0.7.0 file (format 2, store set up) is never touched: upgrades from
0.7.0 behave as before.

**Set aside first** (`legacy::quarantine`, also run by store setup, so nothing older ever becomes a "stray"
record nobody looks at). The records are re-encoded into `legacy-backup.json`, written, read back and compared,
and only then removed from the old files (`backup.json` is deleted, or rewritten with its per-user part;
`dns_backup.json` is deleted). Files are read and deleted without following links when elevated. Damaged,
locked or newer files are left alone. A file this version would otherwise save over while it still holds
older records is refused (`backup::Backup::older_records`).

**Undo, checked against the live system** (`legacy::process`), only for a record the user chose on "Settings
from an older version" (`legacy::choose`). Since 0.9.0 this holds for per-user records too: at start Warden only
sets the records aside, settles the ones that need no change (left by rule, held by this version) and lists the
rest as waiting, so nothing is written to the PC without the user's say. "Revert everything" (all waiting records)
and the uninstaller's "undo all of them now" (`--revert-all`: this account's per-user ones) are such a say, and go
through the same checks (`legacy::Pick`):

| Record | Acts only if | Puts back |
|---|---|---|
| Registry value | the target is in the catalogue (`tweaks::restore_target_allowed`) **and** the value is still one Warden writes (`tweaks::legacy_value_rule`) | the recorded original only if the catalogue lists it (or "absent"); else the catalogue's Windows default; with neither, the value is left and named. Network adapter keys are never recreated |
| Per-user settings string (windowed games, per-app graphics) | Warden's entry is still in the string | only Warden's entry, to a known value or removed; the user's other entries stay |
| DNS | the adapter's static servers are exactly one of Warden's presets | automatic (DHCP) only. The record's servers are never applied; if it listed static servers, History and the notice show them so the user can re-enter them |
| Power plan | Warden's plan is active (High performance, or a copy named like Ultimate Performance) | the recorded plan if built in or present on the PC, else Balanced; Warden's copy is then removed |
| Per-user startup switch | it is still in the state Warden set (the opposite of the recorded original) | the original enabled state, with Warden's own bytes |
| Game priority (IFEO `CpuPriorityClass`) | the live value is still High or Above normal and matches what that version wrote (`wrote`/`pending` in the record) | the value is removed, with the keys Warden created; otherwise left and named |
| All-users startup switches, processor and page file corrections | never (no safe check) | nothing; left and named, with what the user can do |

Machine-wide restores are one `LegacyRestore` request each to the administrator helper (`legacy::LegacyOp`:
identifiers and the record's claimed original only, no lists). The helper refuses per-user values and
malformed fields, and runs the same checks itself on the live system; it accepts nothing beyond these
restores. Every restored value is read back.

**Record, retry, clean up.** Each record's result goes to History (restored, left because changed, left
because not verifiable, nothing to undo, failed with the reason); older History entries for the same target
are marked as handled. Finished records are removed from `legacy-backup.json` one by one, so a second run never
repeats or re-reports them. Failed ones stay and wait for the user to try again; nothing is tried again at
start. Only when none is left is the file deleted. If a record's result was recorded but the file couldn't be saved without it, the next start
finds that final result in History (`history::migration_resolved`: same record, recorded since the records
were set aside, not a failure) and only drops the record: no second change, History entry or notice line
(review F2). A History entry planted by another program could at most make Warden skip a record, leaving the
setting as it is, which deleting the record from the user-writable file could do anyway. The window shows
the result once ("Changes from an older version of Warden", with Review for the waiting settings); a start
with nothing new shows nothing, and the waiting settings stay on History ("Restore older settings").

**Records 0.7.0 already moved into the store (item 7).** Registry entries and DNS entries Warden 0.7.0 made
carry what Warden wrote (`written`); those moved in from 0.6 don't. Before a Revert uses an entry without it,
the migration's checks apply: registry entries are restored only while the value is still Warden's and only
to a known value or the Windows default (`legacy::screen_moved_records`). An entry Warden can't check (no
catalogue rule for the value, its live value can't be read, or an unknown original with no Windows default)
is set aside under an `older_record_unchecked:` key in the protected store's `extras`: kept for reference,
never restored by any path, and named as unresolved in the Revert's History line (review F1). Every Revert
of a registry tweak (Revert button, History undo, Revert everything, the uninstaller's `--revert-all`) goes
through `tweaks::revert_registry_records`, and Apply screens the same way before noting Warden's write, so an
unchecked original can't be adopted as this version's own. DNS entries only go back to automatic
while the adapter still uses a preset (`net_dns::restore_dns`). Limit: 0.7.0 also leaves `written` out when
saving that note failed after a change, or when the DNS change itself failed for an adapter; such rare 0.7
records get the stricter checks too. Power plan and other `extras` records can't be told apart and are used
as before (0.7.0 was a private build, used after reverting with 0.6).

## Content validation stays

Folder permissions are a second layer. Everything read from either store still goes through the same checks:

- restores only touch registry values the tweak can ever write (`tweaks::restore_target_allowed`);
- page file entries must have the shape Windows writes;
- DNS addresses and adapter GUIDs are re-validated before use;
- power plan and page file reverts check that the current value is still what Warden wrote;
- game priority records are validated per entry.

A damaged, unreadable or newer-version file is never overwritten. Machine-wide changes pause with a message;
a damaged file is copied aside once, and only when elevated.

## Elevated writes to folders users control (`safe_fs`)

An elevated Warden still writes to `%LOCALAPPDATA%\Warden` and `%TEMP%`. Every write there goes through
`safe_fs`. This covers backups, History, settings, profiles, display, driver and benchmark data, game priority
copies and the ledger, network reports, damaged-file copies, and the uninstaller's summary file. Each write:

1. holds the parent folder open without `FILE_SHARE_DELETE`, so neither it nor any folder above it can be
   renamed during the write;
2. when elevated, checks after taking that lock that the parent and every folder above it are real folders,
   not links;
3. deletes a stale temp entry without following it, then creates the temp file with `CREATE_NEW` and
   `FILE_FLAG_OPEN_REPARSE_POINT`, so anything that reappears at that name makes the create fail;
4. moves the file into place (a move replaces a link itself, never its target).

Copies and renames never replace anything. Elevated reads of the per-user `backup.json` refuse links.

These are checks made around each write, not a guarantee against every program already running under the
same account. That is why Warden's window runs without administrator rights, and why backups of machine-wide
changes live in the protected folder instead.

Exports to a file the user picks in a save dialog are not covered: that's the user's chosen path, and an
elevated save dialog is part of A2.

If the user starts the window itself as administrator, web links are copied instead of opened, so Warden never
starts the browser with administrator rights.

## Uninstall

The uninstaller (elevated) deletes only one thing itself: `{app}\presentmon`, the protected PresentMon copy Warden's helper made inside its own program folder (`installer/warden.iss`, `[UninstallDelete]`), which is removed with the program files. If the user chooses to delete Warden's data, it
runs `warden.exe --delete-data` before the program files are removed. That option:

- **Protected store:** opens it with all the checks above. If it can't be trusted, nothing in it is deleted.
  Otherwise it deletes only `machine-backup.json`, `dns-backup.json` and their `.tmp` files, by handle and
  only as ordinary files. Anything unexpected at one of those names (a link, a junction, a hard link, a
  folder) stops it, with nothing more deleted. The folder itself is removed only if it is then empty, so
  damaged-file copies are kept, and the user is told. It first takes the lock every machine-wide change
  holds, without waiting: while Warden makes a change in another signed-in account, nothing in the store is
  deleted and the user is told why.
- **Per-user folder:** locks the folder above it, checks (elevated) that every folder above is real, and
  refuses if the folder itself is a link. It then deletes the tree with Rust's `remove_dir_all`, which removes
  links inside it rather than following them.

Anything left is listed to the user. If `warden.exe` is missing or isn't the one setup installed, nothing is
checked, undone or deleted, and the user is told before anything is removed.

Before anything is removed, `warden.exe --uninstall-check` says whether changes are in effect. Only its
"nothing" (exit code 0) goes on without a word. If it can't be run, or answers anything unknown, the user is told
the check failed and asked whether to go on (default No). Deleting the data is asked separately, and keeping it is the
default. Running as another
administrator than the signed-in account, the check also reads (never writes) that account's own
`backup.json` and `legacy-backup.json`, with the folder locked and no link followed; if they hold records, or
can't be read, it answers 13 and the uninstaller suggests undoing the changes in Warden first. If it can't
tell who is signed in, it checks its own account as usual and never answers "nothing".

A silent uninstall (`UninstallSilent()`) shows no box. With changes in effect, or a check that failed, it undoes
nothing; it never asks about the data (both folders are kept as they are), and logs why. If changes are known to be in effect, it then runs
`warden.exe --uninstall-notice`, which writes one new file, `Warden was uninstalled - changes still in
effect.txt`, in the per-user folder through `safe_fs::write_new_file` (never by path from Pascal, and never
replacing anything: an existing entry at that name is left as it is). If Warden is open, a silent uninstall
logs it and stops with nothing removed, as Cancel does.

## Verification status

### What an unelevated program can do to the store

| Claim | Status | Evidence |
|---|---|---|
| The production descriptor gives an unelevated token only read and list (`0x1200a9`): no add file or folder, write attributes or EA, delete, delete child, change permissions or take ownership | **AccessCheck** | `effective_permissions_of_the_production_folder` (unelevated `0x1200a9`) |
| …and Administrators (linked admin token) get full control (`0x1f01ff`) | **AccessCheck** | same test |
| Through the parent: on this PC's real `C:\ProgramData` an unelevated token gets `0x1201bf`, with no delete child, delete, change permissions or take ownership, so it can't delete, rename or replace `ProgramData\Warden` | **AccessCheck** | `unelevated_programs_cant_remove_or_replace_the_store_through_the_folders_above_it` |
| …it *can* create folders in ProgramData, which is why squatting is checked | **AccessCheck** | same test |
| On the real `C:\` an unelevated token gets `0x1200ad`, so it can't rename or replace ProgramData | **AccessCheck** | same test |
| The unelevated token holds none of the privileges that bypass access lists (take ownership, backup, restore, security) | **Test** | `the_unelevated_token_has_no_bypass_privileges` |
| A real folder with the production access list refuses an unelevated process adding a file or subfolder | **Test** | `the_access_list_blocks_unelevated_writes` |
| Files created in the store inherit exactly the SYSTEM, Administrators and read-only entries, and the folder inherits nothing from above | **Test** (real disk) | `files_in_the_store_inherit_only_the_protected_entries` |
| A folder created by a user is rejected, even with the right access list | **Test** | `a_folder_squatted_by_a_user_is_rejected_even_with_the_right_access_list` |
| Owner and access-list rules: Administrators-owned production descriptor trusted; extra write entries, user owner, missing access list and unknown entry types refused | **Test** | `owner_and_access_list_rules` |
| The real folders above the production store meet the rules; a user folder doesn't | **Test** (reads real security) | `the_real_folders_above_the_store_pass_and_user_folders_dont` |
| A held folder and the folders above it can't be renamed or deleted | **Test** | `a_locked_folder_and_the_folders_above_it_cant_be_renamed` |

### Links, interruption, damage

| Claim | Status | Evidence |
|---|---|---|
| A junction at the store, above it, or in place of a file is refused; its target is untouched | **Test** | `junctions_at_or_above_the_store_are_refused`, `store_round_trip_temp_files_and_links_inside` |
| Hard links in the store are neither read nor deleted | **Test** | `store_round_trip_temp_files_and_links_inside` |
| Setup is all or nothing and never reuses an existing folder | **Test** | `setup_is_one_step_and_never_reuses_an_existing_folder`, `a_failed_setup_leaves_no_store` |
| Interrupted writes leave the old file intact; a leftover temp file is ignored or replaced | **Test** | `store_round_trip_temp_files_and_links_inside`, `replace_file_round_trip_and_stale_temp_entries`, `interruption_between_the_two_files_loses_nothing` |
| Elevated writes to user folders: junctions already at the temp name or the final name, or above the file, don't redirect the write | **Test** (elevated checks forced on) | `a_junction_at_the_temp_name_is_removed_not_followed`, `a_junction_at_the_final_name_fails_the_write_safely`, `a_junction_above_the_file_is_refused_when_elevated`, `reads_and_deletes_refuse_links_and_extra_names`, `copies_and_renames_never_replace` |
| Damaged, newer or missing protected files pause machine-wide changes, are never overwritten, and never fall back | **Test** | `a_damaged_protected_backup_pauses_machine_changes_and_is_never_overwritten`, `a_newer_protected_backup_is_left_alone`, `a_damaged_backup_is_reported_and_kept`, `a_store_missing_its_backup_file_pauses_and_never_falls_back` |
| Failed restores keep their records in the protected store | **Test** | `a_partly_failed_restore_keeps_its_records_in_the_protected_store` |

### Migration and fallback

| Claim | Status | Evidence |
|---|---|---|
| Older records are set aside (read back first), never moved into the store; settings and History stay | **Test** | `records_are_set_aside_then_the_old_files_are_gone_and_other_data_stays`, `store_setup_never_moves_older_records_in`, `machine_records_in_the_user_file_before_setup_are_set_aside_not_moved`, `a_06_copy_is_never_used_and_is_set_aside`, `an_older_file_is_never_saved_over_before_it_is_set_aside` |
| A planted DNS original is never applied, only shown; DNS acts only on a preset | **Test** | `a_planted_dns_original_is_never_applied_only_shown`, `dns_plan_uses_only_the_live_servers`, `listed_dns_servers_are_shown_for_every_outcome` (shown whatever the outcome: restored, left, adapter gone, failed) |
| A non-catalogue original is never written (Windows default instead, or left); a drifted live value is left; a target outside the catalogue never reaches the registry or the helper | **Test** (fake registry) | `a_non_catalogue_original_is_never_written_the_windows_default_is`, `no_known_original_and_no_default_leaves_the_value`, `a_drifted_live_value_is_left_as_it_is`, `a_target_outside_the_catalogue_never_reaches_the_registry`, `older_record_restores_are_checked_in_the_helper` |
| Power plan and per-user startup records act only on Warden's own state | **Test** | `power_plan_goes_back_only_from_wardens_plan_to_a_known_plan`, `older_startup_records_restore_only_warden_switches_with_warden_bytes` |
| A partial failure keeps the records and a retry finishes cleanly; a second run does nothing; an upgrade from 0.7.0 changes nothing | **Test** | `a_partial_failure_keeps_the_records_and_a_retry_finishes_cleanly`, `a_second_run_after_success_does_nothing`, `an_upgrade_from_0_7_changes_nothing` |
| Records 0.7.0 moved in get the same checks before a Revert | **Test** | `moved_records_get_the_same_checks_before_a_revert` |
| A result recorded before a failed save is not acted on, recorded or reported again | **Test** | `a_save_failure_after_success_is_not_reported_again`, `history_knows_which_older_records_are_done` |
| Moved-in records Warden can't check are set aside, never restored (Revert and Apply) | **Test** | `moved_records_that_cant_be_checked_are_set_aside_never_kept_for_a_restore`, `revert_never_restores_a_moved_record_it_cant_check`, `revert_restores_a_checked_moved_record_only_to_a_known_value`, `apply_never_adopts_an_unchecked_moved_original` |
| After setup, planted per-user machine records and DNS backups are never used for a restore | **Test** | `machine_records_planted_in_the_user_file_later_are_never_used`, `a_planted_per_user_copy_never_overrides_the_protected_one`, `a_per_user_copy_planted_after_setup_is_never_used`, `setup_on_a_fresh_install_closes_the_window_for_planted_records` |
| Elevated, a linked per-user DNS copy stops setup; a damaged one is left untouched | **Test** | `setup_refuses_a_linked_per_user_copy`, `a_damaged_per_user_copy_is_left_alone` |

### Read-only consumers and the uninstaller

| Claim | Status | Evidence |
|---|---|---|
| Unelevated callers never create the folder or change either store (status, History, uninstall check, damaged-file copies) | **Test** | `unelevated_callers_never_change_anything`, `unelevated_loads_change_nothing`, `unelevated_changes_to_machine_records_are_refused_and_change_nothing` |
| Uninstall deletes only Warden's files, keeps others, and stops (nothing more deleted, target untouched) at a junction or an untrusted folder | **Test** | `uninstall_deletes_only_warden_files_and_fails_closed` |
| Uninstall's per-user delete never follows links inside, refuses a junctioned folder or one above it | **Test** | `remove_tree_never_follows_links` |
| The installer runs `--init-store` and `--delete-data`, and contains no Pascal delete calls (`DelTree`, `DeleteFile` on the store, `RemoveDir`) | **Test** (script contract) + script compiles (Inno Setup, into a scratch folder) | `installer_calls_the_flags_and_reads_the_file_this_app_implements` |

### Windows Sandbox results (VM)

Run in a disposable Windows Sandbox (Windows 11 24H2, build 26100; networking, clipboard and devices off).
The repository was never mapped in, only a folder holding the test binary, the installer and the script, mapped
read-only, plus an output folder. All installs, account creation, HKLM changes and deletes happened inside
the Sandbox and were discarded with it. The Warden binaries came from a disposable copy of the repository
with the fixes below, rebuilt before each run. Inside the Sandbox, UAC is off, so the administrator is a full
administrator token. The standard-user checks therefore used a separate non-admin account (`wtest`) created in
the Sandbox and run with its own logon (`CreateProcessWithLogonW`), not a filtered admin token.

| Claim | Status | Evidence (run 4, 74 of 74 checks passed) |
|---|---|---|
| Creating the folder elevated gives the production owner and access list on disk, files inherit exactly the three entries, effective rights are full for the admin token | **VM** | `elevated_creation_is_trusted` passed elevated. Printed: folder `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;AU)`, file `D:(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;0x1200a9;;;AU)`, admin `0x1f01ff` |
| All `protected::`, `safe_fs::` and protected-store backup and DNS tests pass as administrator **and** as a standard user | **VM** | 43 passed both ways. Standard user's real rights: production descriptor `0x1200a9`, `C:\ProgramData` `0x1201bf`, Sandbox `C:\` `0x1301bf` |
| Silent install over planted Warden 0.6 data: `--init-store` creates `C:\ProgramData\Warden`, owner `BUILTIN\Administrators`, protected access list (nothing inherited), exactly SYSTEM full, Administrators full, Authenticated Users read | **VM** | `Get-Acl` and `icacls` on the real folder. `Get-Acl` lists the three allow entries in a different order; order between allow entries has no effect, so they are compared as a set |
| Migration (0.7.0 behaviour, replaced in 0.8.0): the HKLM record moved into `machine-backup.json` (with the protected marker), the HKCU record stayed in `backup.json`, a copy of the 0.6 file was kept, the 0.6 DNS backup moved in and its old file renamed aside, no `Warden.setup-*` folder left | **VM** (run 4, 0.7.0) | Real files after install. The 0.8.0 checks (store set up empty, `--migrate-older` undoes the planted HAGS change, files removed after success, settings kept, planted DNS not applied) are in `tests/sandbox/run.ps1` section 3 and **owed** |
| A standard user can read the backup but is denied: writing, overwriting, appending, deleting or renaming a file; creating a subfolder, hard link or junction inside; renaming, deleting or moving the folder; `Set-Acl`, `icacls /grant`, `takeown`; renaming ProgramData. Files, entries, owner and access list unchanged afterwards | **VM** | 15 real attempts, each denied; the expected two (read, creating an unrelated `ProgramData\Warden.setup-…` name) allowed |
| A damaged protected backup: `--revert-all` restores nothing machine-wide, the file is never overwritten, a copy is set aside | **VM** | HwSchMode stayed at the changed value |
| After setup, a record planted in the per-user `backup.json` (HwSchMode=3) and a planted per-user `dns_backup.json` are never used: the protected original (1) was restored, the planted records were kept, not deleted | **VM** (run 4, 0.7.0) | `--revert-all`, real HKLM value. Since 0.8.0 the planted `dns_backup.json` goes to the checked migration (its servers never applied); the adjusted check in section 5 is **owed** |
| Interrupted earlier operations: a half-written `machine-backup.json.tmp` is replaced by the next save; a leftover `Warden.setup-*` folder from an interrupted setup is ignored | **VM** | |
| A failed restore (DNS for an adapter that no longer exists) reports the error and keeps its backup in the store | **VM** | exit 1, `dns-backup.json` kept |
| An unelevated Warden (standard user) never writes the store, and with no store never creates one | **VM** | Hashes and file count unchanged; folder absent |
| `--delete-data` stops with exit 12, deleting nothing more, at: a junction in place of `dns-backup.json`; a file symbolic link there; the per-user folder replaced by a junction; the protected folder replaced by a junction. Every target untouched | **VM** | Victim folders checked after each run |
| A clean `--delete-data` removes the per-user folder without following a junction, a file symbolic link or a hard link inside it, then removes the emptied protected folder | **VM** | Victim files intact |
| The silent uninstall finishes and, when no protected folder existed, doesn't create one | **VM** | Failed in run 2, fixed (below) |
| A `ProgramData\Warden` created first by a standard user (with a planted HKLM record): install completes without taking it over or changing its files; revert refuses ("isn't owned by SYSTEM or Administrators"); the planted record is never applied; `--delete-data` leaves it alone (exit 12) | **VM** | Real squat by `wtest` |

**Found and fixed through the Sandbox runs** (each fix tested in a disposable copy, then rerun in the Sandbox):

1. **Every store was refused on a drive whose root gives Authenticated Users Modify** (Sandbox's `C:`, and
   commonly freshly formatted data drives). The folder-chain rule counted `DELETE` on the root. Fixed: the
   root only needs to deny delete-child, change permissions and take ownership (`ROOT_RIGHTS`); this was a
   fail-closed bug, not a hole. Test: the data-drive root descriptor in `owner_and_access_list_rules`.
2. **The uninstaller left a new `C:\ProgramData\Warden` behind.** Its elevated `--uninstall-check` /
   `--revert-all` run set the store up at start, and the silent uninstall keeps data. Fixed: those options
   don't set the store up eagerly. Test: `only_a_normal_start_or_init_store_sets_up_the_store_eagerly`.
3. **Two tests depended on how they were run.** `elevated_creation_is_trusted` checked the whole folder chain
   of a folder under the user's `%TEMP%`, which correctly fails; it now checks the folder itself (the chain is
   covered by the install run). `durable_save_round_trips` saved a record that counts as machine-wide, so it
   passed only when the test runner had admin rights; it failed on an ordinary unelevated shell, which means
   the "all tests pass" recorded for commit `f134bcd` didn't hold for that test. It now saves a per-user
   record, unelevated.

### Not yet verified

| Claim | Status | What's missing |
|---|---|---|
| The uninstaller's own prompt path: answering **Yes** to "delete data" runs `--delete-data` and shows its summary | **Test** (script contract) + **Reviewed** | The Sandbox uninstall was silent (the prompt's default keeps data); `--delete-data` itself was run directly in the Sandbox. A clickthrough of the interactive uninstall in a VM is still to do |
| Behaviour under UAC's split token (an admin user's unelevated half) | **AccessCheck** on the development PC (unelevated `0x1200a9`, linked admin `0x1f01ff`) | Sandbox runs with UAC off; the standard-user checks there used a separate non-admin account |
| Upgrading over a real installed Warden 0.6.0 (its own installer and binaries) | **VM** with 0.6-format data only | The data was planted in 0.6's format, not produced by 0.6 itself |
| A crash or power loss in the middle of setup or a save | **Test** (fault injection in temp folders) + **VM** for leftovers of interrupted operations | No process was killed mid-write in the VM |
| Directory symbolic links (`mklink /D`) inside the per-user folder | **Reviewed** + Rust documentation | Junctions, file symbolic links and hard links were tested in the VM |
| Other administrators (or SYSTEM services) are trusted to leave the store alone | **Assumption** | By design: they can change anything on the PC |
| An unelevated program holding a store file open (read, without sharing delete) makes an elevated save fail | **Reviewed**: fails safely (nothing changed, message shown); a nuisance, not an escalation | |
| A planted per-user `priority-ledger.json` can add "Ownership unclear" game priority entries | **Reviewed**: such entries are only ever forgotten, never applied to the registry | |

## How to rerun the Sandbox checks (disposable Sandbox only)

`tests/sandbox/run.ps1` installs Warden, creates a local account, changes HKLM values and deletes folders.
**Run it only inside Windows Sandbox, never on a real PC.**

1. Build: `cargo build --release`, `cargo test --no-run` (note the `unittests src\main.rs` path), then the
   installer with Inno Setup (`ISCC /DAppVersion=<version> /O<in folder> installer\warden.iss`).
2. Put `run.ps1`, the test binary (as `warden-tests.exe`) and the installer in an `in` folder; create an empty
   `out` folder. Rename the installer to `Warden-Setup.exe` (the name the other Sandbox scripts use), or
   change that name in the script.
3. Copy `tests/sandbox/warden-a1.wsb`, set its two `HostFolder` paths, and open it. The run takes about a
   minute, writes `out\results.md` and closes the Sandbox when done.
