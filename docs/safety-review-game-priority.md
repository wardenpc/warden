# Safety review: per-game CPU priority (v0.3.0 implementation)

Reviewed for v0.4 planning. Scope: every path that creates, modifies, verifies or
removes the per-game priority setting (`src/tweaks.rs` game-priority section,
`src/backup.rs` registry helpers, `src/history.rs` dispatch, `src/revert.rs`).

**Verdict: does not meet the required boundaries.** One requirement fails on a
fact about Windows itself (not fixable in code); eight fail in the
implementation (fixable). Work on this feature is stopped pending a decision.

## Requirement 1: "documented mechanism" FAILS (not fixable in code)

Microsoft does not publish documentation for `PerfOptions\CpuPriorityClass`.
IFEO as a key is documented for debugging scenarios (Debugger, GlobalFlag),
but the `PerfOptions` subkey and its values are known only from community
observation (Process Monitor traces, forum posts, third-party tools) and a
user-contributed Microsoft Q&A answer, which is not official documentation.
Value meanings (1 Idle, 2 Normal, 3 High, 4 Realtime, 5 Below normal,
6 Above normal) come from those community sources; one forum report says the
Realtime value is not honoured. Windows has respected the setting since at
least Vista in practice, but Microsoft could change or drop it without notice,
and its exact behaviour is not specified.

Sources: community gist (HelderMagalhaes/899766e7…), Microsoft Q&A
4362251 (user answer), mygreenpaste blog (2008), ElevenForum thread 45632.

## What the code does correctly

- Never enumerates, opens, or touches a running process. Windows applies the
  value itself when the exe starts.
- Writes exactly one value: `HKLM\…\Image File Execution Options\<exe>\PerfOptions\CpuPriorityClass`
  (64-bit registry view). Never writes Debugger, GlobalFlag, MitigationOptions
  or any other IFEO value.
- Records what existed before (whether the exe key and PerfOptions key existed,
  and any previous DWORD value) and saves that record *before* writing.
- Removal restores the previous value or deletes only Warden's value, and
  deletes a key only if Warden created it and it is now completely empty.
- Refuses a pre-existing value of an unexpected type (string, binary, QWORD).
- Blocks core Windows, security, anti-cheat executables and warden.exe.
- Requires administrator rights; validates the exe name (no paths, wildcards,
  control characters).

## Implementation failures (fixable)

| # | Requirement | Problem | Fix |
|---|---|---|---|
| F1 | Fail safely on ambiguous ownership | If `CpuPriorityClass` already exists (set by the user or another tool), Warden silently takes it over. | Refuse; explain that something else already set it. |
| F2 | Fail safely on ambiguous config | Ignores other IFEO content. A `Debugger` value (possible hijack) or `UseFilter` (per-path filters; the value may then be ignored by Windows) is not checked. Other values already in `PerfOptions` mean another owner. | Refuse if the exe key has `Debugger` or `UseFilter`, or `PerfOptions` already has any value. |
| F3 | Exact restoration | If the stored original value is unreadable (corrupt backup), removal falls back to *deleting* the value instead of failing. | Treat an unreadable original as an error; change nothing. |
| F4 | Exact restoration | If the value was changed by someone else after Warden set it, removal deletes/overwrites it anyway; the entry also disappears from the list. | Store the value Warden wrote; on removal, act only if it still matches, otherwise stop and report. Show drifted entries in the list. |
| F5 | Fail safely | If the write fails after the backup was saved, Warden keeps an ownership record (and possibly empty keys it created) with nothing visible in the UI. | Roll back on failure: remove empty keys Warden created and the record. |
| F6 | Verification | No read-back after writing. | Read the value back; report success only if it matches. |
| F7 | Exact restoration | Removal runs the protected-exe blocklist, so an entry for a name added to the list later can never be cleaned up. | Apply the blocklist only when adding, never when removing. |
| F8 | Modify only the required value | Race: the "is the key empty?" check and the delete are separate calls; a value added in between could be deleted with the key. Very small window, admin-only. | Accept and document, or delete via a handle opened once. |

## Remaining uncertainty, even if every fix is applied

