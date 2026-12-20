# A2-02: moving 0.6 backups into the protected store

Status: **resolved in 0.8.0 by the clean migration** (2026-12-14): records of older versions are no longer
moved into the protected store. For 0.7.0, a private build only, the risk was accepted and documented
(option 1). The 0.8.0 design below replaces the move instead of filtering it.

## Resolution in 0.8.0: clean migration

Records of Warden 0.3 to 0.6 are **never moved into the protected store** and never trusted for a value to
write. `backup::ensure_store_with` now sets the store up empty, and `net_dns::legacy_backup_for_store` and the
renaming of the old DNS copy are gone. Instead (`src/legacy.rs`, details in `docs/security-model.md`, "Clean
migration from versions before 0.7.0"):

1. **Detect and set aside.** `backup.json` with format version 0 or 1, machine-wide records in `backup.json`
   while the store isn't set up, and `dns_backup.json` are copied into `legacy-backup.json` (read back and
   compared), then removed from the files this version uses. Store setup does this first, so nothing older is
   left behind as an unused "stray" record.
2. **Undo, checked on the live system.** Registry values only while they still hold a value Warden writes,
   and only back to an original the catalogue knows, "absent", or the catalogue's Windows default (else left
   and named). DNS only while the adapter still uses one of Warden's presets, and only back to automatic; the
   record's servers are shown, never applied. The power plan only while Warden's plan is active, back to the
   recorded plan if it is built in or exists, else Balanced. Per-user startup switches only while still as
   Warden set them. All-users startup switches, processor and page file corrections and game priorities have
   no safe check: left and named. Machine-wide restores go through the administrator helper
   (`LegacyRestore`), which checks again and accepts nothing beyond these restores.
3. **Verify and record.** Every restored value is read back. History gets one entry per record: restored,
   left because changed, left because not verifiable, nothing to undo, or failed with the reason.
4. **Clean up only when done.** Finished records are dropped from `legacy-backup.json` one by one; failed ones
   stay and are retried at the next start (a second run never repeats or re-reports a finished one). The file
   is deleted only when nothing is left.
5. The store is set up as before; settings, History, themes and benchmarks are untouched.
6. The window shows the result once ("Changes from an older version of Warden"). `warden.exe --migrate-older`
   runs it without the window (Windows Sandbox).
7. **Records 0.7.0 already moved in.** Registry and DNS entries 0.7.0 made itself carry what Warden wrote
   (`written`); moved 0.6 entries don't. Before a Revert uses an entry without it, the same checks apply
   (`legacy::screen_moved_records`, `net_dns::restore_dns`); registry entries that can't be checked (no
   catalogue rule, unreadable live value, unknown original without a Windows default) are set aside, never
   restored, and reported as unresolved. Power plan and other `extras` records can't be
   told apart and are used as before (0.7.0 was a private build, used after reverting with 0.6). Limit: a
   0.7.0 record also lacks `written` if saving that note failed after the change (or the DNS change itself
   failed for that adapter); such records get the stricter checks too.
8. Upgrades from 0.7.0 (format 2 file, store set up, no older files) are unchanged: nothing is set aside or
   undone.

What remains: a program running as the user can still plant a 0.6-format file at any time. It is then
treated as older records: it can only make Warden put a setting that still holds Warden's own value back to
a value the catalogue knows, set an adapter that uses a Warden preset back to automatic, or switch from
Warden's active plan to a built-in or existing plan. It can't make Warden write a value of its choosing.

## Later corrections (2026-12-14)

The steps above are tightened, because a file any user-level program can write must never lead to an
elevated write on its own:

- **The user chooses.** At start (and with `--migrate-older` or `--revert-all`) only per-user records are
  undone. Machine-wide ones (registry, DNS, power plan, per-game CPU priority) wait for the user's choice on
  "Settings from an older version" (`legacy::choices` / `legacy::choose`), which shows the setting, its
  current value and the value Warden would write. Nothing is sent to the helper before that, so there is no
  prompt at start. The notice is shown once per record (`asked` in `legacy-backup.json`); after that the
  action stays on History ("Restore older settings").
- **Per-user records wait too (0.9.0).** Until 0.8.x, per-user records (HKCU values, per-user startup
  switches) were undone at start without asking. Since 0.9.0 they wait for the same choice as machine-wide
  ones, on the same screen ("Restore" or "Leave as it is"); restoring them needs no administrator permission.
  Nothing is written to the PC at start, a failed restore waits for the user instead of being retried at the
  next start, and the notice is still shown once per record.
- **Explicit "undo everything" requests (0.9.0).** Overview's "Revert everything" also undoes every waiting
  older record (`legacy::restore_all`), and the uninstaller's "Yes: undo all of them now" (`--revert-all`)
  undoes this account's per-user ones (`legacy::run_for_uninstall`; nothing per-user when run as another
  account); machine-wide ones keep waiting there. Both are the user's own request and use the same path as
  the user's choice of one record (`legacy::process`): every check, the live value compared, a value changed
  since left as it is, each result in History, and a failed undo keeps its record.
- **Allowed sets.** `tweaks::legacy_value_rule` lists per setting the only originals that may be put back.
  No set holds a value that slows the PC down or weakens security: TRIM off, RSS off and HAGS forced off are
  never written; Windows' default (or deleting the value) is. A restore that would write the live value is
  "nothing to undo". The helper runs the same rule (`legacy::exec`).
- **This version's records win.** If the protected store holds a record for the same registry value,
  adapter, power plan or game, the older record is set aside with the reason (`legacy::held_by`, checked in
  the window and again in the helper).
- **Per-game CPU priority** (0.4 to 0.6) is listed too. Removing it deletes only `CpuPriorityClass`, and
  only while it is still the value that version wrote (High or Above normal); `PerfOptions` and the
  program's key are deleted only if left empty. Debugger, UseFilter and other values are never touched.
- **Provenance.** Records carry `origin` (`older` or `current`). Every record this version makes is
  `current` and restored with full semantics even if the note of what Warden wrote was never saved. Records
  saved before 0.8.0 have no marker and are classified once when loaded: without `written` they are
  `older` (the conservative reading of step 7 above), with it `current`. The marker is saved with the next
  change.
- **Power plan on Revert.** The plan named as Warden's copy is deleted only if it is confirmed as a copy of
  Ultimate Performance (another GUID, the same name).

## The 0.7.0 situation (kept for reference)

Warden 0.6 kept every backup record in `%LOCALAPPDATA%\Warden\backup.json`, a file the signed-in user (and
any program the user runs) can edit. The first time 0.7 ran with administrator rights, the store was set up:
`backup::ensure_store_with` read that file and moved the **machine-wide** records into
`%ProgramData%\Warden`, the protected store, as they were. It did the same with 0.6's DNS backup
(`net_dns::legacy_backup_for_store`). Nothing checked that Warden really made those changes, so a program
running as the same user before the first elevated start of 0.7 could plant "originals" that an elevated
Revert later wrote (a DNS server of its choice, HKLM tweak data, a power plan GUID). Severity Low, but a real
gap in the privilege boundary.

Options considered then: 1. accept and document (chosen for 0.7.0, private use only); 2. a consistency filter
on the move (recommended then, not implemented); 3. don't migrate. The 0.8.0 design
above goes further than option 2: nothing is moved, and older records are undone only after the same kind of
live check.
