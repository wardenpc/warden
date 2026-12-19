# Release gate: admin round trip in Windows Sandbox

**No release ships unless `tests/sandbox/release-gate.ps1` passes on the release commit.**

"On the release commit" means: the exact commit that is tagged and built for
the release, with no uncommitted changes. A pass on an earlier commit, or on a
tree with uncommitted changes, doesn't count; run it again. A run that ends
without a result (timeout, Sandbox didn't start) is not a pass.

The gate checks that every change Warden can make goes change -> verify ->
undo -> verify, and that the undo restores every value exactly (value and
registry type), through Warden's normal code: backups, History, the same
`tweaks::apply` / `tweaks::revert` the window and the administrator helper use.
All of it runs inside Windows Sandbox, a disposable copy of Windows that is
thrown away when it closes. Nothing on the PC running the gate is changed.

## Running it

From a normal (not elevated) PowerShell in the repository:

```text
powershell -NoProfile -ExecutionPolicy Bypass -File tests\sandbox\release-gate.ps1
```

It needs Windows Sandbox (Windows Features > Windows Sandbox) and no
administrator rights; it refuses to run elevated. It:

1. builds the unit-test executable (`cargo test --no-run`) and takes the path
   cargo reports for it;
2. stages it with `roundtrip.ps1` in a work folder
   (`%TEMP%\warden-release-gate\in`, results in `...\out`; `-WorkDir` to change);
3. waits if a Windows Sandbox is already running (only one can run at a time);
4. starts Sandbox with `roundtrip.wsb` (networking on, so the Sandbox has its
   Hyper-V network adapter), where `roundtrip.ps1` runs the round trip elevated;
5. waits for the result (`-TimeoutMinutes`, default 45; a run takes about
   3 minutes), prints every item and the verdict.

Exit code: **0 = PASS**, 1 = FAIL, 2 = the gate couldn't run or didn't finish
(counts as not passed). The Sandbox shuts itself down at the end. If it is
still open 3 minutes later the script says so; close its window. A Sandbox VM
that lingers after that needs an administrator to stop (`hcsdiag`); that
doesn't affect the result.

## Reading the result

`out\results-roundtrip.md` starts with the verdict, then one line per item:

- **PASS**: every check of that item passed.
- **FAIL**: at least one check failed. The item's detail says how many; the
  full log, `out\admin-test-log.txt`, shows each check under `== item ==` with
  the values read before and after. Any FAIL fails the gate.
- **SKIP**: the item can't be tested in Sandbox, with the reason. A SKIP doesn't
  fail the gate, but compare the list with the expected skips below: a new
  SKIP means something stopped being tested.

Lines marked `harness:` in the log are the test's own setup and clean-up (for
example turning offloads off so the correction has something to fix, then
putting the Sandbox's values back). A harness FAIL is a problem with the test,
not necessarily with Warden, but it still fails the gate until it is fixed.

Other files in `out`: `roundtrip-*.txt` (raw test output), `progress-roundtrip.txt`
(timestamps), `done-roundtrip.txt` (written last; its absence means the run
didn't finish).

## What it covers

`src/admin_roundtrip.rs` (`admin_roundtrip`), with `WARDEN_SBX_ROUNDTRIP=1`
and `WARDEN_ROLLBACK_TEST=1` inside Sandbox:

- Tweaks: game_mode and game_dvr_off (from both states), network_throttling,
  nagle_off, windowed_opt, power_plan, nic_rss_on.
- Debloat: every service in the catalogue and the Widgets policy.
- Corrections, each first given the problem it answers: processor boost,
  maximum processor state, energy performance preference and Wi-Fi power
  saving (on a scratch plan and on the active plan), TRIM, page file, TCP
  defaults (auto-tuning, ECN, BBR2), processor scheduling, datagram threshold,
  and network offloads (restarts the Sandbox's adapter; two values as text,
  one as a number, to check the type is kept).
- Drift: a value changed after Warden's change is detected, offered for
  Re-apply, re-applied through the normal apply path, and the undo still
  restores the value from before Warden's first change.
- Retired MMCSS: a new apply is refused; an earlier Warden's change is restored.
- A failed apply changes nothing and leaves no backup.
- Game priority, DNS switch and restore, per-app graphics preference, an
  all-users startup entry.
- Two earlier Sandbox tests: a startup entry and the power plan where a change
  made after Warden's is kept by the undo.

Expected skips (the hardware doesn't exist in Sandbox):

- `hags`: no graphics driver that reports hardware scheduling (status Unsupported).
- `nic_eee_off`, `nic_im_off`: the Hyper-V adapter doesn't offer `*EEE` or
  `*InterruptModeration`.
- `svc_fax`: the Fax service isn't installed in Sandbox.

Not covered here: the Wi-Fi hardware check of `fix_wifi_power` (the power value
itself is covered), display mode changes (no real display in Sandbox), and
debloat app removal, which isn't a round trip (Warden can't restore a removed
app; `tests/sandbox/debloat.ps1` covers it).

On a real PC, `cargo test admin_roundtrip -- --ignored --nocapture --test-threads=1`
(elevated) still runs the original items only and skips every Sandbox-only
item: those create problems on purpose and must never run outside Sandbox.

## Upgrade from 0.8.4 (before a release)

A second Sandbox check, run by hand before a release: users upgrading from
0.8.4 keep their undo records. `tests/sandbox/upgrade084.ps1` installs 0.8.4,
lets 0.8.4 itself make a set of changes, installs the version under test over
it, checks the version under test reads 0.8.4's settings, backups and History
and sees every change as applied, undoes them, and uninstalls.

What it needs (nothing is downloaded; all built from this repository):

1. A detached worktree of `public/v0.8.4` (copy `.cargo/config.toml` into it):
   run `installer\build-installer.ps1` there, then `git apply
   tests/sandbox/upgrade084-e2e.patch` and `cargo build --release --features
   e2e-window --target-dir target/e2e`.
2. The commit under test: `installer\build-installer.ps1`.
3. A second detached worktree of the commit under test with the same patch
   and the same e2e build (so the commit itself stays unchanged).
4. From a normal PowerShell:
   `tests\sandbox\upgrade084-host.ps1 -Old084 <1> -New <2> -NewE2E <3>`.
   Exit 0 = PASS. Results: `%TEMP%\warden-upgrade084\out\results-upgrade084.md`,
   with the exact values at each stage in `snap-S0..S4-*.txt`.

The patch only adds four Sandbox-only checks to the `e2e-window` build
(`warden.exe --e2e-window upgrade-seed[-user]|upgrade-verify[-user]`) and lets
that build use the helper session the script started instead of a UAC
prompt. It is never committed to `src/`. None of the checks clicks anything:
they call the window's own functions (`crate::elevated`,
`crate::history::revert`, `Settings::load/save`). Machine-wide changes: the
window runs as a standard account and the real `warden.exe --helper` is
started elevated by the script. Per-user changes: made in the window's
process by the signed-in account (Sandbox's administrator; Warden refuses
per-user changes from any other account, audit C9). The upgrade and
uninstall are the real installers; the uninstaller's message boxes are
answered by the script.

Covered: settings of both accounts (saved by 0.8.4), game_mode and a startup
entry (per-user), an all-users startup entry, network_throttling,
power_plan, a game priority and DNS (through the helper), all undone one
History entry at a time by the version under test; svc_insider and
policy_widgets are left in place and
undone by the uninstaller's "undo all" (`--revert-all`), which must be offered,
and data deletion must be offered and work. Every value is compared with its
value before 0.8.4 (registry type included) by PowerShell, independently of
Warden. Two raw differences that change no setting are allowed and listed
in the results: an empty `StartupApproved\Run` key left where none existed,
and an IPv6 `NameServer` value left empty (automatic) where there was none.
The new version's window is also started once over 0.8.4's files;
Sandbox has no GPU for it, so only data-file damage is checked there.

## When adding a change to Warden

Add it to `admin_roundtrip` in the same commit: a registry tweak to the
Sandbox list, a correction with `registry_correction` (or its own function)
and the problem it answers. A change the gate doesn't cover can't be released.