- **Undocumented behaviour** (requirement 1). Windows may change it.
- **Anti-cheat visibility.** Warden never touches the game, but the setting
  lives in the game exe's own IFEO key. IFEO is a well-known malware hijack
  location (via `Debugger`), so anti-cheat and security products may inspect
  IFEO keys for protected games. A `PerfOptions` entry is not a hijack and
  there is no known public report of a ban for it, but that is absence of
  evidence, not evidence of safety. Compatibility cannot be guaranteed.
- **Name matching.** Windows matches on file name only, so every program with
  that exe name is affected (generic names such as `game.exe`, launchers).
- **32-bit games.** Warden writes the 64-bit registry view. Whether 32-bit
  processes read it or the WOW6432Node copy has not been verified here.
- **Benefit.** Raising a game to High priority has little reliable evidence of
  improving frame times on modern multi-core CPUs; it fits *Experimental*.
- **Launchers.** Fine for games started directly; the setting applies to the
  exe regardless of launcher, but no testing was done with protected titles.

No documented alternative exists that meets the brief: `start /high` or
`SetPriorityClass` require launching or opening the game process, which is
prohibited.

---

## Addendum: evidence review (requested after the first verdict)

### Sources read
- **RSI / Cloud Imperium, "Easy Anti-Cheat - Troubleshooting"** (official
  publisher support article, updated 2025-10-23; read in full in a browser).
  Section "Easy Anti-Cheat and CPU Priority": says EAC-enabled games may
  counteract a user's attempt to run at high priority, or cause lag and crashes,
  and gives the fix: create `IFEO\StarCitizen.exe\PerfOptions\CpuPriorityClass`
  (REG_DWORD) = **3**. It warns to make no other registry changes. It says
  nothing about bans or detection either way.
- **Bitsum official docs, "Working With Anti-Cheat Systems"** (bitsum.com):
  anti-cheat blocks software from *opening* game processes to change affinity
  or priority; for priorities it recommends "Enforce By Registry", a native
  Windows mechanism applied at process creation, "so it works even on processes
  that cannot be opened after launch". No statement about bans on this page.
- **Bitsum official docs, "Priorities"**
  (https://bitsum.com/apps/process-lasso/docs/rules/priorities/, checked in a
  browser): Bitsum's own current documentation says registry-enforced
  priorities work on processes protected by anti-cheat and that the method is
  benign and "not known to cause any alerts within anti-cheat systems". This is
  the tool vendor's statement, without published test data. The same wording
  also appears on a third-party mirror (vstory.github.io), which was the first
  copy found; the official page is the source to cite. Bitsum's FAQ separately
  says Process Lasso does not cause bans (a vendor claim about the product as a
  whole).
- **Bitsum forum topic 39131 (March 2026)**: **not read**. The site shows a
  bot-verification page that an automated fetch could not pass. Not used as evidence.
- **EA forum, "will process lasso really get me banned?" (BF6, Nov 2025)**:
  unverified second-hand claim (a YouTuber) of bans for running Process Lasso;
  no mechanism, no official answer. Concerns a resident tool with process
  access, not a registry value.
- **Searches** for bans or anti-cheat alerts tied to `PerfOptions` /
  `CpuPriorityClass` (general, and Vanguard / FACEIT / BattlEye): none found.
  Many community guides use it with EAC titles (Hunt, Elden Ring, Squad,
  Star Citizen) without reporting problems.

### What this establishes, and what it does not
| Claim | Supported? |
|---|---|
| A game publisher officially recommends this exact key, value and type for an EAC-protected game | **Yes** (Star Citizen only) |
| EAC's documented conflict is with *runtime* priority changes (opening the process), not the registry value | **Yes** for Star Citizen per RSI; consistent with Bitsum's docs and EAC error reports for runtime affinity/priority (0x62/0x64) |
| The registry value is safe with EAC in every EAC game | No: one publisher's statement covers one title |
| Safe with Vanguard, FACEIT, BattlEye, Javelin, Ricochet, VAC | **Unknown**: no statement found either way |
| No bans or alerts have ever been caused by it | **Not provable**: none found, but anti-cheat vendors rarely disclose ban reasons |
| Known anti-cheat conflicts concern other mechanisms | **Yes**: runtime priority / affinity changes via process handles, CPU-affinity rules on protected processes, and resident tools with process access. None of these is something Warden does. |

