# Warden's administrator helper (A2)

Status: implemented (0.7, 2026-12-13). Verified in Windows Sandbox with UAC off and on, as a standard user
and as an administrator; independently reviewed, with findings fixed or documented. Provisionally closed:
see "Remaining gaps".
Companion to `docs/security-model.md` (A1, the protected store) and `docs/security-audit-v0.7.md`.

Evidence tags as in `docs/security-model.md`: **Test** (automated, unelevated), **AccessCheck**,
**VM** (Windows Sandbox), **Reviewed**, **Assumption**, plus **Doc** (Microsoft documentation).

## The problem

Before 0.7, "Restart as admin" restarted the whole window as administrator: the interface, file
dialogs, benchmark and sensor CSV parsing, report exports, browser links, Explorer, the network tools,
everything (audit A2). Any bug in any of that ran with administrator rights. With a standard user typing an
administrator's password, it also ran in the administrator's profile, so per-user tweaks, History and
settings landed in the wrong account.

## What changed

- **The window always runs as the signed-in user.** There is no "Restart as admin" any more.
- **Changes that need administrator rights go to a helper**: `warden.exe --helper`, started through
  Windows' normal prompt the first time such a change is made. It has no window. It ends when Warden
  closes, after 5 minutes without a request, 30 minutes after it started (between requests; audit
  A2-04), or when the user presses "End admin permission" in the
  sidebar (shown, with "Admin permission active", while it runs).
- **Per-user changes never go to the helper**: HKCU tweaks (Game Mode, Game DVR, windowed games), per-app
  graphics preferences, the user's own startup entries, display modes. They run in
  the window's own account, as they always should have.
- **Flushing the DNS cache** is tried in the window first. Newer Windows versions only let an administrator do
  it; when Windows refuses, the helper does it with one fixed command.
- Started as administrator anyway (right-click, or by the installer and uninstaller options), Warden runs
  every change in its own process as before, and the sidebar says it doesn't need to be.

## Choosing the mechanism

| Option | Prompt | Running when idle | Can another program of the user trigger it silently? | Verdict |
|---|---|---|---|---|
| **On-demand helper via UAC ("runas"), private pipe** | Once per session | No | Only while a session the user approved is open, and only Warden's fixed operations | **Chosen** |
| Windows service (SYSTEM) with an IPC interface | Never after install | Yes, or pipe-triggered | Yes, at any time, with no prompt | Rejected: a permanently reachable SYSTEM interface is the classic source of privilege-escalation bugs (Visual Studio, TinyWall, Citrix and Avira cases in the notes), and it contradicts "lightweight" |
| COM Elevation Moniker | Once per activation | No | As the chosen option | Rejected: same security, needs HKLM COM registration and much more code |
| Scheduled task "run with highest privileges" | Never | No | Yes: in effect a silent UAC bypass (compare the SilentCleanup task bypass) | Rejected |
| Keep "Restart as admin", harden the elevated window | Once | n/a | No | Rejected: the whole interface stays elevated, the wrong-profile problem stays |

**Doc**: Microsoft's own `sudo` uses the same on-demand pattern and warns that the unelevated-to-elevated
connection can be driven by other processes of the user; Windows Terminal refused mixed-elevation tabs for
that reason. That warning shapes the rest of the design.

## Threat model

**Microsoft does not treat UAC as a security boundary** (**Doc**: MSRC servicing criteria; Russinovich).
Any program running as the user can take over Warden's window (inject code into it, drive it) and so talk
to a running helper. **The design therefore assumes the window is compromised and the helper trusts no
request.** What such a program gains is bounded to:

> while the user has a helper session open (they approved Windows' prompt in the last few minutes, or
> Warden is open with a session), applying or reverting Warden's own catalogue tweaks, switching DNS to one
> of Warden's listed providers or back, adding or removing Warden's CPU priority entries (High or Above
> normal) for a named program, disabling or re-enabling all-users startup entries Windows lists (never
> protected ones), emptying the DNS cache, running the Windows checks, running a repair the helper's own check
> found needed, and creating a restore point.

