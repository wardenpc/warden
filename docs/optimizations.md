# Warden optimization evidence review

> **FINAL: maintainer decisions of 2026-12-12 (catalogue revision). Implemented in `src/tweaks.rs`.**
> Each section keeps the original research; the **Decision** paragraph records what was decided
> and what changed. The class is a judgement of the evidence, not a measurement of your system.

Active catalogue: see "Accuracy pass and network settings" at the end for the current classes. The catalogue revision covers **ten tweaks**: power_plan, game_mode, game_dvr_off, hags,
network_throttling, nagle_off (sections 1-7) plus windowed_opt, nic_rss_on, nic_eee_off and
nic_im_off (sections 8-11, added later), and **ten corrections** that put a changed Windows setting
back (listed at the end). The class of each tweak is in the "Accuracy pass" section.
**mmcss_games is retired** (restorable, no longer applicable). No tweak is classed Verified Benefit.
The catalogue is split into two tiers, **Recommended** and **Advanced / Experimental**
(off by default); see "Tiers" below.

Classes (plan H): **Verified Benefit / Situational / Experimental / Not Recommended**. This is the
only classification Warden uses; the old `recommended` flag and the "Apply recommended" button were
removed.

Evidence standard used for decisions (maintainer):

| Evidence | Meaning | Outcome |
|---|---|---|
| Demonstrated | reproducible measured benefit | can be retained |
| Limited | real but small, inconsistent, hardware- or workload-specific benefit | can be retained |
| Unproven | plausible, no defensible measured benefit | retire |
| Ineffective | shown to do nothing, or doesn't do what it claims | retire |
| Counterproductive | shown to hurt | retire |

Weak evidence is not the same as no evidence.

Source labels used below: **Microsoft-documented** (Microsoft Learn, KB, Microsoft blogs),
**independently measured** (testers stating a method), **community** (forums, tweak guides, single
-system research), **Warden-defined** (Warden's own behaviour), **unverified** (not confirmed on a
test machine). Forum posts are marked **[not evidence]**.

Research rules (unchanged from the proposal):

- **Verified Benefit** needs reproducible, measured evidence of a gaming benefit on Windows 10/11
  (stated method, frame-time or FPS data). A documented mechanism alone is at most **Situational**.
- All sources were accessed on 2026-12-12. Published/updated dates are given where the page shows them.
- Where no reliable measurement exists, the text says **"No reliable measured evidence found"**.
---

## 1. power_plan: High-performance power plan

**What Warden changes (exact)**
- If the active plan already has minimum processor state 100% on AC (`powercfg /query <guid>
  SUB_PROCESSOR PROCTHROTTLEMIN`), Warden does nothing.
- Otherwise it saves the active plan GUID (`power_plan.previous`), runs
  `powercfg -duplicatescheme e9a42b02-d5df-448d-aa00-03f14749eb61` (Ultimate Performance), saves
  the new GUID (`power_plan.created`) and runs `powercfg -setactive <new guid>`.
- If duplication fails it activates High performance (`8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c`).
- No registry values are written directly.

**Purpose:** keep CPU cores unparked and at high minimum clocks to avoid clock ramp-up and
core-unparking delays.

**Expected benefit:** possibly steadier frame times in CPU-bound games. Average FPS in GPU-bound
games: little or no change expected. No reliable measured evidence found for current Windows 10/11
on current CPUs (see below).

**Applicable workloads/hardware:** desktops, CPU-bound games, older CPUs or setups whose Balanced
plan ramps slowly. **Not** laptops on battery (Microsoft: Ultimate Performance is not offered on
battery-powered systems). **Harmful candidate:** AMD dual-CCD CPUs that rely on core parking
(Ryzen 9 7900X3D/7950X3D, 9900X/9950X per GamersNexus; the 9950X3D per AMD's Balanced guidance as
reported by Notebookcheck; very likely the 9900X3D too, unverified) need the **Balanced** plan for
core parking to work. The Ryzen 7 9850X3D is single-CCD, like the 9800X3D. The Ryzen 9 9950X3D2 has
3D V-Cache on both CCDs, so Warden doesn't give it the parking warning: TechPowerUp measured gaming
"nearly identical" without Game Bar, but parking still lowers gaming power and AMD still recommends
Game Bar.

**Disadvantages:** higher idle power and temperatures; on laptops more heat/fan noise/shorter
battery; on dual-CCD AMD CPUs it can disable the core-parking mechanism that keeps games on the
right CCD; Microsoft itself warns the plan may use more power than Balanced and may directly
impact hardware.

**Restart needed:** No.

**Verification method:** `powercfg /getactivescheme` (GUID of active plan); `powercfg /query
<guid> SUB_PROCESSOR PROCTHROTTLEMIN` shows minimum processor state (AC index 0x64 = 100%).
Warden's status already uses these.

**Reversal method:** Warden re-activates the saved previous plan (Balanced if it no longer exists)
and deletes the plan it duplicated (`powercfg -delete`), only when that plan is no longer active.
User: Control Panel > Power Options, pick the previous plan.

**Decision (maintainer, 2026-12-12): Keep (Situational).** Evidence: Limited (documented mechanism,
mixed and hardware-dependent measurements). Warden shows the power, heat and battery cost and an
explicit warning for AMD dual-CCD X3D processors (e.g. 7900X3D, 7950X3D), which can rely on the
Balanced plan's core parking. No universal FPS claim. The backup of the previous plan and the
reversal are unchanged. Since then Warden detects the processors with 3D V-Cache on one of two CCDs
and refuses the plan there (see "Dual-CCD X3D" below).
**Sources**
1. *Announcing Windows 10 Insider Preview Build 17101 / 17604*, Microsoft, Windows Insider Blog,
   https://blogs.windows.com/windows-insider/2018/02/14/announcing-windows-10-insider-preview-build-17101-fast-build-17604-skip-ahead/
   Published 2018-02-14. Introduces Ultimate Performance as building on High performance to remove
   power-management "micro-latencies", notes higher power use, not available on battery.
   (Read via search excerpts and secondary coverage; the page itself was not fetched.)
2. *Configure power settings*, Microsoft Learn,
   https://learn.microsoft.com/en-us/windows-hardware/customize/power-settings/configure-power-settings
   Updated 2024-10-23. Documents power schemes and `powercfg` control; contains no gaming guidance.
3. *AMD Ryzen 9 9950X CPU Review & Benchmarks*, GamersNexus,
   https://gamersnexus.net/cpus/amd-ryzen-9-9950x-cpu-review-benchmarks-vs-7950x-9700x-14900k-more
   Published 2024-09-05. States that CPUs using core parking (7950X3D, 7900X3D, 9900X, 9950X) need
   the Balanced plan plus Game Mode/Game Bar. The reviewers normally test on a performance plan.
4. *AMD Ryzen 9 7950X3D Core Parking Problem & Solution*, Hardware Busters,
   https://hwbusters.com/cpu/amd-ryzen-9-7950x3d-core-parking-problem-solution/. Published
   2023-04-02. Describes the driver-based parking mechanism and that failed parking costs gaming
   performance. Its own numbers were not retrieved.
5. **[not evidence]** Various tweak guides and forum posts claim 0–2 FPS or "smoother" results with
   High/Ultimate Performance. None states a reproducible method.

---

## 2. game_mode: Windows Game Mode

**What Warden changes (exact)**
- `HKCU\Software\Microsoft\GameBar\AutoGameModeEnabled` = DWORD 1
- `HKCU\Software\Microsoft\GameBar\AllowAutoGameMode` = DWORD 1

(These value names are community-documented. I found no Microsoft Learn page naming them.
`AutoGameModeEnabled` is the value usually tied to the Settings > Gaming > Game Mode toggle.
`AllowAutoGameMode` dates from early Windows 10 builds.)

**Purpose:** make sure Game Mode, which Windows enables by default, has not been switched off.

**Expected benefit:** fewer background interruptions (Windows Update activity, notifications).
Measured results show better minimum FPS / 1% lows **when the CPU is contended** by background
work, and little or no change in average FPS otherwise. On AMD dual-CCD CPUs, Game Mode is part of
the documented core-parking setup.

**Applicable workloads/hardware:** weaker CPUs, laptops, systems with background apps running
(browser, voice chat, antivirus); AMD dual-CCD Ryzen parts.