**Blocking vs detection.** "Blocking" (the anti-cheat denies a process handle, so
Task Manager or Process Lasso cannot change priority; sometimes with lag or
crashes) is well documented. "Detection/ban" (the anti-cheat flags the registry
value) has **no** documented case. These are different risks; the sources only
address the first, and the RSI fix exists *because* of it.

### Priority value mapping
| Warden option | Value written | Evidence |
|---|---|---|
| High | 3 | RSI official article (value 3 for high priority); community references |
| Above normal | 6 | Community references only; matches the small-integer numbering of Windows' internal process priority classes as reconstructed by Wine (`PROCESS_PRIORITY_CLASS_*`), which is **not** in the public Windows SDK |

Warden never writes 4 (Realtime), 1, 2 or 5. Proposed empirical check during
implementation: set the value for a harmless test executable built for the test
(not a game), start that test executable, read its own priority class, then
clean up. This proves the mapping and that Windows honours it on the current
build.

### Requirement 1 reassessed
Microsoft does not document the value. However, the purpose of a "documented
only" rule is (a) predictable behaviour and (b) low suspicion. On (a), the
behaviour has been stable since at least Vista, can be verified empirically, and
fails benignly (if Windows ignores it, nothing happens). On (b), a game publisher
officially instructs EAC players to use it. That is reasonable grounds **not** to
disqualify it automatically, provided it is labelled honestly as *undocumented
by Microsoft* and treated as Experimental. Relaxing the rule is the maintainer's
decision, not an engineering one.

### Most relevant sources (keep with this review)
- RSI / Cloud Imperium, Easy Anti-Cheat - Troubleshooting (official; exact key,
  value 3 = High, for `StarCitizen.exe` under EAC):
  https://support.robertsspaceindustries.com/hc/en-us/articles/4412276152343-Easy-Anti-Cheat-Troubleshooting
- Bitsum, Process Lasso docs, Priorities (official; "benign", "not known to
  cause any alerts"): https://bitsum.com/apps/process-lasso/docs/rules/priorities/
- Bitsum, Working With Anti-Cheat Systems (official):
  https://bitsum.com/apps/process-lasso/docs/help/anti-cheat/
- Community value reference: https://gist.github.com/HelderMagalhaes/899766e74da8cd3923fd47c41c07b320
- Wine discussion of the `PROCESS_PRIORITY_CLASS_*` numbering:
  https://list.winehq.org/mailman3/hyperkitty/list/wine-gitlab@winehq.org/thread/M3RHYH5YH5E3UPWI2SC5WI5QEIGBIPIX
- Not readable (bot check): https://community.bitsum.com/forum/index.php?topic=39131.0

### Decision (maintainer, approved for v0.4)
Retained as an **optional Experimental** feature:
1. Off by default; explicit opt-in per executable.
2. No default priority: the user must choose Above normal or High each time.
   High shows a warning about its possible impact. Realtime is never offered.
3. A Windows test checks that the registry-enforced priority is actually applied
   on the tested installation. It is **not** evidence of anti-cheat
   compatibility.
4. Fixes F1 to F8 are required before release.
5. The original registry state is preserved exactly; whenever ownership or
   restoration is ambiguous, Warden fails safely and changes nothing.
6. The UI states that the benefit is workload-dependent and that universal
   anti-cheat compatibility cannot be guaranteed.

### Updated recommendation (superseded in detail by the decision above)
Per-game priority can reasonably meet a **low** (not zero) anti-cheat risk bar if
all of these hold:
1. All eight implementation fixes (F1 to F8) are made before release.
2. Opt-in, classified **Experimental**, off by default, with a one-time
   explanation: undocumented by Microsoft; publisher-endorsed for Star Citizen
   (EAC) only; unknown for other anti-cheats; small, unproven performance benefit.
3. (Superseded: no default; the user must choose.) Realtime never.
4. Empirical mapping test as above; read-back verification on every write.
5. No compatibility claims anywhere in the UI or docs.
6. Cleanup and Revert everything keep working even if the feature is later
   removed.

Residual risk is concentrated in kernel anti-cheats with no public statement
(Vanguard, FACEIT, BattlEye, Javelin, Ricochet). Users of those games carry
that uncertainty, and the UI must say so.