Every one of those is something the user could do in Warden with one click and undo from History, and
each is recorded in History. (Emptying the DNS cache changes no setting:
Windows fills it again by itself.) None can run a program, write an arbitrary registry value or file, choose a
DNS server address, or touch another account's data.

Windows 11's **Administrator Protection** (off by default; turned on by Microsoft's security baselines
from late 2026; **Doc**) makes elevation a real boundary and runs elevated processes as a separate hidden
account with its own profile. The design matches what Microsoft asks of apps there: elevate per task, keep
the elevated part small, don't share files between the two sides (below).

### Who can reach the helper

| Path | Defence | Evidence |
|---|---|---|
| Connect to the pipe from another unelevated program (including the user's own) | The pipe's access list admits only SYSTEM and Administrators. In an unelevated token Administrators is deny-only, so the connection is refused (error 5), even for the pipe's owner, whose implied right to change the access list is removed (owner-rights entry) | **Test** on this PC; **VM** as admin (allowed) and as a standard user (denied) |
| Create the pipe name first (squatting) | The window creates the pipe under 128 random bits **before** starting the helper, as the only instance (`FILE_FLAG_FIRST_PIPE_INSTANCE`); a second instance fails | **Test** |
| From another computer | `PIPE_REJECT_REMOTE_CLIENTS` | **Reviewed** |
| Pose as the helper to the window (to fake results) | Only an elevated process can connect, and the window checks the connected process is the one Windows started for it | **Test** (process id), **VM** |
| Point the helper at another pipe | The helper builds the name itself from exactly 32 hex digits, checks that the pipe belongs to the process named on its command line, and opens it with identification-level impersonation only, so a fake server can't act as the helper | **Test**, **VM** |
| Start the helper without elevation, with bad arguments or with the test-store override | It exits at once (codes 20, 21, 22) and changes nothing | **VM** |
| Oversized or malformed messages | Messages over 256 KiB are refused before allocation (the helper ends the session); anything that isn't a current-version request from the closed list is answered "malformed" and changes nothing (`deny_unknown_fields`, no extra fields) | **Test**, **VM** |

### What a request can do

The helper accepts exactly these (`helper::Request`), checks them, then runs the same backend code as
before, with all of its own checks (A1 store, `restore_target_allowed`, value validation, read-back and
roll-back, History):

| Request | Helper's own checks before the backend |
|---|---|
| ApplyTweak / RevertTweak `{id}` | Catalogue id (revert: active, retired or graphics preference id); never a per-user tweak |
| SetDnsPreset `{preset}` | A provider name from Warden's list; the addresses come from that list. The old interface took any address list. |
| RestoreDns | Backup only from the protected store |
| SetGamePriority `{exe, high}` | File name rules and blocked list in the backend; only High or Above normal. The window checks the program is x64 (it reads the file); the helper is never given a path for this request. |
| RemoveGamePriority / ForgetGamePriority `{exe}` | Backend ownership rules |
| SetStartup `{id, enabled}` / RestoreStartup `{id}` | All-users locations only; the backend re-reads the entry and refuses protected ones |
| Repair `{job}` | Checks always; a repair only if **this helper's own** check found it needed. The old code trusted `windows-checks.json` in the user's folder, which any program could edit to unlock a repair. |
| CreateRestorePoint `{description}` | Backend filters the description |
| LegacyRestore `{op}` (0.8.0, clean migration from Warden versions before 0.7.0, `legacy::LegacyOp`) | Machine-wide only (an HKCU value is refused); every field within the limits, no lists. Registry: acts only on a catalogue target whose live value is still one Warden writes, and writes only an original the catalogue knows or the Windows default, then reads it back. DNS: only an adapter id; set to automatic only while the adapter uses one of Warden's presets. Power plan: switches back only while Warden's plan is active, to a built-in or existing plan or Balanced. Game priority (Warden 0.4 to 0.6): removes the IFEO value only while it is still High or Above normal and matches what that version wrote. The answer is the outcome (restored, left, nothing to undo, failed); History is written by the window |
| StagePresentMon `{source}` (builds with auto-benchmarking only; refused with a message in every other build) | The one request that takes a path: the PresentMon file the user chose (`path_field` limits). The helper copies it into Warden's protected folder only if its SHA-256 is on the tested Intel allowlist (`helper/pmtrust.rs`, empty today), and never runs it here. The user's original is never changed |

Every string field: non-empty, at most 260 characters, no control characters.

### Rules for any new request (1.0 policy)

The elevated-utility vulnerabilities published in 2025 (ASUS, MSI, Acer and Razer system utilities) all came
from a privileged component that trusted its caller: a verb that took a path, URL or command line, a check
done on the client side, or a check followed by a use the client could change in between. Warden's helper
avoids each of these by design. To keep it that way, a change to `helper::Request` must follow these rules,
and a reviewer checks them before it merges:

1. **No generic actions.** No request runs a command line, opens a URL, or writes a registry path, file
   path or value the window chose. A request names an item from a list compiled into Warden (a catalogue
   id, a preset name, a startup entry id), and the helper looks up what that item means.
2. **Every check is in the helper.** The window may check too, for a better message, but the helper never
   relies on it. Anything the helper reads to decide (backups, earlier check results) comes from the
   protected store, never from the user's folder.
3. **No check-then-use on anything the user can change.** The helper re-reads the state it acts on and
   acts through handles or link-safe writes (`safe_fs`), not by re-opening a path it checked earlier.
4. **The one path exception stays the only one.** `StagePresentMon` takes the file the user chose, copies
   it into the protected folder and checks the copy's SHA-256 against the allowlist; it never runs it
   there. A second request that takes a path needs the owner's approval and a threat-model update.
5. **Every new request type** gets a threat-model entry (`reports/` threat model, private), negative tests
   for malformed and out-of-range fields, and a Windows Sandbox run with UAC on.

### The helper never uses per-user files ("sealed")

After setting up the protected store at start (empty; since 0.8.0 records of Warden versions before 0.7.0
in its own account's files are set aside for the clean migration, never moved in), the helper seals itself.
Before it seals, the folder it reads those older records from (and moves them out of) is not taken from
`%LOCALAPPDATA%`, which any program the user runs can redirect: since 0.8.2 it comes from Windows'
known-folder list (Local AppData), and it must be a real folder, not a link of any kind, whose actual location on
disk (every link above it resolved) is inside the profile folder of the account the helper runs as, which
Windows reads from its profile list. Its owner is not what counts: versions before 0.7 ran as
administrator, so their folder is often owned by Administrators. Otherwise the helper uses the sealed location below, so the migration finds
nothing and the store is set up empty (no error, nothing retried). Known limit: the check is made on the
folder's path, so a program that swaps a link in a folder above it in the moment between the check and the
migration could still point the helper elsewhere. That needs the user to approve the helper's UAC prompt
for that moment, and the helper only ever touches Warden's own fixed file names there. Once sealed:

- per-user backup records are not read; saving one is refused;
- the per-user data folder resolves to `\\?\GLOBALROOT\Device\Null\Warden`, so any per-user read finds
  nothing and any write fails rather than landing in another account's profile;
- History records are returned to the window, which writes them in its own account; the priority side copy
  and the Windows check results are likewise written by the window;
- once sealed it never sets the store up (that would leave this account's older records behind, not set aside).

That covers a standard user typing an administrator's password, and Administrator Protection, where the
helper runs as another account.

## Trade-offs

- **One prompt per session, not per change.** A prompt per change would be safer against a compromised
  window but makes a 20-tweak profile 20 prompts. The session ends after 5 idle minutes or when Warden
  closes, and the sidebar shows it with an "End admin permission" button.
- **A running session can be driven by other programs of the user.** That is the confused-deputy risk of
  this pattern. It is bounded to the list above. The previous design had no such risk only because its
  elevated window was itself the target: Windows' UIPI blocks most input to it, but the whole window ran
  elevated, with far more surface.
- **The prompt names warden.exe.** Unsigned (D1 undecided), Windows shows "Unknown publisher".
- **The window and helper are the same executable**, so they can't drift apart; the helper path is a
  separate entry point with no window code running. Since 0.8.2 the helper requires it: it serves a pipe
  only if the process that created it is the window named on its command line *and* that process runs the
  same program file as the helper (compared by file identity, volume and file index, not by path text).
  A copy of warden.exe elsewhere, or a development build, is a different file and is refused.

## Verification

### Automated (unelevated, this PC)

| Claim | Status | Test |
|---|---|---|
| The production pipe access list refuses an unelevated process, including the pipe's owner | **Test** (error 5) | `the_production_access_list_admits_only_elevated_processes` |
| One instance only; a squatted name fails | **Test** | `a_second_instance_or_squatted_name_is_refused` |
| Round trip over a real pipe; both sides identify each other's process | **Test** | `round_trip_over_a_real_pipe_and_the_client_is_identified` |
| A helper that never connects doesn't hang the window | **Test** | `a_helper_that_never_connects_or_exits_does_not_hang_the_window` |
| Names only from 32 hex digits; oversized frames refused before allocation | **Test** | `names_come_only_from_32_hex_digits`, `framing_refuses_oversized_messages_before_allocating` |
| Per-user tweaks, addresses as DNS, user startup entries, unknown or smuggled fields, other versions: refused before any backend runs | **Test** | `tweaks_outside_the_catalogue_or_per_user_are_refused`, `dns_takes_preset_names_never_addresses`, `startup_changes_only_for_all_users_entries`, `malformed_unknown_or_other_version_messages_change_nothing` |
| Repairs only after the helper's own check found them needed | **Test** (mock runner) | `repairs_need_the_helpers_own_check` |
| Sealed: per-user backup neither read nor written, per-user records refused, History returned, store never set up | **Test** | `sealed_the_helper_never_reads_or_writes_per_user_files`, `sealed_the_helper_never_sets_up_the_store` |
| Unelevated, every machine-wide change becomes exactly one request and nothing runs in the window; per-user ones never do | **Test** | `unelevated_machine_changes_become_requests`, `routing_per_user_stays_machine_wide_goes_to_the_helper` |
| The helper's History records are written in the window's account | **Test** | `history_from_the_helper_is_written_in_this_account` |
| The helper serves only a window running its own program file: a pipe made by another program (PowerShell) with the right name and pid is refused; the comparison is by file identity (a copy, another program, a folder or a missing file never match) | **Test** | `the_helper_refuses_a_pipe_made_by_another_program`, `the_window_must_run_the_same_program_file`, `the_helper_refuses_a_pipe_not_made_by_its_window` |
| Before sealing, the per-user folder must be a real folder whose actual location is inside the helper account's profile; otherwise the migration finds nothing and finishes without an error | **Test** | `the_pre_seal_folder_must_be_a_real_folder_in_the_profile`, `a_refused_folder_makes_the_migration_find_nothing` |
| The `e2e-window` Sandbox feature is never enabled by the installer build scripts | **Test** | `release_builds_never_enable_the_e2e_window` |

### Windows Sandbox (VM)

Two scripts in `tests/sandbox/`, run with the installer and test binary built from this code (Windows
11 24H2 Sandbox, networking off). Copy `warden-a1.wsb`, point its folders at a staging folder, and set
the logon command to the script.

Since 0.8.2 the helper serves only a window that runs its own program file, so the window side of the
working sessions can't be the test binary any more. The `in` folder also holds `warden-e2e.exe`, a
Sandbox-only build (`cargo build --release --features e2e-window --target-dir target/e2e`) whose only
addition is `warden.exe --e2e-window <check>`, the window-side checks (it sends requests, as the window
does when you click; the helper code is unchanged, and the command refuses to run outside Sandbox). The
scripts write it into the installed `warden.exe` (same file, same permissions) for those sessions and put
the release build back afterwards. `a2.ps1` first checks with the *release* build that a window that isn't
warden.exe (the test binary, with its own pipe and pid) is refused: the helper exits 22 without answering,
and a launch from the test binary changes nothing. The installer build scripts never enable the feature
(tested). The updated scripts have not been run in Sandbox yet; the results below are from 0.8.1.

**`a2.ps1`, UAC off** (Sandbox's default). **51 of 51 checks passed** on the final build (2026-12-13):

| Area | Checked |
|---|---|
| Unit tests | All `helper::` and `elevated::` tests pass as the administrator and as a standard account (`wtest`); the production pipe access list admits the elevated process and refuses the standard one (error 5) |
| Real helper, real pipe | The window runs as `wtest` (unelevated); the installed `warden.exe --helper` runs elevated as the *administrator*: the over-the-shoulder case. The window's own account can't open its pipe; the helper's process id matches; nothing else can connect after it |
| Operations | HAGS (HKLM) applied and reverted from the protected store, History records returned and correct; game priority set and removed |
| Refusals | Per-user tweak, DNS by address, unknown operation, smuggled registry path, repair without the helper's own check, the user's startup entry, blocked program, path as program name, other protocol version: all refused, nothing in History, HKLM unchanged |
| Framing | An oversized length: the helper ends the session |
| Sealed | The administrator's per-user Warden files unchanged (hash of the folder); nothing created in `wtest`'s profile |
| Bad starts | Unelevated (exit 20); missing, malformed or path-like token, bad pid, extra argument (21); no such pipe (22); test-store override set (21) |
| Launch path | `ShellExecuteEx` "runas", one session for two requests, ended on request, no helper left running |
| Install and uninstall | Silent install sets up the store; silent uninstall completes |

**`a2-uac.ps1`, UAC on.** Phase 1 installs Warden and turns UAC on, then the Sandbox restarts.
Windows is set to answer its prompt itself, because the test tools can't click inside the Sandbox
window. **All checks passed** (read from its log by hand at the time). Since 0.7.0 (audit T-03) the
script scores itself like the other Sandbox scripts: PASS or FAIL per check in `results-uac.md`, each
expected `E2E PASS` line required, "0 passed" counted as a failure, phase-1 failures carried over the
restart, and `done.txt` with `DONE failures=N` at the end. The scored version has not been run in
Sandbox yet.

| Case | Result |
|---|---|
| Administrator, Warden's window unelevated (a task with "run with limited rights"), prompt approved | The window confirmed it was unelevated; Windows elevated the helper; HAGS applied and reverted; one helper for both; ended on request |
| Standard user, elevation refused by policy | Windows showed "Your system administrator has blocked this program" (seen on screen in a manual test); after OK, Warden reported "Windows didn't give Warden administrator permission … nothing was changed" (error 1223, the same as a cancelled prompt); no helper left running |

## Remaining gaps

| Gap | Why it stays | Impact |
|---|---|---|
| Other programs of the user can drive an open helper session | Inherent to any unelevated-to-elevated design (Microsoft's sudo warns of the same); UAC isn't a boundary | Bounded to the operations in "Threat model", all recorded in History and undoable |
| Any program of the user can start `warden.exe --helper` itself and get the same prompt | Same as any program asking for elevation; the pipe and process checks stop it from talking to *Warden's* window, not from asking Windows | Since 0.8.2 a helper started this way serves nobody: it checks that the process that created the pipe runs the same program file as itself (file identity, not path text), so another program's own pipe is refused and the helper exits. What remains is the gap in the row above: a program that can inject code into, or duplicate handles from, the real Warden window can still drive that window's live session, within the same fixed set of operations (catalogue tweaks, debloat items, DNS presets, startup toggles, DISM/SFC, power plan restore, IFEO priority) |
| History is lost if the helper's reply never arrives (it crashed after changing something) | The change and its backup are in the protected store; only the History line is missing | "Revert everything" still restores it; the window says to check the current state. A pending-History file in the store would close this |
| The helper doesn't check that a program is 64-bit before a priority entry | The helper is never given a path (it would have to open a file the user chose, as administrator); the window checks | A driven session could set High or Above-normal priority for a non-blocked program name; recorded and undoable |
| A standard user typing an administrator's password: Warden 0.6 records in the *standard user's* files are not moved into the store | The helper sets the store up from its own (the administrator's) files, as every elevated start did before | Machine-wide changes made by 0.6 in that account can't be undone from Warden 0.7; rare (0.6 needed "Restart as admin" too) |
| Denial of service: a program of the user can hold the CPU, kill the helper, or fill the window's pipe slot with nothing | No defence against the same user | Changes fail with a message; nothing half-done beyond what the backend itself rolls back |
| The UAC prompt's own buttons were not clicked in testing | Sandbox's window can't be driven by the test tools; Windows was set to answer the prompt itself (approve for an administrator, refuse for a standard user) | Both answers are tested; the dialog itself is Windows' |
| Under Administrator Protection (separate elevated account) | Not testable in Sandbox (feature off) | The sealed mode is designed for it; untested |
| Unsigned prompt ("Unknown publisher") | D1, a separate decision | Users can't tell Warden's prompt from an impostor's by publisher |

### Independent audit fixes (2026-12-13)

- **Tools started by Warden get a clean environment (M2).** `util::tool_command` clears the inherited
  environment and sets a fixed list built from Windows' folder APIs (`util::tool_env`): no `COR_*`,
  `COMPLUS_*`, `DOTNET_*`, user `PATH` or user `PSModulePath`. `PSModulePath` is the two administrator-only
  module folders, and every PowerShell script starts by setting it again (`util::powershell_prelude`), in case
  PowerShell adds the per-user folder itself. Elevated, temporary files go to `C:\Windows\Temp`. Sandbox:
  a `DnsClient` module planted in the account's Documents and `COR_ENABLE_PROFILING=1` didn't reach Warden's
  PowerShell; the command resolved to the System32 module.
- **The test switch is gone from release builds (M3).** `WARDEN_TEST_INSTANCE` only works in builds made
  with `--features test-instance` and never in an elevated process (`util::test_instance`). Sandbox: an
  elevated `--init-store` with the variable set and `LOCALAPPDATA` pointed elsewhere still set up the real,
  Administrators-owned store.

## Independent review (2026-12-13)

A separate reviewer read the code (not this document) and found no way for an unelevated program to
reach the helper or make it do more than the listed operations. Its findings and what was done:

| # | Finding | Severity | Outcome |
|---|---|---|---|
| 1 | The window froze during every helper request, the UAC prompt included: the sidebar's status check waited on the lock the request held | Medium | **Fixed**: the status check never waits (`try_lock` plus a flag); "End admin permission" does nothing mid-request |
| 2 | History lost if the reply never arrives | Medium | **Documented** (gap above); the change stays undoable through "Revert everything" |
| 3 | The idle exit could fire in the instant a request started, stopping a change halfway | Low | **Fixed**: exit and the start of a request share one lock; test `idle_exit_waits_for_a_running_request` |
| 4 | "Per-user" depended on a live HKCU read, and the helper only refused tweaks that were *wholly* HKCU | Low | **Fixed**: windowed-games is per-user by name; the helper refuses any tweak touching HKCU or whose targets can't be worked out; test `no_tweak_mixes_this_users_hive_into_a_machine_change` |
| 5 | The helper accepts any allowed program name for a priority entry | Low | **Documented** (gap above) |
| 6 | The Null device may accept and discard writes rather than refuse them | Info | **Confirmed safe and documented**: comment corrected; test `sealed_per_user_paths_keep_nothing` shows nothing can be read back |
| 7 | Standard user typing an administrator's password: their 0.6 records aren't moved | Info | **Documented** (existed before A2) |
| 8 | A Warden window started as administrator still unlocked repairs from the user-editable check file | Info | **Fixed**: an elevated window uses only checks it ran itself, like the helper |
| – | A crashed worker thread would lock every later request out until restart | Suspicion | **Fixed**: the lock recovers |
| – | The prompt has no owner window, so it can open behind Warden | Suspicion | **Fixed**: the prompt (and Windows' "blocked" message) is owned by Warden's window. Not checked on screen |

## The install folder (A3)

The helper and the uninstaller run `warden.exe` as administrator **from its install folder**. If another
account can change that folder (replace `warden.exe`, put a DLL beside it, or rename the folder or one above
it and put another in its place), its code runs as administrator the next time the user approves Warden's
prompt. Program Files is safe by Windows' own permissions. A custom folder such as `D:\Warden` usually
isn't: new folders on most drives let every user modify them.

**Lock first, never re-lock** (`src/protected/install_dir.rs`, `installer/warden.iss`). Every step runs
setup's own copy of `warden.exe` from its private temporary folder, never one from the install folder.

1. **Folder page** (interactive installs; `--check-install-dir`, read-only). A folder is refused unless:
   - it's on one of the PC's own fixed drives (not a network share or removable drive);
   - it's named `Warden`, so setup never changes the permissions of a folder holding other files;
   - the folder above it exists (one setup created on the way would get the drive's defaults, which
     usually let any user rename it), and that folder and every one above pass the protected store's check
     (A1): real folders, owned by SYSTEM or Administrators, and no other account may delete, rename or take
     control of them;
   - if it exists already, it already passes the full check in step 3: in practice, an earlier locked
     install.
2. **Just before copying files** (all installs, silent too; `--prepare-install-dir`): the same check, then
   the folder is **created with an administrators-only access list** (owner Administrators; SYSTEM and
   Administrators full control; everyone else read and run). Every file setup writes inherits it, so there's
   no moment when another account could write there. Setup never changes the permissions of an existing
   folder or file: another account could already hold it open with rights that survive the change.
   Refusing here installs nothing (setup exit code 7).
3. **After copying** (`--verify-install-dir`): the folder and every file in it must pass:
   - only setup's own files (`warden.exe`, `README.txt`, `unins###.exe/.dat/.msg`);
   - no links, and no hard links to a file elsewhere;
   - only SYSTEM, Administrators or TrustedInstaller can change any of them;
   - nothing above can be renamed or replaced.

   Only then does setup set up the protected store (`--init-store`). On failure it skips that and says why.
4. **Before starting the helper** the window runs the same check on its own folder. If the check fails, it
   doesn't start the helper, says why, and asks the user to uninstall and reinstall. This is a backstop: it
   stops a genuine Warden from asking for elevation from an unsafe folder, not a `warden.exe` that was
   already replaced.

| Claim | Evidence |
|---|---|
| Name, drive, parent and allowed-file rules; network paths refused | **Test** `only_setups_own_files_are_allowed`, `name_drive_and_parent_rules` |
| A folder an ordinary account made is refused, and never re-locked | **Test** `a_user_made_folder_is_refused_and_never_relocked` |
| Program Files as Windows ships it passes | **Test** `program_files_passes`; **AccessCheck** on this PC: the installed `C:\Program Files\Warden` passes, a folder in Documents is refused ("isn't owned by SYSTEM or Administrators") |
| Setup locks first, runs every step from its own copy, and verifies before `--init-store` | **Test** `setup_locks_first_and_runs_checks_from_its_own_copy` |
| End to end | **VM** `tests/sandbox/a3.ps1`, **32 of 32** (below) |

Sandbox results (`a3.ps1`, final build, UAC off; a standard account `wtest` probes each folder by trying to
add a DLL, replace `warden.exe` and rename the folder):

| Area | Checked |
|---|---|
| Program Files and `C:\Warden` | Installed silently; `wtest` can do none of the three; `C:\Warden` has no inherited permissions and `warden.exe` carries the folder's locked ones from the moment it was written; the helper starts from both |
| Refused before installing | Not named Warden; folder above missing; parent made on `C:\` (inherits "users can modify"); parent under `C:\Users\Public`; an existing `C:\Warden` holding a foreign DLL; a network path. Silent installs into them exit 7 and install nothing |
| `verify` in a locked folder | Refuses a foreign file and a hard link to a file elsewhere; passes again once they're gone |
| Loosened after install | Warden refuses to start the helper; reinstalling over it is refused; after uninstalling, a fresh install is locked and the helper starts |
| Made in advance by `wtest` | Folder page and silent setup refuse it; its owner and permissions are untouched |
| Silent installs never wait | Every install has a 90-second limit. A first run found the folder-page check showed an unsuppressible message box during a silent install. Fixed: that check runs only in the visible wizard; silent installs refuse through Inno's suppressible path (seen in the setup log) |

**Independent review (A3).** A separate reviewer read the first version. It locked the folder *after* setup
had written the files, and from the installed `warden.exe`. Its findings and what was done:

| # | Finding | Severity | Outcome |
|---|---|---|---|
| 1 | Another account could write in a new folder until the lock, and setup then ran that `warden.exe` elevated to do the lock | High | **Fixed**: the folder is created locked before any file is written; every step runs setup's own copy |
| 2 | `secure`/`verify` didn't limit which files were there, so a planted DLL would be locked in and passed | High | **Fixed**: `verify` allows only setup's own files |
| 3 | A folder another account made in advance could be held open with rights that survive re-locking | High | **Fixed**: setup never re-locks; an existing folder must already pass `verify` |
| 4 | Elevated steps continued after a failed lock; the uninstaller runs `{app}\warden.exe` without checking | High | **Fixed** for setup (`--init-store` only after `verify`, from setup's copy). **Gap** for the uninstaller (below) |
| 5 | Hard links not refused: locking could change another file's permissions | Medium | **Fixed**: refused; nothing is re-locked any more |
| 6 | A silent install reported success with an unlocked folder | Medium | **Fixed** by locking first; a failed `verify` is logged and skips `--init-store` |
| 7 | The reason file could be read from a different TEMP than the one written (SYSTEM installs) | Low | **Fixed**: setup passes a path in its own private temporary folder |
| 8 | Network and removable locations accepted | Low | **Fixed**: local fixed drives only |
| 9 | 0.6 installs in an unsafe custom folder can't be upgraded in place | Low | **By design**: setup says to uninstall first (below) |
| – | Setup's temporary copy of `warden.exe` runs elevated from `{tmp}` | Suspicion | **Resolved**: Inno Setup 6.5+ uses random names from a secure generator and, under SYSTEM, the private `C:\Windows\SystemTemp`; otherwise the installing account's own TEMP |

**Remaining gaps (A3)**

- **The uninstaller trusts the folder it uninstalls.** It runs `{app}\warden.exe` elevated to undo changes
  and delete data. Since 0.7 that folder is locked from creation, but a **0.6 install in an unsafe custom
  folder** stays exposed until it's uninstalled. Nothing outside the folder could check it.
- **0.6 installs in an unsafe custom folder** can't be upgraded in place. Setup refuses and says to uninstall
  first; the helper won't start from such a folder either.
- **Running Warden from a build folder** (developers) works only elevated: the helper refuses folders the user
  can change. That's intended.

### The uninstaller (independent audit M1, 2026-12-13)

The uninstaller used to run `{app}\warden.exe` elevated (`--uninstall-check`, `--revert-all`,
`--delete-data`) without checking it. In a folder another account could write, that ran their program as
administrator; the red team reproduced it in Windows Sandbox.

Now setup, after the folder check passes, records the SHA-256 of its own copy of `warden.exe` in
`HKLM\Software\Warden\Install` (only administrators can change it), and only if the installed file matches
that copy. The uninstaller copies `{app}\warden.exe` into its private `{tmp}` (random name; Inno 6.6+), hashes
the copy and runs it only if the hash matches, with `{tmp}` as its working directory, so nothing planted beside
the installed file (a DLL, `warden.exe.local`) is loaded. Without a match it runs nothing, says so, and leaves
Warden's changes and data as they are. The record is deleted at the end of the uninstall.

Sandbox (`tests/sandbox/audit-fixes.ps1`, 20/20 with the unit suite): the record matches the installed file
and only administrators can change it; an intact install uninstalls through the checked copy; a `warden.exe`
replaced by a standard user in a loosened folder is never run, and the uninstall still completes silently;
with a DLL and `warden.exe.local` planted beside it, the copy runs from the private folder.

Limit: in a folder other accounts can write, `unins000.exe` itself could be replaced, and Windows starts it
from there. Warden can't protect an uninstaller started from such a folder; 0.7 never creates one (the folder
is locked before anything is written), so this only concerns a 0.6 install in an unsafe custom folder.