**Disadvantages:** background apps (video, streaming) can stutter while a game runs. Some tests
report lower FPS in already CPU-saturated games. Windows Update restarts and notifications are
deferred.

**Restart needed:** No.

**Verification method:** Settings > Gaming > Game Mode shows On; registry values above = 1.

**Reversal method:** Warden restores the backed-up original values. User: Settings > Gaming >
Game Mode toggle.

**Decision (maintainer, 2026-12-12): Keep (Situational).** Evidence: Limited. Both registry values are
preserved. Warden says Game Mode is on by default in many installations and only turns it back on,
describes the benefit as fewer background interruptions, and promises no FPS gain.
**Sources**
1. *Performance, capture, and system-level gaming features* (Optimize Windows gaming training
   module), Microsoft Learn,
   https://learn.microsoft.com/en-us/training/modules/optimize-windows-gaming/4-performance-gaming-features
   Updated 2026-10-28. Says Game Mode reallocates resources from background processes and
   suppresses their notifications, and that Windows enables it automatically for most games.
2. *Tested: Windows 10's Game Mode makes unplayable games playable, sometimes*, PCWorld (Brad
   Chacos),
   https://www.pcworld.com/article/406291/tested-windows-10s-game-mode-makes-unplayable-games-playable-sometimes.html
   Published 2017-04-04. On a Surface Book with background apps running, Game Mode roughly doubled
   minimum FPS in two of three games. With no background load it made almost no difference, and
   background video stuttered.
3. *I tested Windows Game Mode on and off for a month: here's what the benchmarks actually showed*
   MakeUseOf (Afam Onyimadu),
   https://www.makeuseof.com/i-tested-windows-game-mode-for-month-what-benchmarks-actually-showed/
   Published 2026-07-12. i7-13700H/RTX 4060 laptop on Win 11 25H2, CapFrameX: averages unchanged,
   1% lows improved in CS2 and in Forza Horizon 5 with background apps. (Read via the WindowsForum
   summary of the article, not the original page.)
4. *Game Mode is tanking your gaming performance: here's what to use instead*, MakeUseOf,
   https://www.makeuseof.com/disabled-game-mode-gained-back-cpu-performance-didnt-know-lost/. Date
   not retrieved. **Contrary:** reports lower average FPS and 1% lows with Game Mode on in two
   CPU-bound games. Method not verified by me (read via search excerpt only).
5. *AMD Ryzen 9 9950X CPU Review & Benchmarks*, GamersNexus (URL above), 2024-09-05. Game Mode and
   an up-to-date Game Bar are part of the required setup for core parking on dual-CCD Ryzen CPUs.

---

## 3. game_dvr_off: Turn off Game Bar background recording

**What Warden changes (exact)**
- `HKCU\Software\Microsoft\Windows\CurrentVersion\GameDVR\HistoricalCaptureEnabled` = DWORD 0
  (the "Record what happened" switch in Settings > Gaming > Captures). Nothing else.

**History:** before the accuracy pass this tweak wrote the **master Game Bar capture switches**
(`HKCU\System\GameConfigStore\GameDVR_Enabled` and `HKCU\...\GameDVR\AppCaptureEnabled` = 0),
which turned off Game Bar capture as a whole, broader than its description. It now changes only
background recording. Backups of the older two values stay restorable, and such a backup is judged
by them until reverted. Competitive readiness, the Session checklist, the configuration audit and
the Diagnostics gaming check all read the same value through one shared reader
(`audit::read_background_recording`). The value's semantics are not documented on Microsoft Learn
(community documentation and the Settings switch's behaviour).

**Purpose:** remove the GPU/CPU cost of continuous gameplay capture.

**Expected benefit:** only matters if background recording was actually on. Microsoft turns
background recording **off by default**. Where recording is active, a measured cost of roughly
1.4–4 FPS (about 3–7%) was seen on budget hardware.

**Applicable workloads/hardware:** users who enabled background recording, especially on weaker
GPUs or GPUs without a capable hardware encoder.

**Disadvantages:** loses Game Bar capture (instant replay, and probably manual Game Bar clips and
screenshots). Gives no gain if recording was already off, which is the default.

**Restart needed:** No (a game restart may be needed for capture state to update; not verified).

**Verification method:** Settings > Gaming > Captures. Registry values above = 0.

**Reversal method:** Warden restores the backed-up originals. User: re-enable capture in
Settings > Gaming > Captures / Game Bar settings.

**Decision (maintainer, 2026-12-12): Keep (Situational), renamed.** Evidence: Limited (cost exists only
while capture runs). Both registry values are preserved, and no target was changed (no silent
substitution of `HistoricalCaptureEnabled`). The name is now **"Disable Game DVR and Game Bar
capture"**, and the text says background recording stops and manual Game Bar recording and
screenshots may stop too, warns Game Bar users, and calls it a functionality trade-off rather than
an FPS optimization. The exact effect on manual capture is still unverified on a test machine.
**Sources**
1. *Tips on Windows 10 and Game DVR optimization*, Xbox Wire (Microsoft, Major Nelson),
   http://news.xbox.com/en-us/2016/10/14/tips-on-windows-10-and-game-dvr-optimization/. Published
   2016-10-14. Says background recording likely costs performance except on top-end GPUs, so it is
   off by default and opt-in.
2. *Game Bar for Windows 10 review*, PCWorld (Ian Paul),
   https://www.pcworld.com/article/3315624/gaming/game-bar-for-windows-10-review.html. Published
   2019-01-31. Built-in benchmarks on a budget rig showed 1.4–4 FPS lower averages while recording
   (Metro: Last Light 58.3→54.3).
3. *AppCaptureState.IsHistoricalCaptureEnabled Property*, Microsoft Learn,
   https://learn.microsoft.com/en-us/uwp/api/windows.media.capture.appcapturestate.ishistoricalcaptureenabled
   Shows that Windows models "historical" (background) capture separately from app capture as a
   whole.
4. **[not evidence]** Eleven Forum tutorial, *Enable or Disable Record What Happened for Gaming
   Captures in Windows 11*,
   https://www.elevenforum.com/t/enable-or-disable-record-what-happened-for-gaming-captures-in-windows-11.17900/
   Community mapping of `HistoricalCaptureEnabled` to "Record what happened" (default 0).

---

## 4. mmcss_games: Multimedia scheduler: prioritise games (RETIRED)

**What Warden changes (exact)**
- `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile\SystemResponsiveness` = DWORD 10
- `...\SystemProfile\Tasks\Games\GPU Priority` = DWORD 8
- `...\Tasks\Games\Priority` = DWORD 6
- `...\Tasks\Games\Scheduling Category` = REG_SZ "High"
- `...\Tasks\Games\SFIO Priority` = REG_SZ "High"

**What Microsoft documents about these values**
- MMCSS affects **only threads that register** with a task via `AvSetMmThreadCharacteristics`
  (here, the "Games" task). Games that never call it are unaffected.
- `SystemResponsiveness`: % of CPU reserved for low-priority work. 10 is the minimum accepted value.
  Values below 10 or above 100 are clamped to 20. (The usual default is 20, but Warden backs up the
  real original value.)
- `GPU Priority`: documented as **"not yet used"**.
- `SFIO Priority`: documented as **"not used"**.
- `Priority`: for tasks in Scheduling Category High, Microsoft says this value is always treated
  as 2, so Warden's 6 does not take effect as written.
- `Scheduling Category` High = thread priority 23–26, which Microsoft describes as designed for
  **Pro Audio** tasks.

**Purpose:** raise the CPU scheduling priority of game threads that opt into MMCSS and reserve
less CPU for background work.

**Expected benefit:** No reliable measured evidence found of a gaming FPS or frame-time benefit on
Windows 10/11.

**Applicable workloads/hardware:** only games whose threads register with the MMCSS "Games" task.
I found no reliable list of which games do this.

**Disadvantages:** putting registered threads in the realtime range intended for pro audio can
starve other work (audio, voice chat, streaming, input-handling threads) on busy CPUs. Lower
SystemResponsiveness reserves less CPU for background tasks. Two of the five values do nothing
according to Microsoft. Needs admin and a reboot.

**Restart needed:** Yes (MMCSS reads its settings at service start; Warden already flags reboot).

**Verification method:** read the five registry values. Whether a game benefits can only be
checked by tracing (e.g. ETW/WPA showing the game's threads registered with MMCSS) plus frame-time
capture.

**Reversal method:** Warden restores backed-up originals; reboot.

**Decision (maintainer, 2026-12-12): Retire the current implementation.** Evidence: Unproven for this
implementation (MMCSS affects only registered threads; `GPU Priority` and `SFIO Priority` are
documented as unused; `Priority` is overridden for the High category; "High" is the Pro Audio
range; no measured gaming benefit). See **MMCSS retirement** below for exactly what changed.
**Sources**
1. *Multimedia Class Scheduler Service*, Microsoft Learn,
   https://learn.microsoft.com/en-us/windows/win32/procthread/multimedia-class-scheduler-service
   Updated 2025-07-16. Defines every value above, including clamping, "not used" and "not yet used",
   and the High category as intended for Pro Audio.
2. **[not evidence, community research]** djdallmann, *GamingPCSetup: Windows Services research*,
   https://djdallmann.github.io/GamingPCSetup/CONTENT/RESEARCH/WINSERVICES, ETW traces show system
   processes (dwm.exe, csrss.exe) registering with MMCSS. No game-benefit measurement.
3. **[not evidence]** Tweak guides recommending `SystemResponsiveness` 0. Microsoft's clamping rule
   means 0 becomes 20, which contradicts their claims.

---

## 5. hags: Hardware-accelerated GPU scheduling

**What Warden changes (exact)**
- `HKLM\SYSTEM\CurrentControlSet\Control\GraphicsDrivers\HwSchMode` = DWORD 2 (2 = on, 1 = off by
  community convention; not documented on Microsoft Learn as a public interface).

**Purpose:** let the GPU's own scheduling processor handle GPU work scheduling and context
switching instead of the CPU-side scheduler.

**Expected benefit:** Microsoft says users should not notice significant changes. Measured gaming
results are mostly neutral, with some games better and some worse. Concrete functional benefit:
**required for NVIDIA DLSS Frame Generation** (NVIDIA documentation).

**Applicable workloads/hardware:** GPUs and drivers that expose HAGS (WDDM 2.7+). Most relevant for
NVIDIA RTX 40/50 owners who want DLSS Frame Generation.

**Disadvantages:** documented per-game regressions: worse frame pacing in some titles, a
driver-level frametime bug in early testing, crashes and low GPU load reported in one test. Needs
a supported GPU/driver and a reboot.

**Restart needed:** Yes.

**Verification method:** Settings > System > Display > Graphics > Change default graphics settings
shows the toggle state. Registry `HwSchMode`. Caveat: if `HwSchMode` is absent, the effective state
depends on OS/driver defaults, so "not set" does not mean "off". Warden's status may show
"Not applied" while HAGS is actually on (fixed: now shown as "Windows default").

**Reversal method:** Warden restores the backed-up value (or removes it if it was absent); reboot.
User: same Settings toggle.

**Decision (maintainer, 2026-12-12): Keep (Situational).** Evidence: Limited / Demonstrated for a
specific feature (NVIDIA documents HAGS as required for DLSS Frame Generation; multi-game tests are
mixed). Warnings are kept. **Status fix:** when `HwSchMode` is absent, Warden now reports
**"Windows default"** (Windows and the driver decide; Warden can't read the effective state)
instead of "Not applied". This matches the Windows audit, which already reported it as unable to
verify.

**In profiles:** Competitive turns it on only on a PC with a GeForce RTX 40 series or newer card,
where it has a known use (DLSS Frame Generation), and not when it was turned off in Windows. On other or
unknown cards it stays as it is: the multi-game tests below show no overall gain. Something already on is
never turned off by Competitive.

**Sources**
1. *Hardware Accelerated GPU Scheduling*, Microsoft DirectX Developer Blog (Steve Pronovost),
   https://devblogs.microsoft.com/directx/hardware-accelerated-gpu-scheduling/. Published
   2020-06-30. Explains the mechanism and WDDM 2.7 requirement. Says it is opt-in, off by default
   at launch, and users should see no significant change.
2. *Streamline SDK: Get Started (FAQ)*, NVIDIA Developer,
   https://developer.nvidia.com/rtx/streamline/get-started. No date shown. Lists HAGS as required
   for DLSS Frame Generation, plus an RTX 40-series GPU and Windows 10 20H1+.
3. *GPU Scheduling for AI* (In-Game Inferencing SDK docs), NVIDIA,
   https://docs.nvidia.com/nvigi-sdk/1.1.0/docs/nvigi_core/docs/GpuSchedulingForAI.html, says
   hardware scheduling must be enabled and that Windows 11 enables it by default. **Conflicts** with
   other sources on the Windows 11 default.
4. *Hardware Accelerated GPU Scheduling Performance Revisited*, BabelTechReviews (Rodrigo González),
   https://babeltechreviews.com/?p=27289. Published 2022-05-03. i9-12900K + RTX 3080, Win 11 21H2,
   driver 512.15, 26 games, CapFrameX, 3% threshold. Most games unchanged. Frame-time consistency
   better in 3, worse (severely) in 2, plus a raw-performance regression and crashes.
5. *Windows 10 Hardware-Accelerated GPU Scheduling Benchmarks*, GamersNexus,
   https://gamersnexus.net/guides/3599-windows-10-hardware-accelerated-gpu-scheduling-benchmarks
   Published 2020-07-04. i3-10100 and i9-10900K, six games. No significant gains. Small repeatable
   loss in F1 2019. Large frametime regression in RDR2 on the 4-core CPU.
6. *Should you enable hardware-accelerated GPU scheduling in Windows 11?*, PCWorld (Dominic
   Bayley),
   https://www.pcworld.com/article/2339130/should-you-enable-hardware-accelerated-gpu-scheduling-in-windows-11.html
   Published 2024-05-28. Survey of the above tests. Concludes gaming gains are mostly absent and
   advises testing per game.

---

## 6. network_throttling: Disable network throttling

**What Warden changes (exact)**
- `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile\NetworkThrottlingIndex`
  = DWORD 0xFFFFFFFF (disables the throttle; default is commonly 10).

**Purpose:** stop MMCSS from limiting NDIS receive processing while MMCSS-registered media playback
is active.

**Mechanism (Microsoft, Vista era):** while multimedia playback is active, MMCSS tells NDIS to
pass on at most about 10 packets per millisecond (10,000 packets/s, roughly 15 MB/s at 1500-byte
frames). This protects playback from long network DPCs. Mark Russinovich wrote that Internet
traffic, even on fast broadband, would not be affected. The effect showed up on LAN gigabit copies.

**Expected benefit:** No reliable measured evidence found of a gaming benefit. Game network traffic
is typically tens to a few hundred packets per second, far below the throttle. A possible benefit
is limited to high-rate LAN transfers while media plays.

**Applicable workloads/hardware:** large LAN file transfers or very high packet-rate receive while
music or video plays. Not online gaming traffic.

**Disadvantages:** one community measurement (xperf, Windows 10 1909) found NDIS DPC latency
noticeably **higher** with throttling disabled. This is the opposite of the latency claim usually
made for this tweak. Media playback may glitch under heavy receive load on weak CPUs. Needs admin
and a reboot.

**Restart needed:** Yes.

**Verification method:** read `NetworkThrottlingIndex`. The behaviour itself can be observed with
Performance Monitor (Network Interface > Packets Received/sec) during a LAN copy with media playing.

**Reversal method:** Warden restores the backed-up original (or removes the value if it was
absent); reboot.

**Decision (maintainer, 2026-12-12): Keep (Situational).** Evidence: Limited (Microsoft documents the
mechanism; it matters for high-throughput transfers during media playback). Implementation
unchanged: `NetworkThrottlingIndex` = DWORD `0xFFFFFFFF`. Warden says ordinary gaming traffic is far
below the threshold so most sessions may see no difference, promises no lower ping, packet loss or
latency, and discloses possible extra CPU / DPC work, including the single-system community
measurement of higher NDIS DPC latency and its limits.
**Sources**
1. *Vista Multimedia Playback and Network Throughput*, Mark Russinovich, Microsoft (archived
   TechNet blog on Microsoft Learn),
   https://learn.microsoft.com/en-us/archive/blogs/markrussinovich/vista-multimedia-playback-and-network-throughput
   Published August 2007. Explains the 10 packets/ms limit, the multi-NIC bug and that Internet
   traffic is not affected.
2. *Multimedia Class Scheduler Service*, Microsoft Learn (URL in section 4). Updated 2025-07-16.
   The current MMCSS page does **not** document `NetworkThrottlingIndex`.
3. *RVD UDP inbound packet loss/delay due to…*, TIBCO Support KB0090880,
   https://support.tibco.com/external/article/90880/rvd-udp-inbound-packet-lossdelay-due-to.html
   No date shown. Vendor KB attributing high-rate UDP receive slowdowns under MMCSS to the throttle.
   Recommends 0xFFFFFFFF and a restart. (Tier-3: vendor support, not Microsoft.)
4. *GamingPCSetup: Network research*, djdallmann (community research with stated method),
   https://djdallmann.github.io/GamingPCSetup/CONTENT/RESEARCH/NETWORK, xperf DPC/ISR captures on
   Windows 10 1909 found NDIS.sys DPC latency increased when throttling was disabled.
   **[community measurement, not peer-reviewed]**

---

## 7. nagle_off: Reduce TCP batching (Nagle / delayed ACK)

**What Warden changes (exact)**
For every subkey of `HKLM\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{GUID}`
that has a non-zero `DhcpIPAddress` or `IPAddress`:
- `TcpAckFrequency` = DWORD 1

(Early versions of Warden also wrote `TCPNoDelay`; it isn't written any more.)

**What these values actually are**
- `TcpAckFrequency` is documented by Microsoft (per-interface, default 2). Setting 1 makes Windows
  **ACK every received segment immediately**, i.e. it disables *delayed ACK* on receive. It does
  **not** disable Nagle on the sending side. Microsoft advises against changing it without careful
  study.
- `TCPNoDelay` under `Tcpip\Parameters\Interfaces` is **not documented by Microsoft** for any current
  Windows version. The only Microsoft-documented `TCPNoDelay` registry value is the MSMQ one. I
  found no evidence that the TCP/IP stack reads it on Windows 10/11.
- Nagle is controlled **per socket by the application** (`TCP_NODELAY`). RFC 1122 requires that
  applications can disable it per connection, and Winsock provides this option. Latency-sensitive
  TCP applications that need it can already set it themselves.

**Purpose (as stated today):** send small TCP packets immediately to reduce latency in TCP-based
games.

**Expected benefit:** No reliable measured evidence found of a gaming benefit. Most real-time game
traffic uses UDP, which neither Nagle nor delayed ACK affects.

**Applicable workloads/hardware:** in theory, TCP request/response traffic that suffers the
Nagle + delayed-ACK 200 ms interaction and whose application does not set `TCP_NODELAY`. No
verified game examples found.

**Disadvantages:** affects **all** TCP traffic on the selected adapters, not just games. More ACK
packets and more per-packet overhead. Microsoft recommends against changing the ACK default. The
tweak's name and description overstate what it does (one value is undocumented, the other changes
delayed ACK, not Nagle). Needs admin and a reboot. Applied to the adapters in use (connected now,
with an IPv4 address; 0.8.1), so it can miss IPv6-only or later-connected adapters.

**Restart needed:** Yes.

**Verification method:** read both values under each interface GUID key. Behaviour can only be
confirmed with a packet capture (e.g. ACK-per-segment pattern in Wireshark).

**Reversal method:** Warden restores the backed-up per-interface originals (typically "not set", so
removes the values); reboot. Plan H: new application hidden, existing Warden changes stay reversible.

**Decision (maintainer, 2026-12-12): Keep (Situational)** (not Not Recommended as proposed). Evidence:
Limited: a real effect on TCP traffic that exchanges small, frequent messages (delayed ACK is
documented), none on UDP. Implementation unchanged (no silent substitution). The wording is
corrected: the name is now **"Reduce TCP batching (Nagle / delayed ACK)"**, and the text lists the
exact values, says `TcpAckFrequency` is Microsoft-documented, says `TCPNoDelay` on adapter keys is
**not** Microsoft's documented setting (Warden can't confirm Windows acts on it), separates it from
the per-socket `TCP_NODELAY` Winsock option, says it is TCP-only and system-wide on the adapters
present when applied, notes that most competitive games use UDP, discloses packet and CPU overhead
and promises no ping or latency gain.
**Sources**
1. *Congestion Control in IP/TCP Internetworks* (RFC 896), John Nagle, IETF,
   https://www.rfc-editor.org/rfc/rfc896. Published 1984-01-06. Defines Nagle's algorithm to cut
   small-packet overhead by holding new data while earlier data is unacknowledged.
2. *Requirements for Internet Hosts: Communication Layers* (RFC 1122), §4.2.3.2 and §4.2.3.4, R.
   Braden (ed.), IETF, https://www.rfc-editor.org/rfc/rfc1122. Published October 1989. Hosts should
   use delayed ACK (under 0.5 s) and Nagle. Applications must be able to disable Nagle per
   connection.
3. *New registry entry for controlling TCP ACK* (KB 328890), Microsoft Learn,
   https://learn.microsoft.com/en-us/troubleshoot/windows-server/networking/registry-entry-control-tcp-acknowledgment-behavior
   Updated 2026-02-19. Documents `TcpAckFrequency` (per interface, default 2, 1 = ACK every
   segment) and advises against changing it without careful study.
4. *IPPROTO_TCP socket options*, Microsoft Learn,
   https://learn.microsoft.com/en-us/windows/win32/winsock/ipproto-tcp-socket-options. Updated
   2025-04-15. `TCP_NODELAY` is the per-socket switch for Nagle. It is off by default, so Nagle is
   on by default.
5. *Send data segment over TCP by using Winsock* (KB 214397), Microsoft Learn,
   https://learn.microsoft.com/en-us/troubleshoot/windows/win32/data-segment-tcp-winsock. Updated
   2023-12-22. Explains the Nagle and 200 ms delayed-ACK interaction. Tells application developers to
   set `TCP_NODELAY` on the sending socket when small sends must go out immediately, and to use UDP
   where delivery need not be guaranteed.
6. **[not evidence]** SpeedGuide.net and similar tweak guides that recommend `TCPNoDelay` under the
   Interfaces key. No Microsoft documentation and no stated measurement method.

---

## Summary of decisions

| Tweak | Before | Decision | Evidence | Key source |
|---|---|---|---|---|
| power_plan | Recommended | **Keep (Situational)** | Limited | GamersNexus 9950X review (Balanced for core-parking CPUs); MS Build 17101 blog |
| game_mode | Recommended | **Keep (Situational)** | Limited | PCWorld 2017; MakeUseOf 2026 (mixed) |
| game_dvr_off | Recommended | **Keep (Situational)** (renamed) | Limited | Xbox Wire 2016 (off by default); PCWorld 2019 measured cost |
| hags | Situational | **Keep (Situational)** (status fix) | Limited | BabelTechReviews 2022; NVIDIA Streamline FAQ |
| network_throttling | Situational | **Keep (Situational)** | Limited | Russinovich 2007 (Microsoft); djdallmann xperf DPC (community) |
| nagle_off | Experimental | **Keep (Situational)** (reworded) | Limited | MS KB 328890; RFC 896 / 1122; Winsock TCP_NODELAY docs |
| mmcss_games | Situational | **Retired** | Unproven | Microsoft Learn MMCSS page |

## MMCSS retirement (what changed)

- **Not applicable:** removed from the active catalogue and from the list of values `apply` can
  write. A new application is refused ("has been retired and can no longer be applied") before any
  registry access. It is not offered on any page, switch or bulk action.
- **Still restorable:** new application and restoration use **separate authorization**. The apply
  check knows only the active tweaks; the restore check also accepts retired tweaks, with their
  own administrator requirement. Neither check was loosened for unknown ids.
- **Individual Revert:** if Warden holds a backup for it, Optimize > Tweaks shows a
  **"Retired optimisations"** card with the old name marked "(retired)", the reason, and a Revert
  button. History entries keep their original description and their Revert still works.
- **Revert everything:** includes it (after the active tweaks), through the same checked revert path
  as active tweaks, so it gets the admin check and a History record.
- **Backups:** the original backup entries are never deleted or rewritten by the retirement; only a
  successful restore removes them. Restore writes each original back with its stored type (DWORD or
  REG_SZ) and data, deletes values that didn't exist before Warden, keeps any value that failed for a
  retry, and is safe to repeat. Nothing is restored automatically.
- **Status:** read-only knowledge of the five values an older version of Warden wrote is kept, only to report state.
- **Reconsideration:** a future MMCSS tweak needs its own design (only documented, used values;
  a sensible category) and measured evidence. It would be a new tweak, not this one.

## Registry safety (applies to every registry tweak)

- **Before writing**, Warden reads the current values; if any can't be read, nothing is changed.
- **Original backup:** first write wins, so a later apply never overwrites the true original.
  Values of type REG_EXPAND_SZ are refused (nothing is changed), because restoring them as REG_SZ
  would change their type. Other unsupported types were already refused.
- **Partial failure:** if a write fails part-way, every value already written is put back to what it
  was just before (rewritten with its type and data, or deleted if it didn't exist). If that fully
  succeeds and the backup was created by this attempt, the backup is dropped. If any value can't be
  put back, the error says so and points to Revert, which uses the saved originals.
- Restores are idempotent, keep failed entries, and report which values failed.

## Remaining open items

1. **game_dvr_off manual capture:** confirm on a test machine whether manual Game Bar recording and
   screenshots stop with these two values (the text says "may").
2. **power_plan on dual-CCD AMD CPUs:** resolved: the recommendation engine detects dual-CCD
   X3D CPUs and marks the tweak Unsupported there.
3. **In-house measurements:** Warden's benchmark comparison could gather A/B frame-time data before
   any class is raised. No class changes automatically.
---

# Later additions: network adapter tweaks and tiers

Same evidence standard as above. Source titles are Microsoft's own documentation; links were not
re-checked when this section was written and are named by title so they can be looked up. Nothing below is classed
Verified Benefit, and none is promised to raise FPS or lower ping.

## Tiers

| Tier | Tweaks | Rule |
|---|---|---|
| Recommended | game_mode, game_dvr_off, windowed_opt, nic_rss_on | Documented mechanism, Windows default or Microsoft-recommended, reliable exact restoration. |
| Advanced / Experimental | power_plan, hags, network_throttling, nagle_off, nic_eee_off | Hardware- or workload-specific, or limited evidence. Not part of the Balanced profile, except corrections that put a Windows default back (fix_priority_separation, fix_fast_send_datagram). |
| Performance Experimental | nic_im_off | Potentially impactful on latency or frame-time consistency, less established. Off by default, applied only from the catalogue after an explicit opt-in (see "Performance research" below), never applied by any profile. |

The tier is a judgement of evidence and risk; whether a tweak fits *this* PC is decided separately by
the recommendation engine (`src/recommend.rs`), which can mark any tweak Unsupported, Already
configured or Conflict detected.

## 8. windowed_opt: Optimizations for windowed games

- **Change:** `SwapEffectUpgradeEnable=1` inside the `DirectXUserGlobalSettings` string under
  `HKCU\Software\Microsoft\DirectX\UserGpuPreferences` (the value Windows' own Settings toggle
  writes). Only that entry is edited; other entries are preserved.
- **Mechanism (Microsoft-documented):** Windows 11 upgrades DirectX 10/11 games running windowed or
  borderless from the blt presentation model to the flip model, which Microsoft describes as lowering
  latency and enabling variable refresh rate and Auto HDR in windowed mode. Sources: Microsoft
  Support, "Optimizations for windowed games in Windows 11"; DirectX Developer Blog posts on the
  feature.
- **Measured evidence:** No reliable independent frame-time measurement found; the latency mechanism
  of flip vs. blt presentation is well documented.
- **Applicability:** Windows 11 22H2 and later (marked Unsupported before that). No effect on exclusive
  full-screen, DirectX 12 or Vulkan games.
- **Restoration:** exact original string; if the value was edited since, only Warden's entry is
  restored; if Warden's entry itself changed outside Warden, nothing is touched (reported).
- **Decision:** Situational, Recommended tier. "Windows default" is shown when the entry is absent;
  Warden never guesses that it is off.

## 9. nic_rss_on: Receive Side Scaling (turn back on)

- **Change:** standardized keyword `*RSS = 1` on wired adapters where it was turned off. Wi-Fi
  adapters, and wired ones whose driver has RSS off by default, are left alone: a driver that ships
  with it off may do so for a reason, and no benefit is documented on Wi-Fi. One that an earlier
  Warden changed can still be undone.
- **Mechanism (Microsoft-documented):** Microsoft Learn, "Standardized INF keywords for RSS" and
  "Introduction to Receive Side Scaling": RSS spreads receive processing over CPUs; without it all
  receive work runs on one CPU.
- **Measured evidence:** Throughput and CPU-distribution benefits are documented; no reliable
  gaming-specific measurement found.
- **Decision:** Situational, Recommended tier, because it restores the Windows default and has no
  expected downside. Unsupported when no active adapter offers `*RSS`.

## 10. nic_eee_off: Disable Energy-Efficient Ethernet

- **Change:** standardized keyword `*EEE = 0` on wired adapters that offer it. Vendor-specific green
  features are shown read-only and never changed.
- **Mechanism:** IEEE 802.3az low-power idle; the link sleeps between packets and wakes in
  microseconds. Source: Microsoft Learn, standardized INF keywords for power management (`*EEE`).
- **Measured evidence:** No reliable measured gaming benefit found. Community reports of link drops
  with some adapter/switch combinations **[not evidence]**.
- **Decision:** Situational, Advanced tier. For links that drop or stall; a stable connection needs no
  change. Competitive leaves it as it is, also when Warden turned it off before (an older version's
  Competitive did). Balanced and Stock put the original value back.

## 11. nic_im_off: Disable interrupt moderation

- **Change:** standardized keyword `*InterruptModeration = 0`.
- **Mechanism (Microsoft-documented):** Microsoft Learn, "Standardized INF keywords for interrupt
  moderation": moderation batches interrupts to reduce CPU load at the cost of added per-packet
  latency.
- **Measured evidence:** No reliable measured gaming benefit found. Higher interrupt/DPC load and
  lower throughput are documented trade-offs.
- **Decision:** Experimental, Advanced tier, never in a built-in profile. Moved to the Performance
  Experimental tier in the performance research below.

## NIC tweaks: common rules

- Only adapters bound to an active interface are changed, and only when the driver offers the
  standardized keyword (`Ndi\Params\<keyword>`).
- Each adapter's exact original value is recorded, or its absence, so revert removes Warden's value
  and the driver default applies again.
- Admin and a restart (or adapter re-enable) are required; Warden doesn't restart the adapter for these.
- Buffers, RSC, flow control and vendor power saving are displayed read-only on the Adapter
  configuration page; they were evaluated and not made into tweaks (no credible general gaming benefit).

### fix_nic_offloads: put offloads back to the driver's defaults

Turning checksum and large-send offloads off is a common tweak-pack step. Microsoft's low-latency
network guidance says to keep these static offloads on, because turning them off moves work to the
processor. This correction is offered only when one of them is off on the wired adapter carrying the
internet connection and the driver's own default has it on. It writes the driver's default, then
restarts the adapter so the driver reads it; the connection drops for a few seconds. If the adapter
doesn't come back, Warden puts the old values back and turns it on again. If the link comes back
slower than before (a cable or port that can't hold its speed can do that), Warden says so. It is not
expected to lower ping. Competitive and Balanced leave it as it is; only Stock and undoing it yourself
write the old values back.

## Evaluated, not implemented

| Idea | Why not |
|---|---|
| CPU boost mode / EPP via powercfg hidden settings | Vendor drivers (AMD PPM, Intel) override them; effect is plan- and firmware-specific. Not offered as an optimization; Warden only puts changed values back to their defaults (fix_cpu_boost, fix_cpu_epp). |
| X3D CCD preference | AMD's chipset driver and Game Bar detection handle it; Warden shows the CPU layout only. |
| Automatic display mode changes | The Display page is read-only. Gaming & Display > Resolution changes a mode only when you pick it, and goes back unless you keep it. |
| Background app / service changes | No safe, general, reversible target with a credible benefit. Startup apps remain user-driven. |

---

# Performance research (2026-12-12)

Question: are there optimizations, beyond the conservative catalogue above, with credible evidence of
better frame-time consistency, 1% lows or latency? Sources were searched on 2026-12-12. Each candidate is
graded by the strongest evidence found:

| Grade | Meaning |
|---|---|
| Independently measured | Testers with a stated method measured it (reviews, Phoronix, Tom's Hardware). |
| Manufacturer-documented | AMD, Intel, NVIDIA or Microsoft recommend it for this purpose. |
| Community-reported | Forum posts, videos, tweak guides. **Not evidence on its own.** |
| Theoretical | A plausible mechanism, no measurement. |
| Mixed / inconclusive | Measurements disagree or show harm in some cases. |

Nothing below is promoted to Verified Benefit, and no candidate is presented as a proven gain on this PC.

## Outcome in short

- **Implemented: dual-CCD X3D configuration.** This was the strongest finding, and it fixes advice
  Warden got wrong rather than adding a tweak.
- **Reclassified:** nic_im_off moved to the new **Performance Experimental** tier.
- **Rejected or deferred:** every other candidate, with the reasons below.
- **Measurement:** comparisons now ask for 5+ runs when runs vary by more than 5%.

The catalogue grows by no new tweak. None of the remaining candidates met the bar, and adding weak ones
to fill the list was explicitly ruled out.

## Implemented

### A. Dual-CCD X3D: Balanced plan, V-Cache driver (readiness and recommendations)

- **Processors:** Ryzen 9 7900X3D, 7950X3D, 9900X3D and 9950X3D. Only one CCD has the 3D V-Cache.
- **Evidence:** manufacturer-documented, plus independently measured.
  - AMD's install guidance asks for the chipset driver (3D V-Cache Performance Optimizer), Game Mode and an
    up-to-date Xbox Game Bar. Reported AMD guidance (XDA, via WindowsForum) is the Balanced plan for dual-CCD
    parts.
  - The driver parks the frequency CCD while a game runs. High-performance plans disable core parking.
  - Measured effect of running on the V-Cache CCD: large gains in cache-sensitive titles. PCWorld
    measured +20% in Shadow of the Tomb Raider on the V-Cache cores, and Factorio more than doubled when
    forced onto them. TechPowerUp's 7800X3D review documents parking failures on the 7950X3D ("Core Parking
    Fail"), but its figures don't isolate working vs failing parking, so no parking percentage is claimed.
  - No 1% low comparison of Balanced vs High performance was found, so the effect on lows is not claimed.
- **What was wrong before:**
  - The readiness score marked Balanced as "Needs attention" and told every desktop to use a
    high-performance plan.
  - A high-performance plan that was already active, set by the user or another tool, showed as "Already
    configured".
  - On these processors, that advice works against AMD's scheduling.
- **Change:**
  - Readiness reverses the power-plan check on dual-CCD X3D: a plan with core parking is Optimized, and a
    high-performance plan needs attention.
  - A new "3D V-Cache driver" check verifies that `amd3dvcache` is installed and running. This only reads
    the service's state.
  - The recommendation engine flags an active high-performance plan on these CPUs (Unsupported) instead of
    "Already configured".
  - Warden already refused to apply its own power plan on them, and the Competitive profile skips it.
- **Nothing is changed automatically.** Warden explains the issue and points to Power Options, or to Revert
  if Warden set the plan.
- **Single-CCD X3D (7800X3D, 9800X3D):** the dual-CCD rule doesn't apply. There is only one CCD to schedule
  on.
- **After the accuracy pass:** with `power_plan` now Experimental, readiness on every other processor shows the active plan
  without scoring it, and no longer recommends a high-performance plan.

### B. Performance Experimental tier; nic_im_off moved into it

- **Evidence:** manufacturer-documented for latency. Microsoft's network tuning guidance and Intel's
  Ethernet tuning guide both say to disable interrupt moderation where the lowest latency matters, and
  both name the CPU cost.
- **Game evidence:** none. No independent measurement of game frame times, 1% lows or in-game latency was
  found, so the gain in games is **theoretical**.
- **Tier rules, enforced in code and tests:**
  - Off by default. The catalogue's Apply opens an opt-in that shows what changes, supported hardware,
    possible benefit, evidence, trade-offs, restoration and how to measure the result. The Turn on button
    stays disabled until "I understand this is experimental and may not help" is ticked.
  - No profile ever applies one, built-in or custom. A profile keeps one the user already turned on, and
    Stock reverts it.
  - The exact original value is backed up per adapter, ownership-aware, and restored by Revert or Revert
    everything (unchanged NIC rules).
  - Anti-cheat review: a documented driver keyword in the adapter's registry key. No process access,
    injection, hooks, drivers or monitoring.

### C. Measurement rule: high run-to-run variance

The comparison already refuses to estimate noise with fewer than 3 runs per group. It shows ranges,
run-to-run CV and "within your run-to-run variation", and lists Warden changes between runs as
association, not causation.

New: when any group's average FPS, 1% low or 99th percentile varies by more than 5% from run to run,
the comparison asks for 5 or more runs per configuration, with the same scene, settings and background
load and the PC warmed up. The opt-in dialog gives the same protocol.

Driver updates, game patches and thermals remain invisible to Warden. The comparison already says so,
and nothing claims causation.

## Rejected or deferred

| Candidate | Evidence found | Decision |
|---|---|---|
| X3D "prefer cache CCD" registry (`amd3dvcache\Preferences\DefaultType`) | Community-reported. AMD documents an equivalent mode for Linux (`amd_x3d_mode`), but the Windows value is undocumented, may not be honoured by current drivers, and a forum report says forcing the cache CCD was slower than Game Bar detection in some games. | **Deferred.** Not documented on Windows and can't be verified on a dual-CCD test machine. Revisit if AMD documents it. |
| Processor EPP / boost mode via hidden power settings | No Windows measurement found. On Linux, a per-core EPP boost patch regressed tail frame times 13-21% on a Steam Deck (Phoronix). AMD PPM and Intel drivers manage these. | **Rejected.** Unmeasured on Windows, with evidence it can hurt lows. Also too close to "force maximum performance". |
| Disable core parking / 100% minimum processor state | Measured to **hurt** dual-CCD X3D (above). Elsewhere mixed. | **Rejected** (also excluded by the brief). |
| CPPC preferred-core settings | BIOS / firmware only. | **Out of scope.** Warden doesn't change firmware. |
| Disable VBS / Memory Integrity | Independently measured: typically about 5%, up to 10% in some games (Tom's Hardware, RTX 4090). ComputerBase (2024, Ryzen 7 9700X, three Windows builds): +3.9% to +5.0% average and +3.2% to +6.9% 1% lows with it off, two games over 10%. Microsoft began turning it on by default on eligible PCs from October 2026; PCs where it was already off are left alone. | **Rejected.** It disables a security protection. The brief and Warden's rules forbid that. Warden shows whether it's running, as information only. |
| AMD Anti-Lag / NVIDIA Low Latency (driver settings) | Manufacturer-documented latency reduction. AMD's Anti-Lag+ hooked game DLLs and caused VAC bans in Counter-Strike 2 (October 2023). | **Rejected.** Driver latency features are configured in the vendor's own app; Warden won't touch anything with that anti-cheat history. |
| Disable fullscreen optimizations | Mixed; modern flip-model presentation makes it moot. | **Rejected.** windowed_opt covers the documented part. |
| Disable multiplane overlay (MPO) | Vendor guidance is about flicker fixes, not performance. | **Rejected.** |
| GPU MSI mode / interrupt affinity | Community-reported; modern GPUs already use MSI. | **Rejected.** |
| Standby-list clearing, timer resolution tools | Community-reported. Standby clearing needs an undocumented kernel interface. Since Windows 10 2004, a timer tool only changes programs that ask for a timer resolution themselves (most games do); Windows 11 also stops honouring it for minimized or hidden windows (Microsoft, timeBeginPeriod). | **Rejected** (undocumented interfaces are excluded). |
| Memory compression, SysMain, paging tweaks | No credible gaming measurement. | **Rejected.** |
| NIC buffers, offloads, RSC, flow control, RSS queues | Throughput-oriented. RSC coalesces TCP only, and most game traffic is UDP. No game measurement. | **Rejected** as optimizations (still shown read-only on Adapter configuration). Offloads and RSS that were turned off can be put back to the driver's default. |
| Adapter power management ("allow the computer to turn off this device") | Affects sleep, not latency while active. | **Rejected.** |
| Windows 11 24H2+ AMD branch-prediction update | Independently measured, 3-13% on Zen 4/5. It is an OS update, not a setting. | **Not a tweak.** This PC (25H2) already has it. |

Measured gains that do exist sit in configuration Warden already handles (Game Mode, HAGS for frame
generation, windowed_opt) or in the dual-CCD X3D fix above. The remaining "big gain" claims were
community-only, disabled a security protection, or carried anti-cheat risk.

### Sources (accessed 2026-12-12)

- TechPowerUp, "AMD Ryzen 7 7800X3D Review" (Core Parking Fail page). Tom's Hardware, "Tested: Default Windows
  VBS Setting Slows Games Up to 10%".
- PCWorld, "How AMD's Ryzen 7950X3D V-Cache works on Windows".
- WindowsForum (citing XDA), "AMD Ryzen dual-CCD X3D gaming: why Windows Balanced power plan matters".
- Tom's Hardware forum post quoting AMD's Ryzen 7000X3D install guide (chipset driver, Game Mode, Game Bar).
- Microsoft Learn, "Performance Tuning Network Adapters" and "Tuning a Network Adapter for Network Subsystem
  Performance".
- Intel, "Ethernet 700/800 Series Windows Performance Tuning Guide" (interrupt moderation).
- Phoronix, AMD P-State per-core EPP boost patch results.
- PC Gamer / Tom's Hardware, Anti-Lag+ and Counter-Strike 2 VAC bans (October 2023).

# Debloat and the BIOS guide

Neither adds a tweak to the catalogue above or to the Tweaks page. The evidence for each item lives with
the feature: `docs/design/v0.7-debloat-and-bios.md` ("As built for 0.7.0", which also lists the limits),
`research_notes/debloat-identifiers.md` and `research_notes/bios-menu-paths.md`.

## Debloat (Optimize > Debloat)

- **Classes:** the page uses its own **Recommended / Situational** (`src/debloat/mod.rs`), a judgement of
  what is lost, not of measured benefit. **No item has measured evidence of a gaming benefit**, and each
  item's Benefit line says so; the page's standing notice says tests found no meaningful frame-rate gain
  from debloating alone.
- **Through the tweak engine:** the eight services and the Widgets policy are HKLM registry values
  (`Start`; `AllowNewsAndInterests`), so they use the same backup, verify, C3-aware Revert, History, Revert
  everything and uninstaller restore as the tweaks above. The engine knows them only by id
  (`debloat::tweak_info`): class Situational, tier Advanced, never in a profile and not listed on the
  Tweaks page. A service change takes effect after a restart; the Widgets policy takes effect after
  signing out (its description and the Debloat item say so), although the engine marks all nine with
  the same restart flag. The Registry safety rules above apply to them.
- **Not through the engine:** Store apps are removed for the signed-in user in the window's own process,
  recorded in History as not restorable by Warden, and reinstalled from the Store.

## BIOS guide (System > BIOS guide)

Advice only (`src/bios_guide.rs`): Warden writes nothing to firmware and nothing to Windows for it. Its
classes are **Recommended / Optional / Advanced / Leave as it is**, separate from the tweak classes.
Benefit figures (PBO about 2-4% on the Ryzen 7 9800X3D, Resizable BAR from a slight loss to about 6%,
Intel 200S Boost about 7%) are **independently measured** by reviewers, cited per setting, and not
measured by Warden. Menu paths are documentation-verified only.

---

# Accuracy pass and network settings

Research of 2026-12-14, copied into the repo: `docs/research/0.8-gaming-and-wording.md` (Part 1 wording
and classifications, Part 2 new gaming items) and `docs/research/0.8-network.md` (ping, jitter and loss).
Sections 1-11 above keep the original research; where they disagree with this section, this section wins.
The class is still a judgement of the evidence, not a measurement of your PC.

## Classification changes

| id | Before | Now | Why |
|---|---|---|---|
| power_plan | Situational / Advanced, in Competitive | **Experimental** / Advanced, in no profile | No controlled game frame-time test on current Windows; AMD dual-CCD X3D needs Balanced; Intel says Balanced gives full performance on Core Ultra 200S. |
| network_throttling | Situational / Advanced | **Experimental** / Advanced, in no profile; reworded ("Turn off the media playback network limit") | Documented only for Vista; current MMCSS docs don't mention it; game traffic is far below the limit, so no effect on ping; the one measurement found higher NDIS DPC latency with it off. The maintainer asked for a rewrite, not retirement. |
| nagle_off | Situational / Advanced | **Experimental** / Advanced; renamed "Turn off TCP delayed acknowledgements" | Writes only `TcpAckFrequency = 1`. `TCPNoDelay` is no longer written (undocumented at that location); a backup from an older version that includes it is still restored exactly. Most competitive games use UDP. |
| game_dvr_off | Situational / Recommended, broad change | Situational / Recommended, **narrow change**; renamed "Turn off Game Bar background recording" | Writes only `HistoricalCaptureEnabled = 0` (HKCU GameDVR). Status is "Applied" when the value is 0 or absent (Windows' default), so it is offered only while background recording is on ("Nothing to gain" otherwise, and profiles keep it as it is). Older versions wrote `GameDVR_Enabled = 0` and `AppCaptureEnabled = 0`; those stay restorable, and such a backup is judged by them until reverted. |
| hags | applies_to named AMD RX 5000 | AMD **RX 7000 and newer** (Adrenalin 23.12.1, Windows 11 22H2+); DLSS Frame Generation needs RTX 40+ | AMD release notes. |

## HAGS: the state the driver reports

`D3DKMTEnumAdapters2` + `D3DKMTQueryAdapterInfo(KMTQAITYPE_WDDM_2_7_CAPS)` (windows-sys
`Wdk_Graphics_Direct3D`, read-only, no administrator rights), bit 0 `HwSchSupported`, bit 1
`HwSchEnabled`, bit 2 `HwSchEnabledByDefault`; adapters that don't support it are ignored for on/off, and
supporting adapters that disagree are reported as "different states", never as on.

- No adapter supports it and `HwSchMode` isn't Warden's 2: **Unsupported**, never offered ("This graphics
  card's driver doesn't support it."). This closes the RX 5000/6000 case.
- `HwSchMode` absent: status stays "Windows default" (so a revert still verifies), and the recommendation
  says what the driver reports: on by default (Already configured, profiles keep it) or off by default
  (offered on Tweaks; Competitive only applies it on GeForce RTX 40 series and newer). A difference between running and default state is shown as "until the next restart".
- The query failing on every adapter: behaviour unchanged from older versions of Warden.
- **Unverified:** the bit layout comes from `d3dkmthk.h` and the windows-rs binding (the Microsoft Learn
  struct page returned 404). Confirm on a real NVIDIA PC and an AMD reference PC, unelevated, with HAGS on
  and off.

## New network corrections

Both are corrections (listed only while there is something to correct or something Warden changed).

- **fix_tcp_defaults, "Restore Windows' TCP settings"** (Situational / Recommended; Competitive and
  Balanced). Reads the Internet and InternetCustom templates in-process from WMI (`root\StandardCimv2`
  `MSFT_NetTCPSetting`, the class behind `Get-NetTCPSetting`; no PowerShell), mapping its numbers to the
  `Get-NetTCPSetting` enum names with a fixed table (an unknown number makes the item Unknown).
  Flags auto-tuning other than Normal and ECN other than Disabled (Internet template, set globally with
  `netsh interface tcp set global`), and a congestion provider other than CUBIC or Default per template
  (`netsh interface tcp set supplemental template=... congestionprovider=...`). Backup: each changed
  setting's original and written value in `extras["correction.fix_tcp_defaults"]`. Apply reads back and
  puts everything back if Windows doesn't report the new values. Revert restores each original exactly,
  keeps a value changed again after Warden's change (C3), and passes netsh only values from fixed lists
  (an edited backup can't inject arguments). A value Warden couldn't restore (for example LEDBAT) makes
  the item Unsupported and nothing is changed. The text mentions the BBR2 loopback reports on 24H2.
  **Unverified:** that `netsh ... set global` changes the Internet template's AutoTuningLevelLocal and
  EcnCapability as read back (the read-back check fails safe if not), and the ECN default
  on 24H2/25H2 (Disabled on a reference 25H2 PC).
- **fix_wifi_power, "Wi-Fi at full performance when plugged in"** (Situational / Advanced; Competitive
  only). The power plan value Wireless Adapter Settings > Power Saving Mode (subgroup
  `19cbb8fa-5279-450e-9fac-8a3d5fedd0c1`, setting `12bbebe6-58d6-4636-95bb-3217ef867c1a`), plugged-in (AC)
  index only, written with the same power API, backup and exact revert as the processor corrections.
  Index 0 is Maximum Performance (read from `powercfg /query` on Windows 11 25H2, en-US: 0 Maximum
  Performance, 1 Low, 2 Medium, 3 Maximum Power Saving). Offered only while an active adapter is Wi-Fi
  (`*IfType` 71) with a network address and the AC index isn't 0; the text says it only helps while connected
over Wi-Fi. Not treated as a deliberate laptop limit (laptops are its main
  case). Approximation: the research asks for "Wi-Fi is the primary route"; Warden checks for any active
  Wi-Fi adapter that is connected with an IPv4 address (0.8.1: a stale DHCP lease doesn't count).

## Wording changes (Part 1 of the gaming research)

Applied as written for power_plan, game_mode (X3D dependency; the 2026 MakeUseOf single-PC test with up to
12% lower 1% lows in two games and slightly higher ones in Warzone), game_dvr_off, hags, network_throttling (network research
section 6, with class Experimental), nagle_off, windowed_opt (DirectX 10 and 11 only; Auto HDR turns it
on; no confirmed default change; 24H2 alt-tab reports), fix_cpu_max_state, the recommendation reasons
(HAGS on NVIDIA, windowed_opt, power_plan) and the Competitive profile description. gpu_pref and the
per-game CPU priority dialog were checked and need no change; whether per-game priority stays is maintainer
decision D6. Debloat's Snipping Tool text belongs to the debloat feature (see open items).

## Researched, not built (network)

| Item | Verdict | Why not built now |
|---|---|---|
| SystemResponsiveness | Audit only, no tweak | Values below 10 are clamped to 20; 100 disables MMCSS. An audit flag (below 10: no effect; 100: offer 20) belongs to the audit. Windows 11 default still to confirm in Sandbox. |
| Vendor power-saving Ethernet features (Green Ethernet, Advanced EEE, Gigabit Lite) | Experimental | Keyword names unverified on real drivers; needs an adapter restart. |
| Wi-Fi media streaming mode while a game runs | Experimental | Needs game detection and a WLAN session; revert-on-close and driver support unverified. |
| Intel Roaming Aggressiveness, preferred band, MIMO power save | Experimental | Vendor-specific keywords, unverified names. |
| Receive buffers raise | Experimental | Only with measured InDiscards during the bufferbloat test; needs that gate first. |
| QoS DSCP marking for a game | Experimental | ISP edges usually clear DSCP; verification needs a packet capture step. |
| Background uploader throttle (QoS) | Situational | NetQos on non-domain Home/Pro unverified; needs the bufferbloat trigger. |
| Delivery Optimization caps | Situational | Mainly for slow links; a finding first. |
| Router SQM guidance, dual-target connection check | Recommended (diagnostic) | Diagnostics feature, not a tweak. |
| RSC, LSO, flow control, transmit buffers, RSS queues, PnPCapabilities, IPv6 off, MTU, autoconfig off, NonBestEffortLimit | Don't build | Placebo or harmful by the research. |

## Open items (accuracy pass)

1. **game_dvr_off narrow change:** in Sandbox with Game Bar, set `HistoricalCaptureEnabled` 1 then 0 and
   confirm the Settings switch follows and that Win+Alt+G and Win+Alt+PrtScn still record. Replaces open
   item 1 above for new applications; applications by older versions still turned capture off entirely.
2. **HAGS caps** on real NVIDIA and AMD hardware (see above).
3. **TCP correction** in Sandbox, elevated: set autotuning restricted, ECN enabled and BBR2, then apply
   and revert, and check every value read back; ECN default on
   24H2.
4. **Wi-Fi correction** on a laptop with Wi-Fi: apply, check `powercfg /query` AC index 0, revert to the
   earlier index.
5. Whether the NDIS limit is still active on Windows 11 24H2/25H2 (network research section 7 item 1).

## What the older corrections write

Each is offered only while Warden finds the problem it fixes, and Revert puts back your own earlier
value.

| Correction | What it writes | Restart |
|---|---|---|
| fix_trim | `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\DisableDeleteNotification` = 0 | Yes |
| fix_pagefile | `PagingFiles` in `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management` = `?:\pagefile.sys` (Windows manages the size) | Yes |
| fix_cpu_boost | "Processor performance boost mode", plugged in, of the active power plan: Windows' default for that plan | No |
| fix_cpu_max_state | "Maximum processor state", plugged in, of the active power plan: 100% | No |
| fix_cpu_epp | "Energy performance preference", plugged in, of the active power plan: Windows' default for that plan | No |

On processors with performance and efficiency cores, Windows keeps separate values for the performance
cores. The three processor corrections don't change those; Diagnostics reports a limit on them and says
how to change it.

The other five (Wi-Fi power saving, TCP defaults, network offloads and the two below) have their own
sections.

## 0.8.4: put back Windows' defaults (adversarial review, 2026-12-16)

Both are registry corrections like fix_trim (see "What the older corrections write"): listed only while the value is changed or Warden changed
it, and Revert restores the user's own earlier value from the backup (not the Windows default).
Situational / Advanced; in the Competitive and Balanced profiles, so switching profile doesn't undo
them.

- **fix_priority_separation, "Restore Windows' processor scheduling"**. Writes
  `HKLM\SYSTEM\CurrentControlSet\Control\PriorityControl\Win32PrioritySeparation` = 2. Offered only
  for long time slices (bits 4-5 = 01, for example 0x16 or 0x18, the "Background services" choice);
  other non-default short values stay report-only. Long slices are the server setting. The review
  found one data set (Alchemy 2024: Fortnite, i5-10400F, Windows 10, 5 trials per value; a seller of
  tuning services) where the six long-quantum values averaged about 3% below the short ones and no
  value beat the default; Windows 11 24H2 changed the quantum table. The finding stays Informational,
  with that evidence; only the option to put back the default is new. The text
  says to keep "Background services" if chosen on purpose. No restart (Performance Options applies it
  at once). **Unverified:** that the change takes effect without a restart on 24H2/25H2.
- **fix_fast_send_datagram, "Restore Windows' datagram send threshold"**. Writes
  `HKLM\SYSTEM\CurrentControlSet\Services\AFD\Parameters\FastSendDatagramThreshold` = 1024, the
  documented default (the same as the value absent). Offered only when another value is set (often
  64000 from some optimizer guides, no measurement). Microsoft: the default "was found by testing to
  be the best overall value" and changing it "is not generally recommended" (Appendix C: Windows Sockets
  and DNS Registry Parameters, Windows Server 2003 documentation). VMware's 1500 for large UDP sends in
  virtual machines is named as a reason to keep a value. Needs a restart (AFD reads it at start).

Not built: the boot-setting part of the review (`useplatformtick` / `useplatformclock` /
`disabledynamictick` reads and resets need bcdedit as administrator). A forced `useplatformclock` is
found by its effect instead: Diagnostics measures how long Windows takes to read its clock.

Status of the 0.8.4 checks (2026-12-17):

6. **Processor scheduling correction** in Sandbox (**passed** in Windows Sandbox, 2026-12-17), elevated: set 0x18, apply (value 2, finding gone),
   revert (0x18 back); set 0x26 and check it isn't offered.
7. **Datagram correction** in Sandbox (**passed** in Windows Sandbox, 2026-12-17), elevated: set 64000, apply (1024), revert (64000 back); with
   the value absent, check it isn't offered.
8. **Memory Integrity state**: (**partly checked**: read unelevated on Windows 11 25H2 with it on; Windows 10 and the off state not yet checked) check Win32_DeviceGuard reads unelevated on Windows 10 22H2 and 11 25H2,
   on a PC with Memory Integrity on and one with it off.
9. **Modern Standby gate**: (**partly checked**: unchanged on a desktop; not yet checked on a Modern Standby laptop) on a Modern Standby laptop, the power plan shows as not supported; on a
   desktop (S3), unchanged.
