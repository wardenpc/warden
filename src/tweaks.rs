//! System tweaks: documented registry settings, powercfg (per-game CPU priority: crate::priority),
//! and a one-shot DNS cache flush.
//!
//! Anti-cheat safety: nothing here opens handles to other processes, injects,
//! reads foreign memory, or enumerates running processes (games are configured
//! by executable name only). Only documented Win32 APIs and Windows tools are used.

use crate::backup::{self, Backup, RegValue};
use crate::history::{self, ChangeKind};
use crate::util;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    Performance,
    Network,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Applied,
    NotApplied,
    Partial,
    Unknown,
    /// Warden's value isn't set and Windows decides the effective state (HAGS
    /// with no `HwSchMode`; the recommendation says what the driver reports;
    /// windowed_opt with no entry). Never treated as "off" (maintainer decision
    /// 2026-12-12).
    WindowsDefault,
    /// No hardware in this PC supports it (e.g. no adapter offers the setting).
    Unsupported,
}

/// Why a change Warden made isn't in effect now although nobody undid it:
/// `status` judges the adapter or power plan in use, not the changed one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elsewhere {
    /// Still set on the adapter Warden changed; the one in use is another.
    OtherAdapter,
    /// The same, with the changed adapter in use beside another one.
    NotEveryAdapter,
    AdapterGone,
    /// Still set in the power plan Warden corrected; another one is active.
    OtherPlan,
    PlanGone,
}

impl Elsewhere {
    pub fn note(self) -> &'static str {
        match self {
            Elsewhere::OtherAdapter => {
                "This is set on the network adapter it was applied to, not on the one in use now."
            }
            Elsewhere::NotEveryAdapter => {
                "This is set on the network adapter it was applied to, not on every adapter in use now."
            }
            Elsewhere::AdapterGone => "The network adapter this was applied to was removed or reinstalled.",
            Elsewhere::OtherPlan => "Warden corrected this in another power plan; the active plan has its own value.",
            Elsewhere::PlanGone => {
                "The power plan Warden corrected this in no longer exists; the active plan has its own value."
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct TweakInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// What Warden changes, exactly.
    pub description: &'static str,
    /// Short honest tag shown in the UI, e.g. "TCP traffic only".
    pub impact: &'static str,
    pub category: Category,
    pub needs_admin: bool,
    pub needs_reboot: bool,
    /// The single authoritative classification (plan H; maintainer decision
    /// 2026-12-12). Not a measurement result: see `rationale` and
    /// docs/optimizations.md for the evidence behind it.
    pub class: TweakClass,
    /// Catalogue tier (v0.5): Recommended, or Advanced (situational or
    /// limited evidence, off by default, shown with warnings).
    pub tier: Tier,
    /// Which hardware / setups it is meant for (shown in the info popover;
    /// the recommendation engine checks the machine-readable part).
    pub applies_to: &'static str,
    /// Why it has this classification, and how strong the evidence is.
    pub rationale: &'static str,
    /// What it can help with, and when.
    pub advantages: &'static str,
    /// Disadvantages, side effects and warnings.
    pub downsides: &'static str,
}

/// Catalogue tier (v0.5).
/// - Recommended: credible evidence, understood behaviour, identifiable
///   applicability, reliable restoration.
/// - Advanced: situational or limited evidence; off by default, with warnings.
/// - PerformanceExperimental: potentially impactful on latency or frame-time
///   consistency, but less established. Off by default, never part of any
///   built-in profile, and applied from the catalogue only after an explicit
///   opt-in that shows the supported hardware, benefits, trade-offs and how
///   to measure the result.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    Recommended,
    Advanced,
    PerformanceExperimental,
}

impl Tier {
    pub fn label(&self) -> &'static str {
        match self {
            Tier::Recommended => "Recommended",
            Tier::Advanced => "Advanced",
            Tier::PerformanceExperimental => "Performance Experimental",
        }
    }

    /// Applying from the catalogue needs the explicit opt-in confirmation.
    pub fn needs_opt_in(&self) -> bool {
        matches!(self, Tier::PerformanceExperimental)
    }
}

/// Evidence-based classification (plan H). Nothing is promoted automatically.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TweakClass {
    /// Reproducible measured benefit for gaming on current Windows. No tweak
    /// currently meets this bar.
    #[allow(dead_code)] // part of the approved scale; unused until evidence supports it
    VerifiedBenefit,
    /// A real but limited benefit in identifiable workloads or hardware.
    Situational,
    /// Plausible mechanism, benefit not established.
    Experimental,
    /// Evidence says it doesn't help or can hurt.
    #[allow(dead_code)] // part of the approved scale; no active tweak uses it
    NotRecommended,
}

impl TweakClass {
    pub fn label(&self) -> &'static str {
        match self {
            TweakClass::VerifiedBenefit => "Verified benefit",
            TweakClass::Situational => "Situational",
            TweakClass::Experimental => "Experimental",
            TweakClass::NotRecommended => "Not recommended",
        }
    }
}

/// A tweak that can no longer be applied but stays restorable for anyone who
/// applied it with an earlier Warden (maintainer decision 2026-12-12, section 5).
#[derive(Clone, Debug)]
pub struct RetiredTweak {
    pub id: &'static str,
    pub name: &'static str,
    pub needs_admin: bool,
    pub needs_reboot: bool,
    /// Why it was retired (shown next to its Revert button).
    pub reason: &'static str,
}

/// Retired tweaks: never offered for new applications, always restorable
/// from Warden's original backup.
pub fn retired() -> Vec<RetiredTweak> {
    vec![RetiredTweak {
        id: "mmcss_games",
        name: "Multimedia scheduler: prioritise games (retired)",
        needs_admin: true,
        needs_reboot: true,
        reason: "No longer offered. It changed five MMCSS values, but MMCSS only affects programs that \
                 register with it, Microsoft documents two of those values as unused and a third as overridden, \
                 and no measured gaming benefit was found. Revert restores the values you had before Warden.",
    }]
}

fn retired_info(id: &str) -> Option<RetiredTweak> {
    retired().into_iter().find(|t| t.id == id)
}

/// Display name of an active or retired tweak.
pub fn display_name(id: &str) -> Option<&'static str> {
    info(id).map(|t| t.name).or_else(|| retired_info(id).map(|t| t.name))
}

// ---------------------------------------------------------------------------
// Tweak catalogue
// ---------------------------------------------------------------------------

const SYSTEM_PROFILE: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile";
const PRIORITY_CONTROL: &str = r"SYSTEM\CurrentControlSet\Control\PriorityControl";
const AFD_PARAMETERS: &str = r"SYSTEM\CurrentControlSet\Services\AFD\Parameters";
/// Microsoft: the default 1024 "was found by testing to be the best overall
/// value"; changing it "is not generally recommended" (Appendix C: Windows
/// Sockets and DNS Registry Parameters, Windows Server 2003 documentation).
const DATAGRAM_DEFAULT_BYTES: u32 = 1024;

/// Pure: Win32PrioritySeparation bits 4-5 = 01 select long time slices
/// (same decoding as the finding in `crate::findings`).
fn long_time_slices(v: u32) -> bool {
    (v >> 4) & 3 == 1
}
const GAMES_TASK: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile\Tasks\Games";
const TCPIP_INTERFACES: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
const HAGS_KEY: &str = r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers";
const GAMEDVR_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\GameDVR";
/// "Record what happened" (background recording): 1 on, 0 or absent off.
const HISTORICAL_CAPTURE: &str = crate::audit::HISTORICAL_CAPTURE;

pub(crate) const ULTIMATE_GUID: &str = "e9a42b02-d5df-448d-aa00-03f14749eb61";
pub(crate) const HIGH_PERF_GUID: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
pub(crate) const BALANCED_GUID: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
/// Windows' built-in "Power saver" plan (never set by Warden; only a known
/// plan to go back to).
pub(crate) const POWER_SAVER_GUID: &str = "a1841308-3541-4fab-bc81-f71556f20b4a";
pub(crate) const EXTRA_PREV_PLAN: &str = "power_plan.previous";
pub(crate) const EXTRA_CREATED_PLAN: &str = "power_plan.created";
/// Plans that existed just before Warden duplicated one (C7, see `recover_pending_plan`).
pub(crate) const EXTRA_PENDING_PLAN: &str = "power_plan.pending";

/// Tweaks available for new applications (0.8 classes from the research in
/// docs/research). Retired tweaks are in [`retired`].
pub fn all() -> Vec<TweakInfo> {
    vec![
        TweakInfo {
            id: "power_plan",
            name: "High-performance power plan",
            description: "Activates the Ultimate Performance plan, or High performance where Ultimate isn't \
                          available. If the plan doesn't exist, Warden creates it from the Windows template. Revert \
                          re-activates the plan you had before.",
            impact: "Clock ramp-up. No measured game gain",
            category: Category::Performance,
            needs_admin: false,
            needs_reboot: false,
            // 0.8 research: no controlled game measurement on current Windows,
            // and AMD and Intel tune current processors for Balanced.
            class: TweakClass::Experimental,
            tier: Tier::Advanced,
            applies_to: "Desktops on AC power. Not laptops on battery. Not Ryzen 9 X3D processors with two CCDs \
                         (7900X3D, 7950X3D, 9900X3D, 9950X3D), which need the Balanced plan. On Intel Core Ultra \
                         200S processors, Intel says Balanced already gives full performance on an up-to-date \
                         Windows.",
            rationale: "High-performance plans keep the processor at a higher minimum speed and stop core parking, \
                        so clocks respond faster to sudden load. No controlled test of game frame times on current \
                        Windows was found. AMD and Intel tune current processors for the Balanced plan, and on some \
                        AMD processors a high-performance plan makes games slower. GPU-bound games usually show no \
                        difference.",
            advantages: "Faster clock response and no core parking. It may steady frame times in some CPU-bound \
                         games, but no reliable measurement shows it.",
            downsides: "Higher idle power, heat and fan noise. Shorter battery life on laptops, where Windows may \
                        not offer Ultimate Performance at all. Ryzen CPUs with two CCDs and 3D V-Cache (7900X3D, \
                        7950X3D and similar) use the Balanced plan's core parking to keep games on the V-Cache \
                        CCD, so a high-performance plan can make games slower on them.",
        },
        TweakInfo {
            id: "game_mode",
            name: "Windows Game Mode",
            description: "Sets AutoGameModeEnabled = 1 and AllowAutoGameMode = 1 under \
                          HKCU\\Software\\Microsoft\\GameBar. Game Mode is on by default in most current Windows \
                          installs, so this usually only matters if it was turned off.",
            impact: "Fewer background interruptions",
            category: Category::Performance,
            needs_admin: false,
            needs_reboot: false,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "Any PC running Windows 10 or 11. Needed on Ryzen 9 X3D processors with two CCDs, where \
                         AMD's driver relies on Game Mode and Game Bar to keep games on the V-Cache cores.",
            rationale: "Game Mode is Microsoft's supported gaming feature. The foreground game gets priority, and \
                        Windows Update holds back driver installs and restart notices while you play (other updates \
                        can still download). Independent tests found better 1% lows mainly when background work \
                        competes for the CPU. Other tests found no change. One 2026 test on a single PC (MakeUseOf) \
                        found up to 12% lower 1% lows with Game Mode on in two games, and slightly higher ones in \
                        Call of Duty: Warzone.",
            advantages: "Fewer background interruptions while you play. Can raise minimum FPS when the PC is busy \
                         in the background.",
            downsides: "Restart notices and driver installs are held back while a game runs. \
                        Background programs such as video or streaming can get less CPU time and stutter. Average \
                        FPS usually doesn't change.",
        },
        TweakInfo {
            id: "game_dvr_off",
            name: "Turn off Game Bar background recording",
            description: "Sets HistoricalCaptureEnabled = 0 under \
                          HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR, the \"Record what happened\" \
                          switch in Settings > Gaming > Captures. Only background recording is turned off. Older \
                          versions of Warden turned off Game Bar capture entirely (GameDVR_Enabled and \
                          AppCaptureEnabled); Revert still restores those values for anyone who applied it then.",
            impact: "Background recording cost, only if it was on",
            category: Category::Performance,
            needs_admin: false,
            needs_reboot: false,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "PCs where Game Bar's background recording (\"Record what happened\") is on and you don't \
                         use it. Offered only while it is on.",
            rationale: "Background recording is off by default in Windows. When it is on, Game Bar keeps recording \
                        the last minutes of play in every game, which costs some performance (one independent test \
                        measured a small FPS loss while recording). When it is already off there is nothing to \
                        gain, so Warden doesn't offer this.",
            advantages: "Removes the cost of background recording. Manual Game Bar clips and screenshots aren't \
                         turned off by this switch.",
            downsides: "Instant replay (\"Record what happened\") stops until you turn it back on. Other recording \
                        software isn't affected. No gain if background recording was off, which is the Windows \
                        default.",
        },
        TweakInfo {
            id: "hags",
            name: "Hardware-accelerated GPU scheduling",
            description: "Sets HwSchMode = 2 under HKLM\\SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers, so \
                          the GPU manages its own scheduling queue. When HwSchMode isn't set, Windows and the \
                          driver decide. Warden reads the state the driver reports.",
            impact: "Frame pacing (GPU-dependent)",
            category: Category::Performance,
            needs_admin: true,
            needs_reboot: true,
            class: TweakClass::Situational,
            tier: Tier::Advanced,
            applies_to: "Graphics cards whose driver supports it: NVIDIA GTX 10 series and newer, and AMD Radeon \
                         RX 7000 series and newer on Windows 11 22H2 or later. Intel support depends on the GPU and \
                         driver. If Settings > System > Display > Graphics doesn't show the switch, the driver \
                         doesn't support it. Required for NVIDIA DLSS Frame Generation (RTX 40 series and newer).",
            rationale: "The same setting as Settings > System > Display > Graphics. NVIDIA requires it for DLSS \
                        Frame Generation. Independent multi-game tests show most games unchanged, with some \
                        better and some worse depending on GPU, driver and game.",
            advantages: "Enables DLSS Frame Generation. Smoother frame pacing on some systems.",
            downsides: "Some GPU, driver and game combinations stutter, have capture problems or run slightly \
                        slower with it on.",
        },
        TweakInfo {
            id: "network_throttling",
            name: "Turn off the media playback network limit",
            description: "Sets NetworkThrottlingIndex to 0xFFFFFFFF (off) under HKLM\\SOFTWARE\\Microsoft\\Windows \
                          NT\\CurrentVersion\\Multimedia\\SystemProfile. Microsoft added this limit in Windows \
                          Vista: while audio or video plays through the multimedia scheduler, Windows passes at \
                          most about 10,000 incoming network packets per second to the network stack, so heavy \
                          downloads can't make playback stutter. The default value is 10 (packets per millisecond).",
            impact: "Large downloads and network file copies while audio or video plays. Not ping.",
            category: Category::Network,
            needs_admin: true,
            needs_reboot: true,
            // 0.8 research: documented only for Vista, no gaming benefit, and
            // the one measurement found higher driver latency with it off.
            class: TweakClass::Experimental,
            tier: Tier::Advanced,
            applies_to: "PCs that download faster than about 100 Mb/s, or copy large files over a gigabit network, \
                         while music, video or voice chat is playing, and see those transfers slow down.",
            rationale: "Microsoft explained this limit in 2007 for Vista. Its current documentation no longer \
                        mentions the setting, and Warden hasn't found a measurement showing whether Windows 10 or \
                        11 still applies it the same way. A game sends and receives tens to a few hundred packets \
                        per second, far below the limit, so this doesn't lower ping, jitter or packet loss. No \
                        gaming benefit has been shown.",
            advantages: "Can restore full download or copy speed on fast connections while media plays, if the \
                         limit is still active on your Windows version.",
            downsides: "Network processing can take CPU time from audio and video during heavy transfers, which is \
                        what the limit prevents, so playback may crackle or stutter. One measurement on a single \
                        Windows 10 PC found higher network driver (NDIS) DPC latency with the limit off. That \
                        hasn't been reproduced more widely. Needs a restart. Revert restores your previous value.",
        },
        TweakInfo {
            id: "nagle_off",
            name: "Turn off TCP delayed acknowledgements",
            description: "Sets TcpAckFrequency = 1 under \
                          HKLM\\SYSTEM\\CurrentControlSet\\Services\\Tcpip\\Parameters\\Interfaces\\{adapter}, for \
                          each adapter that is connected with an IPv4 address when applied, so TCP acknowledges \
                          every segment \
                          instead of delaying. Microsoft documents this value. Warden no longer sets TCPNoDelay, \
                          which Microsoft doesn't document at this location; Revert still restores it for anyone \
                          who applied this with an earlier Warden. Programs turn off Nagle's algorithm per \
                          connection with the TCP_NODELAY socket option, which this doesn't change.",
            impact: "TCP traffic only (most games use UDP)",
            category: Category::Network,
            needs_admin: true,
            needs_reboot: true,
            // 0.8 research: no game measured; Microsoft advises against
            // changing the default without careful study.
            class: TweakClass::Experimental,
            tier: Tier::Advanced,
            applies_to: "TCP-based games or apps that exchange small, frequent messages and don't turn off delayed \
                         acknowledgement themselves. Most competitive games send gameplay over UDP and aren't \
                         affected.",
            rationale: "Affects TCP on the adapters it was applied to, not individual games. Most competitive \
                        games send gameplay over UDP and see no difference. Games and apps that exchange small, \
                        frequent TCP messages can be held up by delayed acknowledgements. No game measurement was \
                        found, and Microsoft advises against changing the default without careful study.",
            advantages: "Removes acknowledgement delays for TCP programs that send small, frequent messages.",
            downsides: "More packets and acknowledgements on every TCP connection on those adapters, with a \
                        little more network and CPU overhead. On Wi-Fi the extra acknowledgements take airtime, so \
                        downloads can be slower. Microsoft recommends changing TcpAckFrequency only for specific \
                        needs. Adapters added later aren't covered.",
        },
        TweakInfo {
            id: "windowed_opt",
            name: "Optimizations for windowed games",
            description: "Turns on \"Optimizations for windowed games\" (Settings > System > Display > Graphics > \
                          Advanced graphics settings) by setting SwapEffectUpgradeEnable=1 inside \
                          DirectXUserGlobalSettings under HKCU\\Software\\Microsoft\\DirectX\\UserGpuPreferences. \
                          Other preferences stored in the same value are kept.",
            impact: "Windowed / borderless DirectX 10-11 games",
            category: Category::Performance,
            needs_admin: false,
            needs_reboot: false,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "Windows 11 22H2 and later. DirectX 10 and 11 games running windowed or borderless. It doesn't change \
                         exclusive fullscreen, DirectX 12 games (which always use the flip model), or DirectX 9, \
                         OpenGL and Vulkan games.",
            rationale: "Windows switches DirectX 10 and 11 games from blt presentation to the flip model, which \
                        Microsoft says lowers latency and lets variable refresh rate and Auto HDR work in windowed \
                        mode. Microsoft publishes no latency figures, and no independent frame-time test was found. \
                        Turning on Auto HDR also turns this on. When the setting isn't stored, Warden shows \
                        \"Windows default\".",
            advantages: "Can lower presentation latency, and lets VRR and Auto HDR work in windowed and borderless \
                         DirectX 10/11 games.",
            downsides: "A few games and overlays have shown glitches with it. On Windows 11 24H2 some players \
                        report short freezes when switching away from a borderless game. Windows can turn it off \
                        per game in Graphics settings. Restart the game for it to take effect.",
        },
        TweakInfo {
            id: "nic_rss_on",
            name: "Receive Side Scaling (turn back on)",
            description: "Sets the standard *RSS keyword to 1 on wired adapters where it was turned off. Adapters \
                          where it's already on, ones whose driver has it off by default, and Wi-Fi adapters \
                          aren't touched.",
            impact: "Spreads network receive work across CPU cores",
            category: Category::Network,
            needs_admin: true,
            needs_reboot: true,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "Wired adapters whose driver has RSS on by default but where it was turned off. Shown as \
                         not applicable when there is no such adapter in use.",
            rationale: "RSS is on by default and Microsoft recommends keeping it on. Without it, all received \
                        traffic is processed on one CPU core, which can add latency under load. This restores the \
                        Windows default.",
            advantages: "Receive processing is spread over several cores instead of one.",
            downsides: "None expected, since it's the Windows default. The adapter reads the setting after a \
                        restart or after being disabled and re-enabled (the connection drops for a few seconds).",
        },
        TweakInfo {
            id: "nic_eee_off",
            name: "Disable Energy-Efficient Ethernet",
            description: "Sets the standard *EEE keyword (IEEE 802.3az) to 0 on wired adapters that offer it. \
                          Vendor power features such as \"Green Ethernet\" or \"Advanced EEE\" are shown on \
                          Network > Adapter configuration but not changed.",
            impact: "Wired link wake-up latency",
            category: Category::Network,
            needs_admin: true,
            needs_reboot: true,
            class: TweakClass::Situational,
            tier: Tier::Advanced,
            applies_to: "Desktops with a wired Ethernet adapter that supports EEE. Not useful on laptops running \
                         on battery.",
            rationale: "EEE lets the link sleep between packets and wake on demand, which takes microseconds. Some \
                        adapter and switch combinations have had link drops or stalls with EEE on. Measured \
                        gaming latency gains are small and not established.",
            advantages: "No link sleep and wake transitions. Can fix intermittent link drops with some adapters \
                         and switches.",
            downsides: "Slightly higher power use (well under a watt per link). The adapter reads the setting \
                        after a restart or after being disabled and re-enabled (the connection drops briefly).",
        },
        TweakInfo {
            id: "nic_im_off",
            name: "Disable interrupt moderation",
            description: "Sets the standard *InterruptModeration keyword to 0, so the adapter raises an interrupt \
                          for each packet instead of batching them.",
            impact: "Per-packet latency vs. CPU load",
            category: Category::Network,
            needs_admin: true,
            needs_reboot: true,
            class: TweakClass::Experimental,
            tier: Tier::PerformanceExperimental,
            applies_to: "Adapters whose driver offers the standard *InterruptModeration keyword, on desktops with \
                         spare CPU headroom (more than 4 cores). Not laptops, or PCs that run heavy downloads \
                         while gaming.",
            rationale: "Manufacturer-documented for low latency: Microsoft's network adapter tuning guidance and \
                        Intel's Ethernet tuning guide both say to disable interrupt moderation where the lowest \
                        latency matters, at the cost of more CPU time. Batching delays each received packet \
                        slightly (tens to a few hundred microseconds, depending on the driver). No independent \
                        measurement of a benefit for game traffic, frame times or 1% lows was found, so the gain \
                        in games is theoretical.",
            advantages: "Can remove the adapter's batching delay on each received packet. Far too small to show \
                         in a game's ping display; any gain is in how soon the game sees each update.",
            downsides: "More interrupts and CPU time for network traffic, possibly higher DPC latency (which can \
                        itself cause stutter) and lower download speeds. The adapter reads the setting after a \
                        restart or after being disabled and re-enabled (the connection drops briefly). Revert \
                        restores the exact driver value you had.",
        },
        // ---- Corrections (v0.6): offered only while their finding's problem is present ----
        TweakInfo {
            id: crate::corrections::BOOST,
            name: "Restore processor boost",
            description: "Sets Processor performance boost mode in the active power plan back to Windows' default \
                          for that plan (plugged in), then re-applies the plan.",
            impact: "Processor back to its rated boost clocks",
            category: Category::Performance,
            needs_admin: false,
            needs_reboot: false,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "Desktops whose active power plan has boost disabled. Not offered on laptops, where it can \
                         be deliberate (heat, noise, battery).",
            rationale: "A correction, not an optimisation: with boost disabled the processor stays at its base \
                        clock, often far below the speed it's rated to reach. Windows' default plans have boost \
                        enabled.",
            advantages: "The processor reaches its normal boost clocks in games again.",
            downsides: "More heat and power use under load, as Windows intends by default. Revert puts the \
                        disabled value back.",
        },
        TweakInfo {
            id: crate::corrections::MAX_STATE,
            name: "Restore maximum processor state",
            description: "Sets Maximum processor state in the active power plan back to 100% (plugged in), then \
                          re-applies the plan.",
            impact: "Processor allowed to reach full speed",
            category: Category::Performance,
            needs_admin: false,
            needs_reboot: false,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "Desktops whose active power plan caps the processor below 100%. Not offered on laptops.",
            rationale: "A correction: on most processors, any value below 100% stops boost clocks, and lower values \
                        cap the speed further. Every Windows default plan uses 100% when plugged in.",
            advantages: "The processor can run at its rated speed again.",
            downsides: "More heat and power use under load. Some people set 99% on purpose to keep temperatures \
                        down; Revert puts the earlier value back.",
        },
        TweakInfo {
            id: crate::corrections::EPP,
            name: "Restore energy performance preference",
            description: "Sets Processor energy performance preference in the active power plan back to Windows' \
                          default for that plan (plugged in), then re-applies the plan.",
            impact: "Faster clock response under load",
            category: Category::Performance,
            needs_admin: false,
            needs_reboot: false,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "Desktops whose active plan asks the processor to favour efficiency (80 or more on the 0 to \
                         100 scale), when Windows' default for that plan is lower.",
            rationale: "A correction: the setting's documented meaning is how strongly the processor favours \
                        efficiency over performance. High values make it slower to raise its clocks.",
            advantages: "The processor responds to load the way Windows' default plan intends.",
            downsides: "Slightly higher power use at light load. Revert puts the earlier value back.",
        },
        TweakInfo {
            id: crate::corrections::TRIM,
            name: "Re-enable TRIM",
            description: "Sets DisableDeleteNotification back to 0 (Windows' default), so Windows sends TRIM to \
                          SSDs again. The same value as fsutil behavior set DisableDeleteNotify 0.",
            impact: "SSD write speed and wear",
            category: Category::Performance,
            needs_admin: true,
            needs_reboot: true,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "PCs where TRIM was turned off. It matters for SSDs; hard disks ignore it.",
            rationale: "A correction to Windows' default: TRIM tells the SSD which blocks are free, which keeps \
                        its write speed up and its wear down. Microsoft documents it as on by default.",
            advantages: "SSDs keep their write speed as they fill, and wear more evenly.",
            downsides: "None known for SSDs. Revert puts the earlier value back.",
        },
        TweakInfo {
            id: crate::corrections::PAGEFILE,
            name: "Restore an automatic page file",
            description: "Sets the page file back to Windows' default, \"Automatically manage paging file size for \
                          all drives\" (the PagingFiles value Windows' Virtual Memory dialog writes).",
            impact: "Out-of-memory errors and crash dumps",
            category: Category::Performance,
            needs_admin: true,
            needs_reboot: true,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "PCs with no page file, or a fixed-size one that memory use has come close to filling.",
            rationale: "A correction to Windows' default: programs reserve memory against the commit limit (RAM \
                        plus page file). Without enough page file, games can fail with out-of-memory errors even \
                        with RAM free, and Windows can't save a crash dump to explain a blue screen.",
            advantages: "Room for memory spikes, and crash dumps after a blue screen.",
            downsides: "Uses some space on the system drive, sized by Windows. Takes effect after a restart; \
                        Revert puts the earlier setting back.",
        },
        // ---- Network corrections (0.8, network research section 3.5 and 3.7) ----
        TweakInfo {
            id: crate::corrections::TCP_DEFAULTS,
            name: "Restore Windows' TCP settings",
            description: "Puts TCP receive window auto-tuning, ECN and the congestion control provider back to \
                          Windows' defaults (Normal, off and CUBIC) where they were changed, with netsh. Only the \
                          settings that differ are changed.",
            impact: "TCP downloads and connections. Not game traffic over UDP",
            category: Category::Network,
            needs_admin: true,
            needs_reboot: false,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "PCs where an optimiser or a guide restricted TCP auto-tuning, turned ECN on, or switched \
                         the congestion provider (for example to BBR2). Offered only when one of them differs from \
                         Windows' default.",
            rationale: "A correction to Windows' defaults. Restricting auto-tuning only lowers TCP download speed. \
                        These settings affect TCP only, and most games send gameplay over UDP, so they don't \
                        change ping in games. BBR2 is optional since Windows 11 22H2, and since 24H2 users have \
                        reported slow or stuck connections between programs on the same PC (loopback) with it.",
            advantages: "Full TCP download speed again, and no BBR2 loopback problems.",
            downsides: "None expected, since these are Windows' defaults. Connections that are already open keep \
                        their old settings until they reconnect. Revert puts back the values you had.",
        },
        TweakInfo {
            id: crate::corrections::WIFI_POWER,
            name: "Wi-Fi at full performance when plugged in",
            description: "Sets Wireless Adapter Settings > Power Saving Mode in the active power plan to Maximum \
                          Performance for plugged-in (AC) use, then re-applies the plan. The battery setting isn't \
                          changed.",
            impact: "Wi-Fi delay spikes from power saving",
            category: Category::Network,
            needs_admin: false,
            needs_reboot: false,
            class: TweakClass::Situational,
            tier: Tier::Advanced,
            applies_to: "PCs with a Wi-Fi adapter in use (one that has a network address) whose power plan uses a \
                         Wi-Fi power saving level when plugged in, most often laptops. It only helps while the PC \
                         is actually connected over Wi-Fi. Desktops usually already use Maximum Performance.",
            rationale: "Intel documents Maximum Performance as favouring performance over power saving. Older \
                        Wi-Fi power saving could hold replies until the access point's next beacon (about 100 ms). \
                        Current drivers save power more dynamically, so the effect today is smaller and hasn't \
                        been measured. Wired connections aren't affected.",
            advantages: "Can remove delay spikes caused by Wi-Fi power saving while plugged in.",
            downsides: "Slightly higher power use while plugged in. Some drivers may ignore the setting. Revert \
                        writes back the level you had.",
        },
        TweakInfo {
            id: crate::corrections::PRIORITY_DEFAULT,
            name: "Restore Windows' processor scheduling",
            description: "Sets Win32PrioritySeparation under \
                          HKLM\\SYSTEM\\CurrentControlSet\\Control\\PriorityControl back to 2, Windows' default: \
                          short, variable time slices with the foreground program boosted. Offered only when the \
                          value selects long time slices.",
            impact: "How Windows shares processor time between programs",
            category: Category::Performance,
            needs_admin: true,
            needs_reboot: false,
            class: TweakClass::Situational,
            tier: Tier::Advanced,
            applies_to: "PCs where another tool (or the \"Background services\" choice in Performance Options) set \
                         long processor time slices.",
            rationale: "A correction to Windows' default. Long slices are meant for servers: each program runs \
                        longer before Windows switches, and with some values the program you're using isn't favoured. \
                        Optimizer tools often set them for games, but no test has shown that helping, and results \
                        differ by PC.",
            advantages: "The program in front, such as your game, gets the processor share Windows intends for it.",
            downsides: "If you chose \"Background services\" on purpose (for example a PC that mostly runs a \
                        server), keep it. Revert puts your earlier value back.",
        },
        TweakInfo {
            id: crate::corrections::DATAGRAM_DEFAULT,
            name: "Restore Windows' datagram send threshold",
            description: "Sets FastSendDatagramThreshold under \
                          HKLM\\SYSTEM\\CurrentControlSet\\Services\\AFD\\Parameters to 1024, Windows' default \
                          (the same as the value not being set). Offered only when another value is set.",
            impact: "How Windows sends UDP packets larger than the threshold. Not ping.",
            category: Category::Network,
            needs_admin: true,
            needs_reboot: true,
            class: TweakClass::Situational,
            tier: Tier::Advanced,
            applies_to: "PCs where another tool changed FastSendDatagramThreshold, often to 64000 for \"hit \
                         registration\".",
            rationale: "A correction to Windows' default. Microsoft says the default was found by testing to be \
                        the best overall value and that changing it is not generally recommended. Game packets \
                        are usually well under 1024 bytes, so they already take the fast path; no measurement \
                        shows a higher value helping games.",
            advantages: "Puts back the value Microsoft tested as best overall.",
            downsides: "VMware advises 1500 for large UDP transfers in Windows virtual machines; if you set it \
                        for that, keep it. Needs a restart. Revert puts your earlier value back.",
        },
        // ---- Network corrections (0.9.0) ----
        TweakInfo {
            id: crate::corrections::OFFLOADS,
            name: "Restore network offload defaults",
            description: "Sets the checksum and large-send offloads that were turned off on your internet adapter \
                          back to the value its driver uses by default, then restarts the adapter. Only those set \
                          to off where the driver has them on are changed. The connection drops for a few \
                          seconds, so close any game first.",
            impact: "CPU work per packet. Not ping",
            category: Category::Network,
            needs_admin: true,
            needs_reboot: false,
            class: TweakClass::Situational,
            tier: Tier::Recommended,
            applies_to: "Wired adapters carrying the internet connection where a tweak pack or guide turned \
                         checksum or large-send offloads off. Offered only when one of them is off and the \
                         driver's own default has it on.",
            rationale: "A correction to the driver's defaults. Microsoft's low-latency network guidance says to \
                        keep these static offloads on: the adapter does routine checksum and segmentation work \
                        instead of the processor. Turning them off adds CPU work per packet and doesn't lower \
                        ping.",
            advantages: "Less processor work for network traffic, as the driver intends.",
            downsides: "The adapter restarts, so the connection drops for a few seconds. Warden can only notice an \
                        exclusive full-screen game in front, so close games first. If a VPN or other software needed them off, or \
                        uploads were slow with them on, keep them off. \
                        Revert puts back exactly the values you had.",
        },
    ]
}

/// A catalogue tweak, or a debloat service or policy item (same engine; never
/// listed with the tweaks).
fn info(id: &str) -> Option<TweakInfo> {
    all().into_iter().find(|t| t.id == id).or_else(|| crate::debloat::tweak_info(id))
}

/// Can the engine apply or revert `id`? (The helper's allow-list.)
pub fn is_known(id: &str) -> bool {
    info(id).is_some()
}

/// Does a change to `id` (active, debloat or retired) need a restart?
pub fn needs_reboot(id: &str) -> bool {
    info(id).map(|t| t.needs_reboot).or_else(|| retired_info(id).map(|t| t.needs_reboot)).unwrap_or(false)
}

/// Why `id` can't be used on this PC, for the cases without their own reason.
pub fn unsupported_reason(id: &str) -> &'static str {
    match id {
        "nic_rss_on" => {
            "No wired adapter in use here has this on by default. Warden leaves it alone on Wi-Fi, where no benefit \
             is documented."
        }
        "power_plan" => power_plan_refusal(modern_standby(), crate::hw::cache_on_one_of_two_ccds())
            .unwrap_or("This PC can't use a high-performance power plan."),
        "windowed_opt" => "This setting needs Windows 11 22H2 or later.",
        _ => "No hardware in this PC offers this setting.",
    }
}

/// Is `id` a setting the network adapter's driver reads (after a restart or
/// when the adapter is turned off and on)?
pub fn is_driver_keyword(id: &str) -> bool {
    nic_keyword(id).is_some()
}

/// One registry value a tweak sets.
struct RegTarget {
    root: &'static str,
    path: String,
    name: &'static str,
    value: RegValue,
}

fn t(root: &'static str, path: &str, name: &'static str, value: RegValue) -> RegTarget {
    RegTarget { root, path: path.to_string(), name, value }
}

/// Registry targets of an ACTIVE registry tweak. `None` for non-registry,
/// retired or unknown tweaks: this is the only list `apply` ever writes.
fn reg_targets(id: &str) -> Option<Result<Vec<RegTarget>, String>> {
    use RegValue::Dword;
    if let Some(r) = crate::debloat::reg_values(id) {
        return Some(
            r.map(|v| v.into_iter().map(|(path, name, value)| t("HKLM", &path, name, Dword(value))).collect()),
        );
    }
    let v = match id {
        "game_mode" => vec![
            t("HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled", Dword(1)),
            t("HKCU", r"Software\Microsoft\GameBar", "AllowAutoGameMode", Dword(1)),
        ],
        // 0.8: background recording only. Warden 0.7 wrote the values in
        // `earlier_writes`, which stay restorable.
        "game_dvr_off" => vec![t("HKCU", GAMEDVR_KEY, HISTORICAL_CAPTURE, Dword(0))],
        "hags" => vec![t("HKLM", HAGS_KEY, "HwSchMode", Dword(2))],
        "network_throttling" => {
            vec![t("HKLM", SYSTEM_PROFILE, "NetworkThrottlingIndex", Dword(0xFFFF_FFFF))]
        }
        "nagle_off" => {
            return Some(active_interfaces().map(|ifaces| {
                ifaces
                    .iter()
                    // 0.8: TCPNoDelay is no longer written (undocumented at
                    // this location); a 0.7 backup of it is still restored.
                    .map(|guid| t("HKLM", &format!(r"{TCPIP_INTERFACES}\{guid}"), "TcpAckFrequency", Dword(1)))
                    .collect()
            }));
        }
        crate::corrections::TRIM => {
            vec![t("HKLM", r"SYSTEM\CurrentControlSet\Control\FileSystem", "DisableDeleteNotification", Dword(0))]
        }
        crate::corrections::PRIORITY_DEFAULT => vec![t("HKLM", PRIORITY_CONTROL, "Win32PrioritySeparation", Dword(2))],
        crate::corrections::DATAGRAM_DEFAULT => {
            vec![t("HKLM", AFD_PARAMETERS, "FastSendDatagramThreshold", Dword(DATAGRAM_DEFAULT_BYTES))]
        }
        "windowed_opt" => return Some(windowed_target()),
        id if nic_keyword(id).is_some() => {
            let (kw, target) = nic_keyword(id).unwrap_or(("", ""));
            return Some(nic_plan(kw, target).map(|(w, _)| w));
        }
        _ => return None,
    };
    Some(Ok(v))
}

/// Pure: may a backup entry of `id` be restored to this registry value? Only
/// values that tweak can ever write qualify, so an edited backup.json can't
/// make Revert (which may run elevated, e.g. from the uninstaller) write
/// anywhere else (security audit S1). Unknown ids allow nothing.
pub(crate) fn restore_target_allowed(id: &str, root: &str, path: &str, name: &str) -> bool {
    let eq = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    if let Some(exe) = crate::gpu_pref::path_of(id) {
        return !exe.is_empty() && eq(root, "HKCU") && eq(path, crate::gpu_pref::KEY) && eq(name, exe);
    }
    if id == "windowed_opt" {
        return eq(root, "HKCU") && eq(path, DX_PREFS) && eq(name, DX_GLOBAL);
    }
    if id == "nagle_off" {
        return eq(root, "HKLM")
            && (eq(name, "TcpAckFrequency") || eq(name, "TCPNoDelay"))
            && child_of(path, TCPIP_INTERFACES).is_some_and(is_braced_guid);
    }
    if let Some((kw, _)) = nic_keyword(id) {
        return eq(root, "HKLM")
            && eq(name, kw)
            && child_of(path, crate::hw::NET_CLASS)
                .is_some_and(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()));
    }
    if crate::debloat::is_service_value(id, path, name) {
        return eq(root, "HKLM");
    }
    // Every other registry tweak has a fixed list (reg_targets reads nothing
    // for these); retired tweaks keep theirs in legacy_targets, and active
    // tweaks that an earlier Warden wrote differently keep the old values in
    // earlier_writes.
    let fixed = match reg_targets(id) {
        Some(Ok(v)) => v,
        _ => legacy_targets(id).unwrap_or_default(),
    };
    fixed.iter().chain(earlier_writes(id).iter()).any(|t| eq(t.root, root) && eq(&t.path, path) && eq(t.name, name))
}

/// Values an ACTIVE tweak wrote in an earlier Warden but no longer writes.
/// Never written by `apply`; only restorable from a backup (and read for the
/// status of such a backup).
fn earlier_writes(id: &str) -> Vec<RegTarget> {
    use RegValue::Dword;
    match id {
        // Warden 0.7 and earlier turned off Game Bar capture entirely.
        "game_dvr_off" => vec![
            t("HKCU", r"System\GameConfigStore", "GameDVR_Enabled", Dword(0)),
            t("HKCU", GAMEDVR_KEY, "AppCaptureEnabled", Dword(0)),
        ],
        // nagle_off's TCPNoDelay is per adapter: restore_target_allowed checks its shape.
        _ => Vec::new(),
    }
}

/// Pure: what the catalogue knows about one registry value of `id`, for the
/// clean migration from Warden versions before 0.7.0 (`crate::legacy`).
/// Their records are user-writable, so they are never trusted for values:
/// Warden acts only while the value is still one Warden writes, and puts back
/// only an original in the allowed set listed here (or the Windows default).
/// The allowed sets never hold a value that slows the PC down or weakens its
/// security (review M1): TRIM off, RSS off and HAGS forced off are never put
/// back from an older record; where Windows' default is the right answer,
/// that default (or deleting the value) is what Warden writes. `None`: the
/// target isn't one this tweak can write, or the catalogue has no such list
/// for it.
pub(crate) fn legacy_value_rule(id: &str, root: &str, path: &str, name: &str) -> Option<crate::legacy::ValueRule> {
    use crate::legacy::ValueRule;
    use RegValue::{Dword, Sz};
    if !restore_target_allowed(id, root, path, name) {
        return None;
    }
    let whole = |warden: Vec<RegValue>, known: Vec<Option<RegValue>>, default: Option<Option<RegValue>>| {
        Some(ValueRule::Whole { warden, known, default, per_device: false })
    };
    let eq = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    if crate::gpu_pref::is_id(id) {
        return Some(ValueRule::Entry { key: "GpuPreference", warden: "2", known: &["0", "1", "2"] });
    }
    if id == "windowed_opt" {
        return Some(ValueRule::Entry { key: SWAP_KEY, warden: "1", known: &["0", "1"] });
    }
    if let Some((_, target)) = nic_keyword(id) {
        let n: u32 = target.parse().unwrap_or(0);
        let known = if id == "nic_rss_on" {
            // RSS off is never put back: only removing Warden's value.
            vec![None]
        } else {
            // Energy-Efficient Ethernet and interrupt moderation back on
            // (the usual driver defaults), or Warden's value removed.
            vec![None, Some(Sz("1".into())), Some(Dword(1))]
        };
        return Some(ValueRule::Whole {
            warden: vec![Sz(target.into()), Dword(n)],
            known,
            // A driver's own default isn't known to the catalogue.
            default: None,
            per_device: true,
        });
    }
    if id == "nagle_off" {
        // Removed (Windows' behaviour) or Windows' documented default.
        let known = if eq(name, "TcpAckFrequency") { vec![None, Some(Dword(2))] } else { vec![None, Some(Dword(0))] };
        return Some(ValueRule::Whole { warden: vec![Dword(1)], known, default: Some(None), per_device: true });
    }
    let n = name.to_ascii_lowercase();
    match (id, n.as_str()) {
        ("game_mode", "autogamemodeenabled" | "allowautogamemode") => {
            whole(vec![Dword(1)], vec![None, Some(Dword(0)), Some(Dword(1))], Some(None))
        }
        ("game_dvr_off", "gamedvr_enabled") => {
            whole(vec![Dword(0)], vec![None, Some(Dword(0)), Some(Dword(1))], Some(Some(Dword(1))))
        }
        ("game_dvr_off", "appcaptureenabled") => {
            whole(vec![Dword(0)], vec![None, Some(Dword(0)), Some(Dword(1))], Some(None))
        }
        // Absent: Windows and the driver decide (maintainer decision 2026-12-12).
        // HAGS forced off (1) is never put back from an older record.
        ("hags", "hwschmode") => whole(vec![Dword(2)], vec![None], Some(None)),
        ("network_throttling", "networkthrottlingindex") => {
            whole(vec![Dword(0xFFFF_FFFF)], vec![None, Some(Dword(10))], Some(Some(Dword(10))))
        }
        // Warden's value is Windows' default (TRIM on). TRIM off (1) is never
        // put back from an older record.
        (crate::corrections::TRIM, "disabledeletenotification") => {
            whole(vec![Dword(0)], vec![Some(Dword(0))], Some(Some(Dword(0))))
        }
        // Retired MMCSS tweak: what Warden 0.3 wrote, and Windows' defaults.
        ("mmcss_games", "systemresponsiveness") => {
            whole(vec![Dword(10)], vec![None, Some(Dword(20))], Some(Some(Dword(20))))
        }
        ("mmcss_games", "gpu priority") => whole(vec![Dword(8)], vec![Some(Dword(8))], Some(Some(Dword(8)))),
        ("mmcss_games", "priority") => whole(vec![Dword(6)], vec![Some(Dword(2))], Some(Some(Dword(2)))),
        ("mmcss_games", "scheduling category") => {
            whole(vec![Sz("High".into())], vec![Some(Sz("Medium".into()))], Some(Some(Sz("Medium".into()))))
        }
        ("mmcss_games", "sfio priority") => {
            whole(vec![Sz("High".into())], vec![None, Some(Sz("Normal".into()))], Some(Some(Sz("Normal".into()))))
        }
        _ => None,
    }
}

/// Pure: the last part of `path` when it is a direct subkey of `parent`.
pub(crate) fn child_of<'a>(path: &'a str, parent: &str) -> Option<&'a str> {
    let head = path.get(..parent.len())?;
    let rest = path.get(parent.len()..)?.strip_prefix('\\')?;
    (head.eq_ignore_ascii_case(parent) && !rest.is_empty() && !rest.contains('\\')).then_some(rest)
}

/// Pure: `{8-4-4-4-12}` hex, as Windows names network interface keys.
pub(crate) fn is_braced_guid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 38
        && b[0] == b'{'
        && b[37] == b'}'
        && b[1..37].iter().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                *c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// The values a RETIRED tweak used to set. Read-only: used to report its
/// current state, never to write. Restoring always uses the original values
/// in backup.json, not these.
fn legacy_targets(id: &str) -> Option<Vec<RegTarget>> {
    use RegValue::{Dword, Sz};
    match id {
        // Exactly what Warden 0.3 wrote (kept for status only).
        "mmcss_games" => Some(vec![
            t("HKLM", SYSTEM_PROFILE, "SystemResponsiveness", Dword(10)),
            t("HKLM", GAMES_TASK, "GPU Priority", Dword(8)),
            t("HKLM", GAMES_TASK, "Priority", Dword(6)),
            t("HKLM", GAMES_TASK, "Scheduling Category", Sz("High".into())),
            t("HKLM", GAMES_TASK, "SFIO Priority", Sz("High".into())),
        ]),
        _ => None,
    }
}

/// The Tcpip interfaces in use: configured with an IPv4 address and connected
/// now. This one rule picks the adapters for nagle_off and the adapter driver
/// tweaks (RSS, EEE, interrupt moderation, through `hw::read_nics`), for
/// Apply and Status alike; Revert never uses it (it restores every adapter
/// Warden changed, from the backup).
fn active_interfaces() -> Result<Vec<String>, String> {
    Ok(in_use(configured_interfaces()?, &crate::probe::net::connected_interface_guids()?))
}

/// Pure: the `configured` interfaces that are also `connected` (GUIDs, any
/// case). A DHCP lease outlives the connection (an old phone hotspot still
/// "has" 172.20.10.5), so an address alone doesn't make an adapter in use.
fn in_use(configured: Vec<String>, connected: &[String]) -> Vec<String> {
    configured.into_iter().filter(|g| connected.iter().any(|c| c.eq_ignore_ascii_case(g))).collect()
}

/// Pure: status of a per-adapter tweak. `in_use`: whether each adapter in use
/// that the tweak can change has Warden's value; `changed`: the same for each
/// adapter Warden changed (from the backup), connected or not. Judged over the
/// adapters in use, so a disconnected adapter never makes it Partial and a
/// reconnecting one Warden changed still has its value. With none in use,
/// judged over the adapters Warden changed, so an offline PC still shows the
/// change (and its switch can still undo it). `none`: nothing to judge.
fn adapter_status(in_use: &[bool], changed: &[bool], none: Status) -> Status {
    let v = if in_use.is_empty() { changed } else { in_use };
    let on = v.iter().filter(|b| **b).count();
    if v.is_empty() {
        none
    } else if on == v.len() {
        Status::Applied
    } else if on == 0 {
        Status::NotApplied
    } else {
        Status::Partial
    }
}

/// Backup entries of `id` named `name`: the registry keys Warden changed.
fn changed_paths(id: &str, name: &str) -> Vec<String> {
    let b = Backup::load();
    b.tweaks
        .get(id)
        .map(|v| v.iter().filter(|e| e.name.eq_ignore_ascii_case(name)).map(|e| e.path.clone()).collect())
        .unwrap_or_default()
}

/// How a change Warden holds a backup for stands where it was made: the
/// adapters or the power plan in the backup, not the ones in use now. `now` is
/// its [`status`]; the change is only looked for elsewhere when that isn't
/// in place. Read-only.
pub(crate) fn recorded_status(id: &str, now: Status) -> (Status, Option<Elsewhere>) {
    if !matches!(now, Status::NotApplied | Status::Partial) {
        return (now, None);
    }
    let b = Backup::load();
    if crate::corrections::is_power_value(id) {
        return crate::corrections::recorded_status(&mut crate::corrections::WinPower, &b, id).unwrap_or((now, None));
    }
    recorded_adapters(&b, &mut WinReg, id, now)
}

/// [`recorded_status`] for the per-adapter settings.
fn recorded_adapters(b: &Backup, reg: &mut impl RegIo, id: &str, now: Status) -> (Status, Option<Elsewhere>) {
    let (name, target) = match nic_keyword(id) {
        Some(k) => k,
        None if id == "nagle_off" => ("TcpAckFrequency", "1"),
        None => return (now, None),
    };
    let entries: Vec<_> =
        b.tweaks.get(id).into_iter().flatten().filter(|e| e.name.eq_ignore_ascii_case(name)).collect();
    if entries.is_empty() {
        return (now, None);
    }
    let mut held = Vec::new();
    for e in entries {
        match recorded_value(reg, e) {
            Ok(Some(v)) => held.push(v.is_some_and(|v| is_text(&v, target))),
            Ok(None) => {} // that adapter is gone
            Err(_) => return (Status::Unknown, None),
        }
    }
    match held.iter().filter(|h| **h).count() {
        _ if held.is_empty() => (Status::Unsupported, Some(Elsewhere::AdapterGone)),
        0 => (Status::NotApplied, None),
        n if n < held.len() => (Status::Partial, None),
        _ if now == Status::Partial => (Status::Applied, Some(Elsewhere::NotEveryAdapter)),
        _ => (Status::Applied, Some(Elsewhere::OtherAdapter)),
    }
}

/// The value now on the adapter `e` was recorded for, followed to its driver
/// key's new number. Outer None: that adapter is gone.
fn recorded_value(reg: &mut impl RegIo, e: &backup::RegEntry) -> Result<Option<Option<RegValue>>, String> {
    // Windows keeps the TCP/IP key of an adapter that was removed or
    // reinstalled, with Warden's value still in it.
    if let Some(guid) = child_of(&e.path, TCPIP_INTERFACES).map(str::to_string) {
        if reg.adapter_key(&guid)?.is_none() {
            return Ok(None);
        }
    }
    let path = match e.device.as_deref() {
        Some(own) if !adapter_in_key(reg, &e.root, &e.path)?.is_some_and(|n| n.eq_ignore_ascii_case(own)) => {
            match reg.adapter_key(own)? {
                Some(p) => p,
                None => return Ok(None),
            }
        }
        _ => e.path.clone(),
    };
    if !reg.key_exists(&e.root, &path)? {
        return Ok(None);
    }
    reg.read(&e.root, &path, &e.name).map(Some)
}

/// Is `v` this number, as text or as a DWORD (drivers use either)?
fn is_text(v: &RegValue, target: &str) -> bool {
    match v {
        RegValue::Sz(s) => s.trim() == target,
        RegValue::Dword(d) => d.to_string() == target,
    }
}

/// nagle_off: TcpAckFrequency = 1 on the interfaces in use (see `adapter_status`).
fn nagle_status() -> Status {
    let Ok(guids) = active_interfaces() else { return Status::Unknown };
    let in_use: Vec<String> = guids.iter().map(|g| format!(r"{TCPIP_INTERFACES}\{g}")).collect();
    nagle_status_from(&in_use, &changed_paths("nagle_off", "TcpAckFrequency"), |p| {
        backup::read_value("HKLM", p, "TcpAckFrequency")
    })
}

/// Pure part of [`nagle_status`]: interface key paths in use and changed by
/// Warden, and a reader of TcpAckFrequency. No interface at all: Unknown, as
/// before.
fn nagle_status_from(
    in_use: &[String],
    changed: &[String],
    mut read: impl FnMut(&str) -> Result<Option<RegValue>, String>,
) -> Status {
    let mut judge = |paths: &[String]| -> Result<Vec<bool>, String> {
        paths.iter().map(|p| read(p).map(|v| v == Some(RegValue::Dword(1)))).collect()
    };
    let in_use = match judge(in_use) {
        Ok(v) => v,
        Err(_) => return Status::Unknown,
    };
    let changed = if in_use.is_empty() {
        match judge(changed) {
            Ok(v) => v,
            Err(_) => return Status::Unknown,
        }
    } else {
        Vec::new()
    };
    adapter_status(&in_use, &changed, Status::Unknown)
}

/// Tcpip interface subkeys that have a real IPv4 address (DHCP or static).
fn configured_interfaces() -> Result<Vec<String>, String> {
    let Some(root) = backup::open_read("HKLM", TCPIP_INTERFACES)? else {
        return Ok(Vec::new());
    };
    let usable = |s: &str| {
        let s = s.trim();
        !s.is_empty() && s != "0.0.0.0"
    };
    let mut out = Vec::new();
    for name in root.enum_keys().flatten() {
        let Ok(k) = root.open_subkey_with_flags(&name, winreg::enums::KEY_READ) else {
            continue;
        };
        let dhcp = k.get_value::<String, _>("DhcpIPAddress").map(|s| usable(&s)).unwrap_or(false);
        // IPAddress is normally REG_MULTI_SZ; accept REG_SZ too.
        let stat = k
            .get_value::<Vec<String>, _>("IPAddress")
            .map(|v| v.iter().any(|s| usable(s)))
            .or_else(|_| k.get_value::<String, _>("IPAddress").map(|s| usable(&s)))
            .unwrap_or(false);
        if dhcp || stat {
            out.push(name);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// v0.5: network adapter driver keywords and windowed-game optimizations
// ---------------------------------------------------------------------------

/// (standardized keyword, value Warden sets) for the adapter tweaks.
fn nic_keyword(id: &str) -> Option<(&'static str, &'static str)> {
    match id {
        "nic_rss_on" => Some(("*RSS", "1")),
        "nic_eee_off" => Some(("*EEE", "0")),
        "nic_im_off" => Some(("*InterruptModeration", "0")),
        _ => None,
    }
}

/// Pure: may the adapter tweak for `keyword` touch this adapter? RSS is left
/// alone on Wi-Fi: a Wi-Fi driver that ships with it off may do so for a
/// reason, and no benefit is documented there. One Warden already turned on
/// (0.9.0 and earlier) stays in scope while its value is in place, so it is
/// still shown and undone; it is never turned on again.
/// The same for a wired adapter whose driver has it off by default.
fn nic_in_scope(keyword: &str, wireless: bool, off_by_default: bool, changed_by_warden: bool) -> bool {
    keyword != "*RSS" || !(wireless || off_by_default) || changed_by_warden
}

/// Adapters in use (`active_interfaces`) whose driver declares `keyword` and offers
/// `target` as a choice: only those are capable. Returns (writes needed, the
/// value in effect on each capable adapter).
fn nic_plan(keyword: &str, target: &str) -> Result<(Vec<RegTarget>, Vec<Option<String>>), String> {
    let nics = crate::hw::read_nics()?;
    let mut writes = Vec::new();
    let mut effective = Vec::new();
    for n in &nics {
        let Some(p) = n.prop(keyword) else { continue };
        if !p.offers(target) {
            continue;
        }
        let ours = || {
            p.effective() == Some(target)
                && changed_paths("nic_rss_on", keyword).iter().any(|c| c.eq_ignore_ascii_case(&n.class_path))
        };
        let off_by_default = p.default.as_deref().is_some_and(|d| d.trim() == "0") && p.effective() != Some(target);
        if !nic_in_scope(keyword, n.wireless, off_by_default, n.wireless && ours()) {
            continue;
        }
        effective.push(p.effective().map(str::to_string));
        if p.effective() == Some(target) {
            continue;
        }
        // Keep the type the driver key already uses (normally REG_SZ).
        let value = match backup::read_value_exact("HKLM", &n.class_path, keyword)? {
            Some(RegValue::Dword(_)) => RegValue::Dword(target.parse().map_err(|_| "non-numeric value".to_string())?),
            _ => RegValue::Sz(target.to_string()),
        };
        writes.push(RegTarget { root: "HKLM", path: n.class_path.clone(), name: nic_static_name(keyword), value });
    }
    Ok((writes, effective))
}

/// `RegTarget::name` is `&'static str`; the keywords are constants.
fn nic_static_name(keyword: &str) -> &'static str {
    ["*RSS", "*EEE", "*InterruptModeration"].into_iter().find(|k| *k == keyword).unwrap_or("*Unknown")
}

/// Pure: status from the value in effect on each capable adapter in use and,
/// when none is in use, the value now on each driver key Warden changed (see
/// `adapter_status`). Nothing to judge: Unsupported.
fn nic_status_from(effective: &[Option<String>], changed: &[Option<RegValue>], target: &str) -> Status {
    let in_use: Vec<bool> = effective.iter().map(|v| v.as_deref() == Some(target)).collect();
    let changed: Vec<bool> = changed.iter().map(|v| v.as_ref().is_some_and(|v| is_text(v, target))).collect();
    adapter_status(&in_use, &changed, Status::Unsupported)
}

/// Status of an adapter driver tweak (RSS, EEE, interrupt moderation).
fn nic_status(id: &str, keyword: &str, target: &str) -> Status {
    let Ok((_, effective)) = nic_plan(keyword, target) else { return Status::Unknown };
    let mut changed = Vec::new();
    if effective.is_empty() {
        for p in changed_paths(id, keyword) {
            match backup::read_value("HKLM", &p, keyword) {
                Ok(v) => changed.push(v),
                Err(_) => return Status::Unknown,
            }
        }
    }
    nic_status_from(&effective, &changed, target)
}

const DX_PREFS: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
const DX_GLOBAL: &str = "DirectXUserGlobalSettings";
const SWAP_KEY: &str = "SwapEffectUpgradeEnable";

/// Pure: the value of `key` in a "A=1;B=0;" settings string.
pub(crate) fn kv_get<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    s.split(';')
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(key))
        .map(|(_, v)| v.trim())
}

/// Pure: set (Some) or remove (None) `key` in a "A=1;B=0;" settings string,
/// leaving every other entry and the separators as they were.
pub(crate) fn kv_set(s: &str, key: &str, value: Option<&str>) -> String {
    let mut pieces: Vec<String> = s.split(';').map(str::to_string).collect();
    let idx = pieces.iter().position(|p| p.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key)));
    match (idx, value) {
        (Some(i), Some(v)) => pieces[i] = format!("{key}={v}"),
        (Some(i), None) => {
            pieces.remove(i);
        }
        (None, Some(v)) => {
            // Append "key=v;" after the existing text.
            let mut out = s.to_string();
            if !out.is_empty() && !out.ends_with(';') {
                out.push(';');
            }
            out.push_str(&format!("{key}={v};"));
            return out;
        }
        (None, None) => return s.to_string(),
    }
    pieces.join(";")
}

fn windowed_current() -> Result<Option<String>, String> {
    match backup::read_value_exact("HKCU", DX_PREFS, DX_GLOBAL)? {
        None => Ok(None),
        Some(RegValue::Sz(s)) => Ok(Some(s)),
        Some(_) => Err("DirectXUserGlobalSettings has an unexpected type, so Warden won't change it".into()),
    }
}

fn windowed_target() -> Result<Vec<RegTarget>, String> {
    let cur = windowed_current()?.unwrap_or_default();
    Ok(vec![t("HKCU", DX_PREFS, DX_GLOBAL, RegValue::Sz(kv_set(&cur, SWAP_KEY, Some("1"))))])
}

/// Pure: absent key = Windows decides (newer builds turn it on by default).
fn windowed_status_from(current: Option<&str>) -> Status {
    match current.and_then(|s| kv_get(s, SWAP_KEY)) {
        Some("1") => Status::Applied,
        Some(_) => Status::NotApplied,
        None => Status::WindowsDefault,
    }
}

/// Pure: before Windows 11 22H2 nothing reads the value. One that is set stays
/// Applied, so Warden's own can still be undone.
fn windowed_on_build(s: Status, build: Option<u32>) -> Status {
    let old = build.is_some_and(|b| b < crate::audit::WIN11_22H2_BUILD);
    if old && s != Status::Applied {
        Status::Unsupported
    } else {
        s
    }
}

/// What revert should do with a text value that holds several settings
/// (DirectXUserGlobalSettings, a program's graphics preference).
#[derive(Debug, PartialEq)]
pub(crate) enum WindowedRevert {
    /// Nothing else changed since Warden's write: put the original back exactly.
    Exact,
    /// Other entries changed since: put back only Warden's entry, as the
    /// original had it (absent = removed). Some(None) = delete the value.
    Merge(Option<String>),
    /// Warden's entry itself was changed outside Warden: leave it alone.
    ChangedOutside,
}

fn windowed_revert_plan(original: Option<&str>, current: Option<&str>) -> WindowedRevert {
    entry_revert_plan(SWAP_KEY, "1", original, current)
}

/// Pure: undo `key=ours` in a text value that holds other settings too.
pub(crate) fn entry_revert_plan(
    key: &str,
    ours: &str,
    original: Option<&str>,
    current: Option<&str>,
) -> WindowedRevert {
    let applied = kv_set(original.unwrap_or(""), key, Some(ours));
    let cur = current.unwrap_or("");
    if current.is_some() && cur == applied {
        return WindowedRevert::Exact;
    }
    if kv_get(cur, key) != Some(ours) {
        return WindowedRevert::ChangedOutside;
    }
    let restored = kv_set(cur, key, original.and_then(|o| kv_get(o, key)));
    if original.is_none() && restored.trim_matches(';').trim().is_empty() {
        WindowedRevert::Merge(None)
    } else {
        WindowedRevert::Merge(Some(restored))
    }
}

fn windowed_revert() -> Result<(), String> {
    let mut b = Backup::load();
    let Some(entry) = b.tweaks.get("windowed_opt").and_then(|v| v.iter().find(|e| e.name == DX_GLOBAL)).cloned() else {
        return Err("No Warden backup for this tweak (it wasn't changed by Warden)".into());
    };
    let original = match &entry.original {
        None => None,
        Some(RegValue::Sz(s)) => Some(s.clone()),
        Some(_) => return Err("The recorded original has an unexpected type. Nothing was changed.".into()),
    };
    let current = windowed_current()?;
    match windowed_revert_plan(original.as_deref(), current.as_deref()) {
        WindowedRevert::Exact => {
            let r = b.restore("windowed_opt");
            b.save()?;
            r
        }
        WindowedRevert::Merge(v) => {
            match v {
                Some(s) => backup::write_value("HKCU", DX_PREFS, DX_GLOBAL, &RegValue::Sz(s))?,
                None => backup::delete_value("HKCU", DX_PREFS, DX_GLOBAL)?,
            }
            b.tweaks.remove("windowed_opt");
            b.save()
        }
        WindowedRevert::ChangedOutside => {
            b.tweaks.remove("windowed_opt");
            b.save()?;
            Err(CHANGED_OUTSIDE.into())
        }
    }
}

pub(crate) const CHANGED_OUTSIDE: &str = "The setting was changed outside Warden after it was applied, so Warden left \
                                          it as it is and removed its backup.";

/// Read-only pre-check (v0.5): can every value this tweak would change be read
/// exactly as it is now (so it can be backed up and restored with its type)?
pub fn originals_readable(id: &str) -> Result<(), String> {
    if id == "power_plan" {
        return active_scheme().map(|_| ());
    }
    // Corrections keep their originals through their own readers (power API,
    // page file setting); before, these fell through to "Unknown tweak" and
    // preflight blocked them in every profile (audit C10).
    if crate::corrections::is_power_value(id) {
        return match crate::corrections::status(&mut crate::corrections::WinPower, id) {
            Status::Unknown => Err("the active power plan's setting can't be read".into()),
            _ => Ok(()),
        };
    }
    if id == crate::corrections::PAGEFILE {
        return crate::probe::pagefile::read().map(|_| ());
    }
    if id == crate::corrections::TCP_DEFAULTS {
        use crate::corrections::TcpIo;
        return crate::corrections::WinTcp.read().map(|_| ());
    }
    if id == crate::corrections::OFFLOADS {
        use crate::corrections::OffloadIo;
        let mut io = crate::corrections::WinOffloads;
        let Some(nic) = io.internet_adapter()? else { return Ok(()) };
        for f in crate::corrections::offload_plan(&nic) {
            io.read(&nic.class_path, f.keyword)?;
        }
        return Ok(());
    }
    let targets = reg_targets(id).ok_or_else(|| format!("Unknown tweak '{id}'"))??;
    for tg in &targets {
        backup::read_value_exact(tg.root, &tg.path, tg.name)
            .map_err(|e| format!(r"{}\{}\{}: {e}", tg.root, tg.path, tg.name))?;
    }
    Ok(())
}
/// Tcpip interface GUIDs in use: an IPv4 address and connected now (shared
/// with `hw`; see `active_interfaces`).
pub(crate) fn active_interface_guids() -> Result<Vec<String>, String> {
    active_interfaces()
}
// ---------------------------------------------------------------------------
// Public tweak API
// ---------------------------------------------------------------------------

pub fn status(id: &str) -> Status {
    if id == "power_plan" {
        return power_plan_status();
    }
    if id == crate::corrections::WIFI_POWER {
        let wifi = crate::hw::read_nics().map(|n| n.iter().any(|n| n.wireless));
        if let Some(s) = wifi_gate(wifi, has_backup(id)) {
            return s;
        }
    }
    if id == crate::corrections::TCP_DEFAULTS {
        return crate::corrections::tcp_status(&mut crate::corrections::WinTcp);
    }
    if id == crate::corrections::OFFLOADS {
        return crate::corrections::offloads_status(&mut crate::corrections::WinOffloads, &Backup::load());
    }
    if id == "hags" {
        return match backup::read_value("HKLM", HAGS_KEY, "HwSchMode") {
            Ok(mode) => hags_status_from(mode.as_ref(), hags_caps_now()),
            Err(_) => Status::Unknown,
        };
    }
    if id == "game_dvr_off" {
        return game_dvr_status();
    }
    if id == "game_mode" {
        return game_mode_status();
    }
    if crate::corrections::is_power_value(id) {
        return crate::corrections::status(&mut crate::corrections::WinPower, id);
    }
    if id == crate::corrections::PAGEFILE {
        return match crate::probe::pagefile::read() {
            Ok(p) if crate::corrections::pagefile_needs_fix(&p) => Status::NotApplied,
            Ok(_) => Status::Applied,
            Err(_) => Status::Unknown,
        };
    }
    if let Some((kw, target)) = nic_keyword(id) {
        return nic_status(id, kw, target);
    }
    if id == "nagle_off" {
        return nagle_status();
    }
    if id == "windowed_opt" {
        return match windowed_current() {
            Ok(cur) => windowed_on_build(windowed_status_from(cur.as_deref()), crate::audit::read_windows_build()),
            Err(_) => Status::Unknown,
        };
    }
    let targets = match reg_targets(id) {
        Some(Ok(t)) if !t.is_empty() => t,
        Some(_) => return Status::Unknown,
        None => match legacy_targets(id) {
            Some(t) => t,
            None => return Status::Unknown,
        },
    };
    let mut current = Vec::with_capacity(targets.len());
    for tg in &targets {
        match backup::read_value(tg.root, &tg.path, tg.name) {
            Ok(v) => current.push(v),
            Err(_) => return Status::Unknown,
        }
    }
    status_from(id, &targets, &current)
}

const GAME_BAR_KEY: &str = r"Software\Microsoft\GameBar";

/// Game Mode as Windows judges it, by the audit's rule (`audit::game_mode_state`),
/// so Tweaks, Overview, Diagnostics, Recommendations, profiles and the Session
/// checklist agree. Apply still writes both values; Revert restores both.
fn game_mode_status() -> Status {
    let read = |name| backup::read_value("HKCU", GAME_BAR_KEY, name);
    match (read("AutoGameModeEnabled"), read("AllowAutoGameMode")) {
        (Ok(auto), Ok(allow)) => game_mode_status_from(auto.as_ref(), allow.as_ref()),
        _ => Status::Unknown,
    }
}

/// Pure: AutoGameModeEnabled decides, and nothing stored means On (Windows'
/// default); AllowAutoGameMode is a legacy value. Ambiguous combinations
/// (1 with a legacy 0, or only a legacy 0) read as Partial, so Apply can make
/// them consistent; unrecognised values (not a DWORD 0 or 1) as Unknown.
fn game_mode_status_from(auto: Option<&RegValue>, allow: Option<&RegValue>) -> Status {
    let flag = |v: Option<&RegValue>| match v {
        None => Some(None),
        Some(RegValue::Dword(d @ (0 | 1))) => Some(Some(*d)),
        Some(_) => None,
    };
    let (Some(auto), Some(allow)) = (flag(auto), flag(allow)) else {
        return Status::Unknown;
    };
    let v = crate::audit::GameModeValues { auto_game_mode: auto, allow_auto_game_mode: allow };
    match crate::audit::game_mode_state(&v, None).0 {
        crate::audit::ConfigState::Enabled => Status::Applied,
        crate::audit::ConfigState::Disabled => Status::NotApplied,
        crate::audit::ConfigState::UnableToVerify => Status::Partial,
        _ => Status::Unknown,
    }
}

/// Pure: status of a registry tweak from the values read now.
fn status_from(id: &str, targets: &[RegTarget], current: &[Option<RegValue>]) -> Status {
    // HAGS: an absent HwSchMode means Windows and the driver decide. That is
    // not proof that it is off (maintainer decision 2026-12-12).
    if id == "hags" && current.iter().all(Option::is_none) {
        return Status::WindowsDefault;
    }
    // TRIM: no value means Windows' default, which is on.
    if id == crate::corrections::TRIM && current.iter().all(Option::is_none) {
        return Status::Applied;
    }
    // Processor scheduling: only long time slices need correcting. Absent,
    // Windows' default and the other short settings ("Programs", 0x26) are fine.
    if id == crate::corrections::PRIORITY_DEFAULT {
        return match current.first() {
            Some(Some(RegValue::Dword(v))) if long_time_slices(*v) => Status::NotApplied,
            _ => Status::Applied,
        };
    }
    // FastSendDatagramThreshold: absent is Windows' default (1024).
    if id == crate::corrections::DATAGRAM_DEFAULT {
        return match current.first() {
            Some(Some(RegValue::Dword(v))) if *v != DATAGRAM_DEFAULT_BYTES => Status::NotApplied,
            _ => Status::Applied,
        };
    }
    let matched = targets.iter().zip(current).filter(|(t, c)| c.as_ref() == Some(&t.value)).count();
    if matched == targets.len() {
        Status::Applied
    } else if matched == 0 {
        Status::NotApplied
    } else {
        Status::Partial
    }
}

/// Authorization for NEW applications: only the active catalogue.
fn apply_allowed(id: &str) -> Result<TweakInfo, String> {
    let ti = info(id).ok_or_else(|| match retired_info(id) {
        Some(r) => format!("{} has been retired and can no longer be applied", r.name),
        None => format!("Unknown tweak '{id}'"),
    })?;
    if ti.needs_admin && !util::is_admin() {
        return Err("Administrator rights required".into());
    }
    Ok(ti)
}

/// Pure: may `id` be restored, and does that need admin rights? Active and
/// retired tweaks are restorable; anything else isn't. Kept separate from
/// `apply_allowed` so retiring a tweak never blocks undoing it (section 5).
/// A per-user change: every value it writes is under HKCU (or it is a
/// per-app graphics preference). Those always run in the window's own
/// account, never in the administrator helper (A2). Decided from the
/// catalogue alone: "windowed_opt" is named because its target is built from
/// a live HKCU read that could fail.
pub fn per_user(id: &str) -> bool {
    if crate::gpu_pref::is_id(id) || id == "windowed_opt" {
        return true;
    }
    matches!(reg_targets(id), Some(Ok(v)) if !v.is_empty() && v.iter().all(|t| t.root == "HKCU"))
}

/// True if the change writes anything under HKCU, or its targets can't be
/// worked out. The administrator helper refuses these: HKCU there is the
/// administrator's own hive, never the user's (A2).
pub fn touches_user_hive(id: &str) -> bool {
    if per_user(id) {
        return true;
    }
    match reg_targets(id) {
        Some(Ok(v)) => v.iter().any(|t| t.root != "HKLM"),
        Some(Err(_)) => true,
        None => false,
    }
}

/// [`touches_user_hive`] for an undo, which works from the saved record and
/// not from this PC's current adapters and services: those may be gone or
/// unreadable now, and that must not block it. The settings whose list
/// depends on them are all machine-wide, and every record is still checked
/// ([`restore_target_allowed`]) before anything is written.
pub fn revert_touches_user_hive(id: &str) -> bool {
    let machine = id == "nagle_off" || nic_keyword(id).is_some() || crate::debloat::is_machine_item(id);
    !machine && touches_user_hive(id)
}

/// The engine's own reason a known, machine-wide change can't be made here
/// (a debloat service that isn't installed, for one). The helper still
/// refuses it and writes nothing (`touches_user_hive` fails closed), but
/// gives this reason instead of its generic refusal. None for anything else:
/// unknown and per-user ids, and changes whose targets can be worked out.
pub fn unavailable_reason(id: &str) -> Option<String> {
    let known = is_known(id);
    unavailable_from(known, known && per_user(id), if known { reg_targets(id) } else { None })
}

/// Pure part of [`unavailable_reason`].
fn unavailable_from<T>(known: bool, per_user: bool, targets: Option<Result<T, String>>) -> Option<String> {
    match targets {
        Some(Err(reason)) if known && !per_user => Some(reason),
        _ => None,
    }
}

pub(crate) fn revert_authorization(id: &str) -> Option<bool> {
    // Per-app graphics preferences: per-user values, restored by the registry code.
    if crate::gpu_pref::is_id(id) {
        return Some(false);
    }
    info(id).map(|t| t.needs_admin).or_else(|| retired_info(id).map(|t| t.needs_admin))
}

fn revert_allowed(id: &str) -> Result<(), String> {
    let needs_admin = revert_authorization(id).ok_or_else(|| format!("Unknown tweak '{id}'"))?;
    if needs_admin && !util::is_admin() {
        return Err("Administrator rights required".into());
    }
    Ok(())
}

pub fn apply(id: &str) -> Result<(), String> {
    let ti = apply_allowed(id)?;
    if id == "power_plan" {
        let change = power_plan_apply()?;
        record_apply(&ti, change);
        return Ok(());
    }
    if id == crate::corrections::TCP_DEFAULTS {
        let mut b = Backup::load();
        let change = crate::corrections::tcp_apply(&mut crate::corrections::WinTcp, &mut b, |b| b.save())?;
        record_apply(&ti, change);
        return Ok(());
    }
    if id == crate::corrections::OFFLOADS {
        let mut b = Backup::load();
        let done = crate::corrections::offloads_apply(&mut crate::corrections::WinOffloads, &mut b, |b| b.save())?;
        let Some(done) = done else { return Ok(()) };
        record_apply(&ti, Some((done.original, done.new_value)));
        return Ok(());
    }
    if id == crate::corrections::PAGEFILE {
        let needed = crate::probe::pagefile::read().map(|p| crate::corrections::pagefile_needs_fix(&p))?;
        let mut b = Backup::load();
        let change =
            crate::corrections::pagefile_apply(&mut crate::corrections::WinPagingFiles, &mut b, needed, |b| b.save())?;
        record_apply(&ti, change);
        return Ok(());
    }
    if crate::corrections::is_power_value(id) {
        let mut b = Backup::load();
        let change = crate::corrections::apply(&mut crate::corrections::WinPower, &mut b, id, |b| b.save())?;
        record_apply(&ti, change);
        return Ok(());
    }
    let targets = registry_targets(id)?;
    apply_targets(&mut WinReg, &ti, &targets)
}

/// History for a finished apply. Best-effort: it never affects the result.
fn record_apply(ti: &TweakInfo, change: Option<(String, String)>) {
    if let Some((original, new_value)) = change {
        history::record_applied(
            ChangeKind::Tweak,
            ti.id,
            ti.name,
            ti.description,
            &original,
            &new_value,
            ti.needs_admin,
            true,
        );
    }
}

/// The registry values a tweak writes on this PC.
fn registry_targets(id: &str) -> Result<Vec<RegTarget>, String> {
    let targets = reg_targets(id).ok_or_else(|| format!("Unknown tweak '{id}'"))??;
    if targets.is_empty() {
        return Err(if nic_keyword(id).is_some() {
            "No active network adapter needs this change. It is already set, or no adapter supports it.".into()
        } else {
            "No active network adapters found".into()
        });
    }
    Ok(targets)
}

/// Apply registry targets: back up the originals, write everything or roll back,
/// then record History. `reg` is the real registry in Warden and a map in tests.
fn apply_targets(reg: &mut impl RegIo, ti: &TweakInfo, targets: &[RegTarget]) -> Result<(), String> {
    let id = ti.id;
    // The values right now, so a failed write can put back exactly these.
    // Read strictly (as backups are): a value Warden can't rewrite with its
    // exact type (e.g. REG_EXPAND_SZ) stops the apply before any write.
    let before = targets
        .iter()
        .map(|t| reg.read(t.root, &t.path, t.name))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("couldn't read the current settings, so nothing was changed ({e})"))?;
    // Record originals first (only values not yet backed up: the true
    // original is never overwritten), persist, then write.
    let mut b = Backup::load();
    let had_backup = b.has(id);
    record_originals(&mut b, reg, id, targets)?;
    // Noted before the write as well: should the PC stop right after it,
    // Revert still tells Warden's values from a later choice.
    let written: Vec<(&str, &str, &str, &RegValue)> =
        targets.iter().map(|t| (t.root, t.path.as_str(), t.name, &t.value)).collect();
    b.note_planned(id, &written);
    b.save()?;
    if let Err(f) = write_all_or_roll_back(reg, targets, &before) {
        if drop_backup_after_failure(&f, had_backup) {
            // Nothing changed overall: drop the backup this call created, so
            // the tweak isn't shown as revertable. Best effort; a kept entry
            // would only hold the unchanged originals.
            let mut b = Backup::load();
            b.tweaks.remove(id);
            let _ = b.save();
        }
        return Err(f.message());
    }
    // What Warden wrote, so Revert keeps a later change (audit C3).
    b.note_written(id, &written);
    let _ = b.save();
    let entries = b.tweaks.get(id).map(Vec::as_slice).unwrap_or(&[]);
    record_apply(ti, Some(describe_change(targets, entries)));
    Ok(())
}

/// Apply's backup step on an in-memory backup (does not save): the originals
/// of `targets` not yet backed up. Records Warden 0.7.0 moved in from an
/// older version get the migration's checks first: noting Warden's write on
/// them after the apply would otherwise make an unchecked original look like
/// one this version recorded (review F1). Dropped and set-aside entries are
/// recorded afresh from the live values.
fn record_originals(b: &mut Backup, reg: &mut impl RegIo, id: &str, targets: &[RegTarget]) -> Result<(), String> {
    let _ = crate::legacy::screen_moved_records(b, id, |r, p, n| reg.read(r, p, n));
    let keys: Vec<(&str, &str, &str)> = targets.iter().map(|t| (t.root, t.path.as_str(), t.name)).collect();
    if nic_keyword(id).is_none() {
        return b.record_with(id, &keys, |r, p, n| reg.read(r, p, n));
    }
    // A driver key: a record of the adapter that had this number before is
    // no use to this one, and each new record notes whose key it is.
    follow_adapters(b, reg, id)?;
    b.drop_other_devices(id, |e| adapter_in_key(reg, &e.root, &e.path));
    let known: Vec<String> = b.tweaks.get(id).into_iter().flatten().map(|e| e.path.to_ascii_lowercase()).collect();
    b.record_with(id, &keys, |r, p, n| reg.read(r, p, n))?;
    for e in b.tweaks.get_mut(id).into_iter().flatten().filter(|e| e.device.is_none()) {
        // Warden 0.9.0 didn't note it: only while the value is still Warden's
        // is the key taken to be the same adapter's.
        let ours = e.written.is_some() && reg.read(&e.root, &e.path, &e.name).is_ok_and(|v| v == e.written);
        if ours || !known.contains(&e.path.to_ascii_lowercase()) {
            e.device = adapter_in_key(reg, &e.root, &e.path)?;
        }
    }
    Ok(())
}

/// Windows can give a network adapter's driver key another number: its
/// records go along. Err: Windows couldn't say where an adapter's key is, so
/// its record must stay as it is.
fn follow_adapters(b: &mut Backup, reg: &mut impl RegIo, id: &str) -> Result<(), String> {
    let mut failed = None;
    b.follow_devices(id, |e| {
        let own = e.device.as_deref()?;
        match adapter_in_key(reg, &e.root, &e.path) {
            Ok(now) if !now.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(own)) => {
                reg.adapter_key(own).unwrap_or_else(|e| {
                    failed = Some(e);
                    None
                })
            }
            _ => None,
        }
    });
    failed.map_or(Ok(()), |e| {
        Err(format!(
            "Warden couldn't find the network adapter's driver settings ({e}), so nothing was changed. Its backup is \
             kept: try again."
        ))
    })
}

/// The id of the network adapter a driver key belongs to (None: the key is
/// gone, or holds none).
fn adapter_in_key(reg: &mut impl RegIo, root: &str, path: &str) -> Result<Option<String>, String> {
    Ok(match reg.read(root, path, "NetCfgInstanceId")? {
        Some(RegValue::Sz(s)) => Some(s),
        _ => None,
    })
}

/// Registry writes, behind a trait so the rollback logic is testable.
trait RegWrite {
    fn write(&mut self, root: &str, path: &str, name: &str, value: &RegValue) -> Result<(), String>;
    /// `write`, but only into a key that still exists (audit C8: a restore
    /// never recreates the settings key of a removed network adapter).
    fn write_existing(&mut self, root: &str, path: &str, name: &str, value: &RegValue) -> Result<(), String> {
        self.write(root, path, name, value)
    }
    fn delete(&mut self, root: &str, path: &str, name: &str) -> Result<(), String>;
}

/// Reads as well as writes (apply needs the current values first).
trait RegIo: RegWrite {
    fn read(&mut self, root: &str, path: &str, name: &str) -> Result<Option<RegValue>, String>;
    fn key_exists(&mut self, root: &str, path: &str) -> Result<bool, String>;
    /// The driver key of the network adapter with this id (HKLM).
    fn adapter_key(&mut self, _id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
}

struct WinReg;

impl RegWrite for WinReg {
    fn write_existing(&mut self, root: &str, path: &str, name: &str, value: &RegValue) -> Result<(), String> {
        backup::write_existing_value(root, path, name, value)
    }
    fn write(&mut self, root: &str, path: &str, name: &str, value: &RegValue) -> Result<(), String> {
        backup::write_value(root, path, name, value)
    }
    fn delete(&mut self, root: &str, path: &str, name: &str) -> Result<(), String> {
        backup::delete_value(root, path, name)
    }
}

impl RegIo for WinReg {
    fn read(&mut self, root: &str, path: &str, name: &str) -> Result<Option<RegValue>, String> {
        backup::read_value_exact(root, path, name)
    }
    fn key_exists(&mut self, root: &str, path: &str) -> Result<bool, String> {
        backup::key_exists(root, path)
    }
    fn adapter_key(&mut self, id: &str) -> Result<Option<String>, String> {
        adapter_driver_key(id)
    }
}

/// The driver key of the network adapter with this id (HKLM). Err when not
/// every key could be read and none of the others was it.
pub(crate) fn adapter_driver_key(id: &str) -> Result<Option<String>, String> {
    let class = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(crate::hw::NET_CLASS)
        .map_err(|e| format!("couldn't list the network adapters ({e})"))?;
    let mut unread = None;
    for n in class.enum_keys() {
        let n = match n {
            Ok(n) if n.len() == 4 && n.bytes().all(|b| b.is_ascii_digit()) => n,
            Ok(_) => continue,
            Err(e) => {
                unread = Some(e.to_string());
                continue;
            }
        };
        let path = format!(r"{}\{n}", crate::hw::NET_CLASS);
        match adapter_in_key(&mut WinReg, "HKLM", &path) {
            Ok(Some(found)) if found.eq_ignore_ascii_case(id) => return Ok(Some(path)),
            Ok(_) => {}
            Err(e) => unread = Some(e),
        }
    }
    unread.map_or(Ok(None), Err)
}

/// Warden 0.9.0 didn't note which adapter a driver setting belongs to. While
/// the value is still Warden's, the key is taken to be the same adapter's; the
/// record then follows it when Windows renumbers the keys. Best effort.
pub(crate) fn note_adapters_of_older_records() {
    let mut b = Backup::load();
    if note_adapters(&mut b, &mut WinReg) {
        let _ = b.save();
    }
}

fn note_adapters(b: &mut Backup, reg: &mut impl RegIo) -> bool {
    let mut noted = false;
    for (_, entries) in b.tweaks.iter_mut().filter(|(id, _)| nic_keyword(id).is_some()) {
        for e in entries.iter_mut().filter(|e| e.device.is_none() && e.written.is_some()) {
            if reg.read(&e.root, &e.path, &e.name).is_ok_and(|v| v == e.written) {
                e.device = adapter_in_key(reg, &e.root, &e.path).ok().flatten();
                noted |= e.device.is_some();
            }
        }
    }
    noted
}

/// A write that failed part-way, and how putting things back went.
#[derive(Debug)]
struct WriteFailure {
    error: String,
    rollback_errors: Vec<String>,
}

impl WriteFailure {
    fn message(&self) -> String {
        if self.rollback_errors.is_empty() {
            format!("{}. The values already written were put back, so nothing was changed.", self.error)
        } else {
            format!(
                "{}. Some values couldn't be put back ({}). Revert everything on Overview restores the originals Warden saved.",
                self.error,
                self.rollback_errors.join("; ")
            )
        }
    }
}

/// After a failed apply: drop the backup this call created only if the
/// rollback put everything back (nothing changed overall) and no backup
/// existed before. If any value couldn't be put back, the backup MUST stay:
/// it holds the originals Revert needs.
fn drop_backup_after_failure(f: &WriteFailure, had_backup: bool) -> bool {
    f.rollback_errors.is_empty() && !had_backup
}

/// Write every target in order. On the first failure, put back each value
/// already written to what it was just before this call (`before`), so a
/// tweak is never left silently half-applied (maintainer decision, section 6).
fn write_all_or_roll_back(
    reg: &mut impl RegWrite,
    targets: &[RegTarget],
    before: &[Option<RegValue>],
) -> Result<(), WriteFailure> {
    for (i, t) in targets.iter().enumerate() {
        if let Err(error) = reg.write(t.root, &t.path, t.name, &t.value) {
            let rollback_errors = targets[..i]
                .iter()
                .zip(before)
                .filter_map(|(t, b)| {
                    let r = match b {
                        Some(v) => reg.write(t.root, &t.path, t.name, v),
                        None => reg.delete(t.root, &t.path, t.name),
                    };
                    r.err()
                })
                .collect();
            return Err(WriteFailure { error, rollback_errors });
        }
    }
    Ok(())
}

/// "Name = value; ..." for the backed-up originals and the target values.
/// Targets with the same value name on several keys (e.g. per-adapter Nagle
/// settings) are prefixed with the last path component to keep them apart.
fn describe_change(targets: &[RegTarget], backed_up: &[backup::RegEntry]) -> (String, String) {
    let label = |t: &RegTarget| {
        let dup = targets.iter().filter(|o| o.name.eq_ignore_ascii_case(t.name)).count() > 1;
        if dup {
            let leaf = t.path.rsplit('\\').next().unwrap_or(&t.path);
            format!("{leaf}\\{}", t.name)
        } else {
            t.name.to_string()
        }
    };
    let mut orig = Vec::new();
    let mut new = Vec::new();
    for t in targets {
        let o = backed_up
            .iter()
            .find(|e| e.same_target(t.root, &t.path, t.name))
            .map(|e| backup::describe_value(e.original.as_ref()))
            .unwrap_or_else(|| "(unknown)".into());
        orig.push(format!("{} = {o}", label(t)));
        new.push(format!("{} = {}", label(t), backup::describe_value(Some(&t.value))));
    }
    (orig.join("; "), new.join("; "))
}

pub fn revert(id: &str) -> Result<(), String> {
    revert_on(&mut WinReg, id)
}

/// Revert, then record the outcome in History. `reg` is the real registry in
/// Warden and a map in tests.
fn revert_on(reg: &mut impl RegIo, id: &str) -> Result<(), String> {
    let r = revert_inner(reg, id);
    history::record_restore(ChangeKind::Tweak, id, &r);
    r
}

fn revert_inner(reg: &mut impl RegIo, id: &str) -> Result<(), String> {
    revert_allowed(id)?;
    // A damaged or unusable backup would look as if it held no record of
    // this change (or a partial one): stop and say why.
    if let Some(reason) = backup::restores_blocked() {
        return Err(reason);
    }
    if id == "power_plan" {
        return power_plan_revert();
    }
    if id == "windowed_opt" {
        return windowed_revert();
    }
    if let Some(exe) = crate::gpu_pref::path_of(id) {
        let mut b = Backup::load();
        // Records that don't fit the program are reported by the check below.
        if b.tweaks.get(id).is_some_and(|v| v.iter().all(|e| restore_target_allowed(id, &e.root, &e.path, &e.name))) {
            return crate::gpu_pref::unset(&mut crate::gpu_pref::WinReg, &mut b, exe, |b| b.save());
        }
    }
    if id == crate::corrections::TCP_DEFAULTS {
        let mut b = Backup::load();
        return crate::corrections::tcp_revert(&mut crate::corrections::WinTcp, &mut b, |b| b.save());
    }
    if id == crate::corrections::OFFLOADS {
        let mut b = Backup::load();
        return crate::corrections::offloads_revert(&mut crate::corrections::WinOffloads, &mut b, |b| b.save());
    }
    if id == crate::corrections::PAGEFILE {
        let mut b = Backup::load();
        return crate::corrections::pagefile_revert(&mut crate::corrections::WinPagingFiles, &mut b, |b| b.save());
    }
    if crate::corrections::is_power_value(id) {
        let mut b = Backup::load();
        return crate::corrections::revert(&mut crate::corrections::WinPower, &mut b, id, |b| b.save());
    }
    let mut b = Backup::load();
    if !b.has(id) {
        return Err("No Warden backup for this tweak (it wasn't changed by Warden)".into());
    }
    let r = revert_registry_records(&mut b, reg, id);
    b.save()?;
    r
}

/// The registry part of a Revert of `id` on an in-memory backup (does not
/// save). Every Revert of a registry tweak reaches this: the window's Revert
/// button, History's undo and Undo everything (through
/// `crate::elevated::revert_tweak` and the administrator helper's
/// `tweaks::revert`), and the uninstaller's `--revert-all` (`revert_all_via`).
fn revert_registry_records(b: &mut Backup, reg: &mut impl RegIo, id: &str) -> Result<(), String> {
    // Settings of one network adapter or interface, or of a service: they go
    // with it and are never recreated (audit C8).
    let service = crate::debloat::is_machine_item(id)
        && b.tweaks.get(id).into_iter().flatten().all(|e| crate::debloat::is_service_value(id, &e.path, &e.name));
    let per_device = service || id == "nagle_off" || nic_keyword(id).is_some();
    // Machine-wide records Warden 0.7.0 moved in from an older version (they
    // carry no record of what Warden wrote) first get the same checks as the
    // clean migration: kept only while the value is still Warden's, and put
    // back only to a value the catalogue knows (pre07, item 7). Records that
    // can't be checked are set aside and never restored (review F1).
    let screened = crate::legacy::screen_moved_records(b, id, |r, p, n| reg.read(r, p, n));
    // The adapter or service is gone, or the adapter's key number belongs to
    // another one now.
    follow_adapters(b, reg, id)?;
    let mut replaced = b.drop_other_devices(id, |e| adapter_in_key(reg, &e.root, &e.path));
    if per_device {
        replaced.extend(b.drop_missing_keys(id, |root, path| reg.key_exists(root, path)));
    }
    // Values changed after Warden's change are kept (audit C3).
    let changed = b.drop_changed_since_write(
        id,
        |root, path, name| restore_target_allowed(id, root, path, name),
        |r, p, n| reg.read(r, p, n),
    );
    let reg = std::cell::RefCell::new(reg);
    let r = b.restore_allowed_with(
        id,
        |root, path, name| restore_target_allowed(id, root, path, name),
        |root, path, name, v| {
            if per_device {
                reg.borrow_mut().write_existing(root, path, name, v)
            } else {
                reg.borrow_mut().write(root, path, name, v)
            }
        },
        |root, path, name| reg.borrow_mut().delete(root, path, name),
    );
    if changed.is_empty() && screened.is_empty() && replaced.is_empty() {
        return r;
    }
    let mut notes = Vec::new();
    if !replaced.is_empty() {
        notes.push(format!(
            "{}, so there was nothing to put back: {}",
            if service {
                "The service is no longer on this PC"
            } else {
                "The network adapter this was changed on was removed or replaced"
            },
            replaced.join("; ")
        ));
    }
    if !changed.is_empty() {
        notes.push(format!(
            "{} changed after Warden's change, so Warden left {} as {} {}: {}",
            if changed.len() == 1 { "A setting was" } else { "Some settings were" },
            if changed.len() == 1 { "it" } else { "them" },
            if changed.len() == 1 { "it" } else { "they" },
            if changed.len() == 1 { "is" } else { "are" },
            changed.join("; ")
        ));
    }
    if !screened.is_empty() {
        notes.push(format!(
            "Warden left these settings as they are (their records were saved by an older version of Warden): {}",
            screened.join("; ")
        ));
    }
    let msg = notes.join(". ");
    Err(match r {
        Ok(()) => msg,
        Err(e) => format!("{e}; {msg}"),
    })
}

/// Revert every tweak that has a backup entry. Returns (tweak id, result) pairs.
/// Each tweak is reverted through `revert_one` (the window
/// passes [`crate::elevated::revert_tweak`]).
pub fn revert_all_via(revert_one: impl Fn(&str) -> Result<(), String>) -> Vec<(String, Result<(), String>)> {
    let b = Backup::load();
    let mut results = Vec::new();

    // Active tweaks in catalogue order, then retired ones, then any unknown
    // ids left in the file. Active and retired tweaks go through `revert`
    // (admin check + History). Unknown ids are never restored: nothing in
    // this version wrote them, so their targets can't be checked (audit S1).
    let order: Vec<&str> = all().iter().map(|t| t.id).chain(retired().iter().map(|t| t.id)).collect();
    let mut ids: Vec<String> = b.tweaks.keys().cloned().collect();
    ids.sort_by_key(|id| order.iter().position(|o| o == id).unwrap_or(usize::MAX));
    for id in ids {
        let r = if revert_authorization(&id).is_some() {
            revert_one(&id)
        } else {
            Err("Warden doesn't recognise this entry in its backup file, so it left it alone.".to_string())
        };
        results.push((id, r));
    }
    // Game priorities are handled by crate::priority (revert.rs step 4).
    results
}

// ---------------------------------------------------------------------------
// Power plan
// ---------------------------------------------------------------------------

/// All GUIDs (8-4-4-4-12 hex) in `s`, lowercased. Locale-independent.
pub(crate) fn extract_guids(s: &str) -> Vec<String> {
    const SHAPE: [usize; 5] = [8, 4, 4, 4, 12];
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 36 <= b.len() {
        let cand = &b[i..i + 36];
        let mut pos = 0;
        let mut ok = true;
        for (gi, len) in SHAPE.iter().enumerate() {
            if !cand[pos..pos + len].iter().all(|c| c.is_ascii_hexdigit()) {
                ok = false;
                break;
            }
            pos += len;
            if gi < 4 {
                if cand[pos] != b'-' {
                    ok = false;
                    break;
                }
                pos += 1;
            }
        }
        if ok {
            // Safe: candidate is pure ASCII.
            out.push(String::from_utf8_lossy(cand).to_ascii_lowercase());
            i += 36;
        } else {
            i += 1;
        }
    }
    out
}

pub(crate) fn powercfg(args: &[&str]) -> Result<String, String> {
    util::run_hidden("powercfg", args)
}

pub(crate) fn active_scheme() -> Result<String, String> {
    active_in(&mut powercfg)
}

/// Runs `powercfg` (the real one in Warden, a fake in tests).
type RunPowercfg<'a> = &'a mut dyn FnMut(&[&str]) -> Result<String, String>;

/// The power plans Windows has now, as `powercfg /list` prints them. A list
/// without any plan isn't one: no plan may be taken to be gone then.
fn plan_list(run: RunPowercfg) -> Result<String, String> {
    match run(&["/list"]) {
        Ok(o) if !extract_guids(&o).is_empty() => Ok(o),
        Ok(_) => Err("Windows didn't list the power plans".into()),
        Err(e) => Err(format!("Windows couldn't list the power plans ({})", e.trim())),
    }
}

fn plan_in(list: &str, guid: &str) -> bool {
    extract_guids(list).iter().any(|g| g.eq_ignore_ascii_case(guid))
}

fn active_in(run: RunPowercfg) -> Result<String, String> {
    let out = run(&["/getactivescheme"])?;
    extract_guids(&out).into_iter().next().ok_or_else(|| "Couldn't read the active power plan".to_string())
}

/// True if the plan keeps the CPU at 100% minimum processor state on AC power,
/// i.e. it already behaves like a high-performance plan (covers user-made or
/// third-party Ultimate copies). Labels in powercfg output are localized, so we
/// rely on the fixed order of hex values: min, max, increment, AC index, DC index.
/// `None` if the query fails or its output can't be read (never a guess).
fn plan_is_high_performance(guid: &str) -> Option<bool> {
    let out = powercfg(&["/query", guid, "SUB_PROCESSOR", "PROCTHROTTLEMIN"]).ok()?;
    min_state_is_full(&out)
}

/// Pure part of `plan_is_high_performance` (tested).
fn min_state_is_full(out: &str) -> Option<bool> {
    let hex: Vec<u32> = out
        .split_whitespace()
        .filter_map(|w| w.strip_prefix("0x"))
        .filter_map(|h| u32::from_str_radix(h, 16).ok())
        .collect();
    (hex.len() >= 2).then(|| hex[hex.len() - 2] >= 100)
}

/// The PC uses Modern Standby (S0 low power idle, "AoAc" in the power
/// capabilities). Microsoft: such PCs only allow Balanced and plans derived
/// from it (Power Policy Settings, learn.microsoft.com), so Warden's
/// high-performance plan can't take effect there. Read without elevation.
fn modern_standby() -> bool {
    use windows_sys::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES};
    // SAFETY: plain struct filled by the call; all-zero is a valid value.
    let mut caps: SYSTEM_POWER_CAPABILITIES = unsafe { std::mem::zeroed() };
    // SAFETY: valid pointer to a writable struct of the expected type.
    let ok = unsafe { GetPwrCapabilities(&mut caps) };
    ok != 0 && caps.AoAc != 0
}

/// Pure: why this PC gets no high-performance plan from Warden, if so.
fn power_plan_refusal(modern_standby: bool, cache_on_one_of_two_ccds: bool) -> Option<&'static str> {
    if modern_standby {
        Some(MODERN_STANDBY_PLAN)
    } else if cache_on_one_of_two_ccds {
        Some(X3D_PLAN)
    } else {
        None
    }
}

/// [`power_plan_refusal`] for this PC, unless Warden already changed the
/// plan (`owned`: then it must stay revertable).
fn power_plan_gate(owned: bool) -> Option<&'static str> {
    if owned {
        return None;
    }
    power_plan_refusal(modern_standby(), crate::hw::cache_on_one_of_two_ccds())
}

const MODERN_STANDBY_PLAN: &str = "This PC uses Modern Standby, where Windows only allows Balanced and plans based on \
                                   it, so a high-performance plan can't take effect here.";

const X3D_PLAN: &str =
    "This processor has the extra 3D V-Cache on only one of its two CCDs. AMD's driver keeps games on \
                        those cores with the Balanced plan's core parking, which a high-performance plan can undo and \
                        make games slower.";

fn power_plan_status() -> Status {
    let b = Backup::load();
    let owned = b.has("power_plan") || b.extras.contains_key(EXTRA_PREV_PLAN);
    if power_plan_gate(owned).is_some() {
        return Status::Unsupported;
    }
    let Ok(active) = active_scheme() else {
        return Status::Unknown;
    };
    let created = b.extras.get(EXTRA_CREATED_PLAN).cloned();
    if active == ULTIMATE_GUID || active == HIGH_PERF_GUID || created.is_some_and(|c| c.eq_ignore_ascii_case(&active)) {
        return Status::Applied;
    }
    match plan_is_high_performance(&active) {
        Some(true) => Status::Applied,
        Some(false) => Status::NotApplied,
        // The plan couldn't be inspected: say so instead of "not applied".
        None => Status::Unknown,
    }
}

/// Returns (original plan, new plan) descriptions when something changed,
/// `None` when the active plan already was a high-performance plan.
fn power_plan_apply() -> Result<Option<(String, String)>, String> {
    let mut b = Backup::load();
    recover_pending_plan(&mut b);
    let owned = b.has("power_plan") || b.extras.contains_key(EXTRA_PREV_PLAN);
    if let Some(why) = power_plan_gate(owned) {
        return Err(why.into());
    }

    // Already on a high-performance plan we didn't create: nothing to do, and
    // no duplicate plans get piled up.
    if !b.extras.contains_key(EXTRA_CREATED_PLAN) {
        if let Ok(active) = active_scheme() {
            if plan_is_high_performance(&active) == Some(true) {
                return Ok(None);
            }
        }
    }

    // Re-apply: reuse the plan we created earlier instead of duplicating again.
    if let Some(created) = b.extras.get(EXTRA_CREATED_PLAN).cloned() {
        if plan_in(&plan_list(&mut powercfg)?, &created) {
            powercfg(&["-setactive", &created])?;
            let prev = b.extras.get(EXTRA_PREV_PLAN).cloned().unwrap_or_default();
            return Ok(Some(describe_plans(&prev, &created)));
        }
        b.extras.remove(EXTRA_CREATED_PLAN);
    }

    // Remember the plan the user had (only the first time).
    let first = !owned;
    if !b.extras.contains_key(EXTRA_PREV_PLAN) {
        let prev = active_scheme()?;
        b.extras.insert(EXTRA_PREV_PLAN.into(), prev);
    }
    b.tweaks.entry("power_plan".into()).or_default();
    // C7: note the plans that exist before duplicating, so a copy left by a
    // crash between duplicating and saving its GUID can be found later.
    b.extras.insert(EXTRA_PENDING_PLAN.into(), extract_guids(&plan_list(&mut powercfg)?).join(","));
    b.save()?;
    let prev = b.extras.get(EXTRA_PREV_PLAN).cloned().unwrap_or_default();

    let dup = powercfg(&["-duplicatescheme", ULTIMATE_GUID])
        .ok()
        .and_then(|o| extract_guids(&o).into_iter().find(|g| g != ULTIMATE_GUID));
    b.extras.remove(EXTRA_PENDING_PLAN);
    let new_guid = match dup {
        Some(new_guid) => {
            // Persist before activating so revert can always clean it up.
            b.extras.insert(EXTRA_CREATED_PLAN.into(), new_guid.clone());
            b.save()?;
            new_guid
        }
        None => {
            b.save()?;
            HIGH_PERF_GUID.to_string()
        }
    };
    if let Err(e) = powercfg(&["-setactive", &new_guid]) {
        return Err(plan_not_started(&mut powercfg, &mut b, &prev, first, &e, |b| b.save()));
    }
    Ok(Some(describe_plans(&prev, &new_guid)))
}

/// Windows refused to switch to the plan Warden just made. While the plan from
/// before is still active, nothing changed: Warden's copy and its record go.
/// Returns the message.
fn plan_not_started(
    run: RunPowercfg,
    b: &mut Backup,
    prev: &str,
    first: bool,
    error: &str,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> String {
    let error = error.trim();
    if !first || !active_in(run).is_ok_and(|a| a.eq_ignore_ascii_case(prev)) {
        return format!("{error}. Warden kept its backup, so Revert can put your plan back.");
    }
    if let Some(copy) = b.extras.get(EXTRA_CREATED_PLAN).cloned() {
        if let Err(e) = run(&["-delete", &copy]) {
            return format!(
                "{error}. Your power plan is as it was, but Warden's copy couldn't be deleted ({}). Revert will try \
                 again.",
                e.trim()
            );
        }
    }
    b.extras.remove(EXTRA_PREV_PLAN);
    b.extras.remove(EXTRA_CREATED_PLAN);
    b.tweaks.remove("power_plan");
    let _ = save(b);
    format!("{error}. Your power plan is as it was.")
}

/// ("Active plan: <name> {guid}", same for the new plan), names from `powercfg /list`.
fn describe_plans(prev: &str, new: &str) -> (String, String) {
    let list = powercfg(&["/list"]).unwrap_or_default();
    let fmt = |guid: &str| match plan_name_from_list(&list, guid) {
        Some(name) => format!("Active plan: {name} ({guid})"),
        None => format!("Active plan: {guid}"),
    };
    let orig = if prev.is_empty() { "Active plan: (unknown)".to_string() } else { fmt(prev) };
    (orig, fmt(new))
}

/// Friendly (possibly localized) name of `guid` from `powercfg /list` output:
/// the text in parentheses after the GUID on its line.
pub(crate) fn plan_name_from_list(list: &str, guid: &str) -> Option<String> {
    let guid = guid.to_ascii_lowercase();
    let line = list.lines().find(|l| l.to_ascii_lowercase().contains(&guid))?;
    let lower = line.to_ascii_lowercase();
    let after = &line[lower.find(&guid)? + guid.len()..];
    let start = after.find('(')?;
    let end = after.rfind(')')?;
    let name = after.get(start + 1..end)?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// C7: an apply that stopped between duplicating the plan and saving the
/// copy's GUID left `power_plan.pending` behind. Adopt the copy as Warden's
/// (so Revert deletes it) only when exactly one new plan appeared and it has
/// the Ultimate Performance plan's name; anything else is left alone.
fn recover_pending_plan(b: &mut Backup) {
    let Some(before) = b.extras.get(EXTRA_PENDING_PLAN).cloned() else { return };
    let Ok(list) = plan_list(&mut powercfg) else { return };
    let ultimate_name = ultimate_plan_name();
    if let Some(orphan) = orphan_copy(&before, &list, ultimate_name.as_deref()) {
        if !b.extras.contains_key(EXTRA_CREATED_PLAN) {
            b.extras.insert(EXTRA_CREATED_PLAN.into(), orphan);
        }
    }
    b.extras.remove(EXTRA_PENDING_PLAN);
    let _ = b.save();
}

/// Pure part of `recover_pending_plan` (tested): the single plan in `list`
/// that wasn't in `before` (comma-separated GUIDs) and is named like the
/// Ultimate Performance plan.
fn orphan_copy(before: &str, list: &str, ultimate_name: Option<&str>) -> Option<String> {
    let name = ultimate_name?;
    let old: Vec<String> = before.split(',').map(|g| g.trim().to_ascii_lowercase()).collect();
    let new: Vec<String> = extract_guids(list)
        .into_iter()
        .filter(|g| !old.contains(&g.to_ascii_lowercase()) && !g.eq_ignore_ascii_case(ULTIMATE_GUID))
        .collect();
    match new.as_slice() {
        [one] if plan_name_from_list(list, one).as_deref() == Some(name) => Some(one.clone()),
        _ => None,
    }
}

/// The (possibly localized) name of Windows' Ultimate Performance plan.
fn ultimate_plan_name() -> Option<String> {
    powercfg(&["/query", ULTIMATE_GUID])
        .ok()
        .and_then(|q| plan_name_from_list(q.lines().next().unwrap_or_default(), ULTIMATE_GUID))
}

/// Pure (tested): is `guid` a copy of Ultimate Performance, as Warden makes
/// (another GUID, the same name)? A record naming any other plan is never
/// trusted to delete it (review L1).
pub(crate) fn is_ultimate_copy(list: &str, ultimate_name: Option<&str>, guid: &str) -> bool {
    let name = plan_name_from_list(list, guid);
    !guid.eq_ignore_ascii_case(ULTIMATE_GUID) && name.is_some() && name.as_deref() == ultimate_name
}

fn power_plan_revert() -> Result<(), String> {
    let mut b = Backup::load();
    recover_pending_plan(&mut b);
    power_plan_revert_with(&mut powercfg, &mut b, ultimate_plan_name().as_deref(), |b| b.save())
}

fn power_plan_revert_with(
    run: RunPowercfg,
    b: &mut Backup,
    ultimate_name: Option<&str>,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<(), String> {
    if !b.has("power_plan") && !b.extras.contains_key(EXTRA_PREV_PLAN) {
        return Err("No Warden backup for this tweak (it wasn't changed by Warden)".into());
    }
    // Without these two answers Warden can't tell a plan that is gone, or one
    // the user chose since, from one it can't see: nothing is changed.
    let retry = |e: String| format!("{e}, so nothing was changed. Warden kept its backup: try again in a moment.");
    let list = plan_list(run).map_err(retry)?;
    let active = active_in(run).map_err(retry)?;
    let mut errors = Vec::new();

    // C3: a plan chosen after Warden's change (in Control Panel or by another
    // program) is kept; only the plan Warden set is switched back.
    let set_by_warden = b.extras.get(EXTRA_CREATED_PLAN).cloned().unwrap_or_else(|| HIGH_PERF_GUID.to_string());
    let prev = b.extras.get(EXTRA_PREV_PLAN).cloned();
    let mut kept = None;
    let mut fell_back = false;
    if prev.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&active)) {
        // Already back (or the change was cut off before it was made).
    } else if plan_changed_since_write(&active, &set_by_warden) {
        kept = Some(active);
    } else {
        // Re-activate the previous plan (fall back to Balanced if it vanished).
        let target = match prev {
            Some(p) if plan_in(&list, &p) => p,
            gone => {
                fell_back = gone.is_some_and(|p| !p.eq_ignore_ascii_case(BALANCED_GUID));
                BALANCED_GUID.to_string()
            }
        };
        if let Err(e) = run(&["-setactive", &target]) {
            errors.push(e);
        } else if !active_in(run).is_ok_and(|a| a.eq_ignore_ascii_case(&target)) {
            errors.push("Windows doesn't report the earlier power plan as active".into());
        }
    }

    // Delete the plan we created (never while it is still active), and only
    // once it is confirmed as Warden's copy of Ultimate Performance: the
    // record may have been moved in from a file another program could edit
    // (review L1).
    let mut not_deleted = None;
    if let Some(created) = b.extras.get(EXTRA_CREATED_PLAN).cloned() {
        let still_active = active_in(run).map(|a| a.eq_ignore_ascii_case(&created)).unwrap_or(true);
        if still_active {
            errors.push("The power plan Warden created is still active, so it wasn't deleted".into());
        } else if plan_in(&list, &created) {
            if is_ultimate_copy(&list, ultimate_name, &created) {
                if let Err(e) = run(&["-delete", &created]) {
                    errors.push(e);
                }
            } else {
                not_deleted = Some(plan_name_from_list(&list, &created).unwrap_or(created));
            }
        }
    }

    if errors.is_empty() {
        b.extras.remove(EXTRA_PREV_PLAN);
        b.extras.remove(EXTRA_CREATED_PLAN);
        b.tweaks.remove("power_plan");
        save(b)?;
        let mut notes = Vec::new();
        if let Some(k) = kept {
            let name = plan_name_from_list(&list, &k).unwrap_or(k);
            notes.push(format!(
                "The power plan was changed after Warden's change, so Warden left it as it is: {name}. Warden no \
                 longer manages it."
            ));
        }
        if fell_back {
            notes.push(
                "The power plan you used before couldn't be found, so Warden switched to Balanced. You can choose \
                 another one in Power Options."
                    .into(),
            );
        }
        if let Some(name) = not_deleted {
            notes.push(format!(
                "Warden couldn't confirm the power plan \"{}\" is its copy of Ultimate Performance, so it didn't \
                 delete it. You can delete it in Power Options if you don't use it.",
                name.chars().filter(|c| !c.is_control()).take(80).collect::<String>()
            ));
        }
        if notes.is_empty() {
            Ok(())
        } else {
            Err(notes.join(" "))
        }
    } else {
        Err(errors.join("; "))
    }
}

/// Pure (tested): is the active plan another one than the plan Warden set?
fn plan_changed_since_write(active: &str, set_by_warden: &str) -> bool {
    !active.trim().eq_ignore_ascii_case(set_by_warden.trim())
}

// ---------------------------------------------------------------------------
// Game Bar background recording (0.8)
// ---------------------------------------------------------------------------

/// Status of `game_dvr_off`. A backup from Warden 0.7 (which turned Game Bar
/// capture off entirely) is judged by the values that version wrote, so it
/// stays "Applied by Warden" until reverted, unless this version applied
/// the switch since (review L5).
fn game_dvr_status() -> Status {
    let legacy = Backup::load().tweaks.get("game_dvr_off").is_some_and(|v| game_dvr_judged_by_earlier(v));
    // The shared reader: the readiness check and the audit row read the same value.
    let historical = match crate::audit::read_background_recording() {
        Ok(v) => v,
        Err(_) => return Status::Unknown,
    };
    let earlier = if legacy {
        let read = |t: &RegTarget| backup::read_value(t.root, &t.path, t.name);
        let targets = earlier_writes("game_dvr_off");
        match targets.iter().map(read).collect::<Result<Vec<_>, _>>() {
            Ok(v) => Some((targets, v)),
            Err(_) => return Status::Unknown,
        }
    } else {
        None
    };
    game_dvr_status_from(historical, earlier.as_ref().map(|(t, v)| (t.as_slice(), v.as_slice())))
}

/// Warden's backup of `game_dvr_off` holds values Warden 0.7 or earlier
/// wrote (Game Bar capture turned off entirely). After reverting such a change
/// the switch usually reads as applied: background recording is off by
/// default, and the 0.8 switch only covers background recording.
pub fn has_earlier_game_dvr_backup() -> bool {
    Backup::load().tweaks.get("game_dvr_off").is_some_and(|v| {
        v.iter().any(|e| earlier_writes("game_dvr_off").iter().any(|t| e.same_target(t.root, &t.path, t.name)))
    })
}

/// Pure: whether the status of `game_dvr_off` is judged by the values Warden
/// 0.7 wrote. Only while its backup holds those and not this version's own
/// HistoricalCaptureEnabled record: once the switch is applied here, it reads
/// by what it changes now, so Apply can make it read Applied (review L5).
/// The backup itself is unchanged, so Revert still puts back every original.
fn game_dvr_judged_by_earlier(entries: &[backup::RegEntry]) -> bool {
    let has = |root: &str, path: &str, name: &str| entries.iter().any(|e| e.same_target(root, path, name));
    let earlier = earlier_writes("game_dvr_off").iter().any(|t| has(t.root, &t.path, t.name));
    earlier && !has("HKCU", GAMEDVR_KEY, HISTORICAL_CAPTURE)
}

/// Pure: judged by `audit::background_recording_state`, like the readiness
/// check and the audit row. Off (0, or absent: Windows' default) means
/// nothing to gain: Applied. On: offered (NotApplied). Anything else:
/// Unknown, never offered. `earlier`: the 0.7 targets and their values,
/// when a 0.7 backup exists.
fn game_dvr_status_from(historical: Option<u32>, earlier: Option<(&[RegTarget], &[Option<RegValue>])>) -> Status {
    if let Some((targets, values)) = earlier {
        return status_from("game_dvr_off", targets, values);
    }
    background_recording_status(historical)
}

/// Pure: the switch's status for a background recording value.
pub(crate) fn background_recording_status(historical: Option<u32>) -> Status {
    match crate::audit::background_recording_state(historical).0 {
        crate::audit::ConfigState::Disabled => Status::Applied,
        crate::audit::ConfigState::Enabled => Status::NotApplied,
        _ => Status::Unknown,
    }
}

// ---------------------------------------------------------------------------
// Wi-Fi power saving (0.8)
// ---------------------------------------------------------------------------

/// Pure: the Wi-Fi correction needs a connected Wi-Fi adapter, unless Warden
/// changed it (then it must stay revertable). None: decide by the plan value.
fn wifi_gate(any_wireless: Result<bool, String>, owned: bool) -> Option<Status> {
    match any_wireless {
        _ if owned => None,
        Ok(true) => None,
        Ok(false) => Some(Status::Unsupported),
        Err(_) => Some(Status::Unknown),
    }
}

// ---------------------------------------------------------------------------
// HAGS: the state the graphics driver reports (0.8, research C2)
// ---------------------------------------------------------------------------

/// What the graphics drivers report about hardware-accelerated GPU
/// scheduling (`D3DKMT_WDDM_2_7_CAPS`), over every adapter that answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HagsCaps {
    /// At least one adapter's driver supports it.
    pub supported: bool,
    /// Running now on every supporting adapter. Changes only after a restart.
    pub enabled: bool,
    /// Every supporting adapter's driver turns it on when HwSchMode isn't set.
    pub enabled_by_default: bool,
    /// Supporting adapters report different states: no single on/off is shown.
    pub mixed: bool,
}

/// Pure: combine raw `D3DKMT_WDDM_2_7_CAPS` values. Bit layout per
/// d3dkmthk.h: bit 0 HwSchSupported, bit 1 HwSchEnabled, bit 2
/// HwSchEnabledByDefault. Adapters that don't support it (the Basic Render
/// Driver, most integrated GPUs) don't count towards on/off. None when no
/// adapter answered (then Warden says "Windows default", as before).
/// Needs confirmation on real NVIDIA and AMD hardware (research open test 1).
pub(crate) fn hags_caps_from(values: &[u32]) -> Option<HagsCaps> {
    if values.is_empty() {
        return None;
    }
    let sup: Vec<u32> = values.iter().copied().filter(|v| v & 1 != 0).collect();
    let all = |bit: u32| !sup.is_empty() && sup.iter().all(|v| v & bit != 0);
    let any = |bit: u32| sup.iter().any(|v| v & bit != 0);
    Some(HagsCaps {
        supported: !sup.is_empty(),
        enabled: all(2),
        enabled_by_default: all(4),
        mixed: any(2) != all(2) || any(4) != all(4),
    })
}

/// Pure: HAGS status. HwSchMode = 2 is Warden's value. Otherwise a driver
/// that reports no support makes it Unsupported (never offered); with no
/// value stored Windows and the driver decide ("Windows default"; the
/// recommendation says what the driver reports).
fn hags_status_from(mode: Option<&RegValue>, caps: Option<HagsCaps>) -> Status {
    match (mode, caps) {
        (Some(RegValue::Dword(2)), _) => Status::Applied,
        (_, Some(c)) if !c.supported => Status::Unsupported,
        (Some(RegValue::Dword(1)), _) => Status::NotApplied,
        // Not a documented value (1 off, 2 on): set by something else, and the
        // audit row says it can't be verified. Turning it on writes 2.
        (Some(_), _) => Status::Partial,
        (None, _) => Status::WindowsDefault,
    }
}

static HAGS_CAPS: std::sync::Mutex<Option<HagsCaps>> = std::sync::Mutex::new(None);

/// Read the driver-reported state now (and remember it for the
/// recommendation). Read-only, no administrator rights needed.
fn hags_caps_now() -> Option<HagsCaps> {
    let caps = hags_caps_from(&query_wddm27_caps());
    if let Ok(mut c) = HAGS_CAPS.lock() {
        *c = caps;
    }
    caps
}

/// The driver-reported state from the last status read (None before one).
pub fn hags_caps_seen() -> Option<HagsCaps> {
    HAGS_CAPS.lock().ok().and_then(|c| *c)
}

/// Raw `D3DKMT_WDDM_2_7_CAPS` value of every adapter that answered.
/// Documented user-mode thunks in gdi32 (D3DKMTEnumAdapters2,
/// D3DKMTQueryAdapterInfo, D3DKMTCloseAdapter); Warden's own process asks the
/// graphics kernel about the adapters, nothing else is opened.
fn query_wddm27_caps() -> Vec<u32> {
    use windows_sys::Wdk::Graphics::Direct3D::{
        D3DKMTCloseAdapter, D3DKMTEnumAdapters2, D3DKMTQueryAdapterInfo, D3DKMT_ADAPTERINFO, D3DKMT_CLOSEADAPTER,
        D3DKMT_ENUMADAPTERS2, D3DKMT_QUERYADAPTERINFO, D3DKMT_WDDM_2_7_CAPS, D3DKMT_WDDM_2_7_CAPS_0,
        KMTQAITYPE_WDDM_2_7_CAPS,
    };
    let mut e = D3DKMT_ENUMADAPTERS2 { NumAdapters: 0, pAdapters: std::ptr::null_mut() };
    // SAFETY: a null list asks only for the count.
    if unsafe { D3DKMTEnumAdapters2(&mut e) } != 0 || e.NumAdapters == 0 {
        return Vec::new();
    }
    // SAFETY: plain data; every field is overwritten by Windows.
    let mut list: Vec<D3DKMT_ADAPTERINFO> = vec![unsafe { std::mem::zeroed() }; e.NumAdapters as usize];
    e.pAdapters = list.as_mut_ptr();
    // SAFETY: the buffer holds NumAdapters entries.
    if unsafe { D3DKMTEnumAdapters2(&mut e) } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for a in list.iter().take((e.NumAdapters as usize).min(list.len())) {
        let mut caps = D3DKMT_WDDM_2_7_CAPS { Anonymous: D3DKMT_WDDM_2_7_CAPS_0 { Value: 0 } };
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: a.hAdapter,
            Type: KMTQAITYPE_WDDM_2_7_CAPS,
            pPrivateDriverData: &mut caps as *mut D3DKMT_WDDM_2_7_CAPS as *mut core::ffi::c_void,
            PrivateDriverDataSize: std::mem::size_of::<D3DKMT_WDDM_2_7_CAPS>() as u32,
        };
        // SAFETY: q points at a live, correctly sized caps struct.
        if unsafe { D3DKMTQueryAdapterInfo(&mut q) } == 0 {
            // SAFETY: the union is a plain u32.
            out.push(unsafe { caps.Anonymous.Value });
        }
        // The enumeration opened each adapter handle; close it.
        let close = D3DKMT_CLOSEADAPTER { hAdapter: a.hAdapter };
        // SAFETY: a handle returned by D3DKMTEnumAdapters2.
        unsafe { D3DKMTCloseAdapter(&close) };
    }
    out
}

// ---------------------------------------------------------------------------
// Backup queries and test helpers (per-game priority lives in crate::priority)
// ---------------------------------------------------------------------------

/// Whether `id` is an adapter setting (Nagle, RSS, EEE, interrupt moderation,
/// the Wi-Fi power correction),
/// read only from adapters that are connected now.
pub fn is_adapter_setting(id: &str) -> bool {
    id == "nagle_off" || id == crate::corrections::WIFI_POWER || nic_keyword(id).is_some()
}

/// Whether applying or reverting `id` restarts a network adapter (a short
/// disconnect): the window asks first and says so.
pub fn drops_connection(id: &str) -> bool {
    id == crate::corrections::OFFLOADS
}

/// Shown before a change that restarts the network adapter
/// ([`drops_connection`]). Warden only sees Windows' full-screen state, so the
/// user closes games.
pub const LINK_DROP_NOTE: &str = "The network adapter restarts, so the connection drops for a few seconds. Close any \
                                  game first; Warden can only notice an exclusive full-screen game in front.";

/// Does Warden hold a backup for this tweak (i.e. can it be reverted)?
pub fn has_backup(id: &str) -> bool {
    let b = Backup::load();
    b.has(id) || (id == "power_plan" && b.extras.contains_key(EXTRA_PREV_PLAN))
}

/// What applying `id` would write on this PC now, one line per registry
/// value that isn't Warden's value yet (`root\path\name: now X, becomes Y`).
/// Read-only. None when the change isn't a plain list of registry values
/// (power plan, power settings, page file, TCP defaults): a confirmation then
/// shows the change's description. Err when the values can't be read.
pub(crate) fn apply_preview(id: &str) -> Option<Result<Vec<String>, String>> {
    let targets = match reg_targets(id)? {
        Ok(t) => t,
        Err(e) => return Some(Err(e)),
    };
    let current: Result<Vec<Option<RegValue>>, String> =
        targets.iter().map(|tg| backup::read_value(tg.root, &tg.path, tg.name)).collect();
    Some(current.map(|c| preview_lines(&targets, &c)))
}

/// Pure part of [`apply_preview`]: the targets whose current value differs.
fn preview_lines(targets: &[RegTarget], current: &[Option<RegValue>]) -> Vec<String> {
    targets
        .iter()
        .zip(current)
        .filter(|(t, c)| c.as_ref() != Some(&t.value))
        .map(|(t, c)| {
            format!(
                r"{}\{}\{}: now {}, becomes {}",
                t.root,
                t.path,
                t.name,
                backup::describe_value(c.as_ref()),
                backup::describe_value(Some(&t.value))
            )
        })
        .collect()
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn preview_lists_only_values_that_would_change() {
        let targets = vec![
            t("HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled", RegValue::Dword(1)),
            t("HKCU", r"Software\Microsoft\GameBar", "AllowAutoGameMode", RegValue::Dword(1)),
        ];
        let lines = preview_lines(&targets, &[Some(RegValue::Dword(1)), None]);
        assert_eq!(lines, vec![r"HKCU\Software\Microsoft\GameBar\AllowAutoGameMode: now (not set), becomes 1"]);
        let lines = preview_lines(&targets, &[Some(RegValue::Dword(0)), Some(RegValue::Dword(1))]);
        assert_eq!(lines, vec![r"HKCU\Software\Microsoft\GameBar\AutoGameModeEnabled: now 0, becomes 1"]);
        assert!(preview_lines(&targets, &[Some(RegValue::Dword(1)), Some(RegValue::Dword(1))]).is_empty());
    }

    #[test]
    fn non_registry_changes_have_no_value_list() {
        assert!(apply_preview("power_plan").is_none());
        assert!(apply_preview(crate::corrections::PAGEFILE).is_none());
        assert!(apply_preview("not_a_tweak").is_none());
    }
}

/// Test-only: raw registry values of a registry tweak's targets ("root\path\name", value).
#[cfg(test)]
pub(crate) fn raw_values(id: &str) -> Result<Vec<(String, Option<RegValue>)>, String> {
    let targets = reg_targets(id).ok_or_else(|| format!("{id} is not a registry tweak"))??;
    targets
        .iter()
        .map(|t| Ok((format!(r"{}\{}\{}", t.root, t.path, t.name), backup::read_value(t.root, &t.path, t.name)?)))
        .collect()
}

/// Test-only: raw registry values of a RETIRED tweak's old targets.
#[cfg(test)]
pub(crate) fn raw_values_legacy(id: &str) -> Result<Vec<Option<RegValue>>, String> {
    let targets = legacy_targets(id).ok_or_else(|| format!("{id} is not a retired registry tweak"))?;
    targets.iter().map(|t| backup::read_value(t.root, &t.path, t.name)).collect()
}

/// Test-only: what a RETIRED tweak used to write (root, path, name, value),
/// so the admin round-trip can reproduce an earlier Warden's change exactly.
#[cfg(test)]
pub(crate) fn legacy_writes(id: &str) -> Option<Vec<(&'static str, String, &'static str, RegValue)>> {
    legacy_targets(id).map(|v| v.into_iter().map(|t| (t.root, t.path, t.name, t.value)).collect())
}

/// Test-only: GUID of the active power plan.
#[cfg(test)]
pub(crate) fn active_plan() -> Result<String, String> {
    active_scheme()
}

// ---------------------------------------------------------------------------
// One-shot actions
// ---------------------------------------------------------------------------

/// One-shot: ipconfig /flushdns equivalent.
pub fn flush_dns() -> Result<(), String> {
    util::run_hidden("ipconfig", &["/flushdns"]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a known, machine-wide change whose targets can't be worked out
    /// passes on the engine's reason; everything else keeps the helper's own
    /// refusal (T-06).
    #[test]
    fn only_known_machine_wide_changes_pass_on_the_engines_reason() {
        let err = || Some(Err::<(), String>("The Fax service isn't installed on this PC".into()));
        assert_eq!(unavailable_from(true, false, err()).as_deref(), Some("The Fax service isn't installed on this PC"));
        assert_eq!(unavailable_from(false, false, err()), None, "unknown id");
        assert_eq!(unavailable_from(true, true, err()), None, "per-user change");
        assert_eq!(unavailable_from(true, false, Some(Ok(()))), None);
        assert_eq!(unavailable_from::<()>(true, false, None), None);
        for id in ["", "made_up", "game_mode", "game_dvr_off", "windowed_opt", "gpu_pref:C:\\x.exe", "hags"] {
            assert_eq!(unavailable_reason(id), None, "{id}");
        }
    }

    #[test]
    fn min_processor_state_parsing_never_guesses() {
        // Localized labels; only the hex order matters: min, max, inc, AC, DC.
        let full = "GUID ... 0x00000000 0x00000064 0x00000001 0x00000064 0x00000005";
        let partial = "GUID ... 0x00000000 0x00000064 0x00000001 0x00000005 0x00000005";
        assert_eq!(min_state_is_full(full), Some(true));
        assert_eq!(min_state_is_full(partial), Some(false));
        assert_eq!(min_state_is_full(""), None, "unreadable output is Unknown, not Not applied");
        assert_eq!(min_state_is_full("no hex here 0xZZ"), None);
    }

    #[test]
    fn guid_scan() {
        let s = "Power Scheme GUID: 42B34FA6-2d63-489b-a533-8757e71f1f98  (Ultimate Performance)";
        assert_eq!(extract_guids(s), vec!["42b34fa6-2d63-489b-a533-8757e71f1f98"]);
        assert!(extract_guids("no guid here").is_empty());
    }

    /// v0.4 maintainer decision: these six, all Situational. v0.5 brief: four more,
    /// hardware-gated; the nic_im_off one Experimental. Nothing is VerifiedBenefit.
    /// v0.6 plan section 5: four corrections, each tied to a finding.
    #[test]
    fn active_catalogue_is_the_approved_set() {
        let ids: Vec<&str> = all().iter().map(|t| t.id).collect();
        assert_eq!(
            ids,
            [
                "power_plan",
                "game_mode",
                "game_dvr_off",
                "hags",
                "network_throttling",
                "nagle_off",
                "windowed_opt",
                "nic_rss_on",
                "nic_eee_off",
                "nic_im_off",
                "fix_cpu_boost",
                "fix_cpu_max_state",
                "fix_cpu_epp",
                "fix_trim",
                "fix_pagefile",
                "fix_tcp_defaults",
                "fix_wifi_power",
                "fix_priority_separation",
                "fix_fast_send_datagram",
                // 0.9.0 network plan: "Restore offload defaults" (Must).
                "fix_nic_offloads"
            ]
        );
        for t in all() {
            // 0.8 research: power_plan, network_throttling and nagle_off demoted.
            let experimental = ["nic_im_off", "power_plan", "network_throttling", "nagle_off"];
            let expected =
                if experimental.contains(&t.id) { TweakClass::Experimental } else { TweakClass::Situational };
            assert_eq!(t.class, expected, "{}", t.id);
            assert_ne!(t.class, TweakClass::VerifiedBenefit, "{}", t.id);
            for (what, s) in [("rationale", t.rationale), ("advantages", t.advantages), ("downsides", t.downsides)] {
                assert!(!s.trim().is_empty(), "{} has no {what}", t.id);
            }
            let all_text = format!("{} {} {} {}", t.description, t.rationale, t.advantages, t.downsides);
            assert!(!all_text.to_lowercase().contains("anti-cheat"), "{}: no anti-cheat claims", t.id);
            assert!(!all_text.contains("guaranteed FPS gain") || t.id == "game_dvr_off", "{}", t.id);
        }
        // Every active registry tweak has targets; power_plan is not registry-based.
        for id in ["game_mode", "game_dvr_off", "hags", "network_throttling"] {
            assert!(matches!(reg_targets(id), Some(Ok(v)) if !v.is_empty()), "{id}");
        }
        assert!(reg_targets("power_plan").is_none());
        // Processor corrections go through the power API; TRIM is one registry value.
        for id in [crate::corrections::BOOST, crate::corrections::MAX_STATE, crate::corrections::EPP] {
            assert!(reg_targets(id).is_none(), "{id}");
        }
        assert!(matches!(reg_targets(crate::corrections::TRIM), Some(Ok(v)) if v.len() == 1));
        // No value at all means TRIM is on (Windows' default): nothing to correct.
        // 0.8.4 put-back-the-default corrections: only the problem values count as "not applied".
        use crate::corrections::{DATAGRAM_DEFAULT, PRIORITY_DEFAULT};
        let pt = reg_targets(PRIORITY_DEFAULT).unwrap().unwrap();
        assert_eq!(status_from(PRIORITY_DEFAULT, &pt, &[None]), Status::Applied);
        assert_eq!(status_from(PRIORITY_DEFAULT, &pt, &[Some(RegValue::Dword(2))]), Status::Applied);
        assert_eq!(status_from(PRIORITY_DEFAULT, &pt, &[Some(RegValue::Dword(0x26))]), Status::Applied);
        assert_eq!(status_from(PRIORITY_DEFAULT, &pt, &[Some(RegValue::Dword(0x18))]), Status::NotApplied);
        assert_eq!(status_from(PRIORITY_DEFAULT, &pt, &[Some(RegValue::Dword(0x16))]), Status::NotApplied);
        let dt = reg_targets(DATAGRAM_DEFAULT).unwrap().unwrap();
        assert_eq!(status_from(DATAGRAM_DEFAULT, &dt, &[None]), Status::Applied);
        assert_eq!(status_from(DATAGRAM_DEFAULT, &dt, &[Some(RegValue::Dword(1024))]), Status::Applied);
        assert_eq!(status_from(DATAGRAM_DEFAULT, &dt, &[Some(RegValue::Dword(64000))]), Status::NotApplied);
        assert!(restore_target_allowed(DATAGRAM_DEFAULT, "HKLM", AFD_PARAMETERS, "FastSendDatagramThreshold"));
        assert!(restore_target_allowed(PRIORITY_DEFAULT, "HKLM", PRIORITY_CONTROL, "Win32PrioritySeparation"));
        assert!(!restore_target_allowed(PRIORITY_DEFAULT, "HKLM", AFD_PARAMETERS, "FastSendDatagramThreshold"));
        let tt = reg_targets(crate::corrections::TRIM).unwrap().unwrap();
        assert_eq!(status_from(crate::corrections::TRIM, &tt, &[None]), Status::Applied);
        assert_eq!(status_from(crate::corrections::TRIM, &tt, &[Some(RegValue::Dword(1))]), Status::NotApplied);
    }

    #[test]
    fn mmcss_is_retired_not_applicable_but_restorable() {
        assert!(info("mmcss_games").is_none(), "not in the active catalogue");
        assert!(reg_targets("mmcss_games").is_none(), "apply can never write it");
        // New application is refused before any admin check or registry access.
        let e = apply_allowed("mmcss_games").unwrap_err();
        assert!(e.contains("retired"), "{e}");
        // Restoring stays authorised, with its own admin requirement.
        assert_eq!(revert_authorization("mmcss_games"), Some(true));
        assert_eq!(revert_authorization("game_mode"), Some(false));
        assert_eq!(revert_authorization("hags"), Some(true));
        assert_eq!(revert_authorization("nonsense"), None);
        assert!(apply_allowed("nonsense").unwrap_err().contains("Unknown"));
        // Identifiable everywhere a name is shown (History, Revert everything).
        assert!(display_name("mmcss_games").unwrap().contains("retired"));
        assert_eq!(display_name("game_mode"), Some("Windows Game Mode"));
        // Status still reads the five values Warden 0.3 wrote.
        assert_eq!(legacy_targets("mmcss_games").unwrap().len(), 5);
        assert!(legacy_targets("game_mode").is_none());
        // Every retired id really is out of the active list.
        for r in retired() {
            assert!(info(r.id).is_none() && reg_targets(r.id).is_none(), "{}", r.id);
            assert!(!r.reason.is_empty());
        }
    }

    /// Every tweak id Warden 0.3 or 0.4 could have recorded in backup.json
    /// is still restorable through the checked revert path.
    #[test]
    fn every_previously_applicable_tweak_stays_restorable() {
        let v03 = ["power_plan", "game_mode", "game_dvr_off", "mmcss_games", "hags", "network_throttling", "nagle_off"];
        for id in v03 {
            assert!(revert_authorization(id).is_some(), "{id} must stay restorable");
            assert!(display_name(id).is_some(), "{id} must stay identifiable");
        }
    }

    /// Game Mode is judged the way Windows does (A1 of the 0.8.1 bug hunt):
    /// nothing stored, or only AutoGameModeEnabled = 1, is On. The tweak,
    /// Gaming configuration, Overview readiness, Diagnostics and
    /// Recommendations all agree for every stored combination.
    #[test]
    fn game_mode_status_agrees_everywhere() {
        use crate::audit::{game_mode_state, ConfigState, GameModeValues};
        use crate::findings::Severity;
        use crate::probe::Reading;
        use crate::readiness::{ReadinessInput, Verdict};
        use crate::recommend::{recommend_with, RecInput, RecStatus};
        use std::collections::{HashMap, HashSet};
        let d = |v: Option<u32>| v.map(RegValue::Dword);
        let catalogue = all();
        let tweak = catalogue.iter().find(|t| t.id == "game_mode").unwrap();
        for (auto, allow) in [
            (None, None),
            (Some(1), None),
            (Some(1), Some(1)),
            (Some(0), None),
            (Some(0), Some(1)),
            (Some(0), Some(0)),
            (Some(1), Some(0)),
            (None, Some(0)),
            (None, Some(1)),
        ] {
            let label = format!("{auto:?}/{allow:?}");
            let status = game_mode_status_from(d(auto).as_ref(), d(allow).as_ref());
            let audit =
                game_mode_state(&GameModeValues { auto_game_mode: auto, allow_auto_game_mode: allow }, Some(26100)).0;
            let on = audit == ConfigState::Enabled;
            let off = audit == ConfigState::Disabled;
            // Tweak (and so the switch, profiles and the Session checklist's
            // audit reading) agrees with Gaming configuration.
            assert_eq!(status == Status::Applied, on, "tweak vs audit, {label}");
            assert_eq!(status == Status::NotApplied, off, "tweak vs audit, {label}");
            // Overview readiness.
            let mut input = ReadinessInput { tweaks_loaded: true, ..Default::default() };
            input.tweak_status.insert("game_mode".into(), status);
            let report = crate::readiness::evaluate(&input);
            let check = report.checks.iter().find(|c| c.id == "game_mode").unwrap();
            assert_eq!(check.verdict == Verdict::Optimized, on, "readiness, {label}");
            if !on {
                assert!(!check.detail.contains("Game Mode is on"), "readiness text, {label}");
            }
            // Diagnostics (readiness findings).
            let f = crate::findings::evaluate(&crate::findings::Input {
                readiness: Some(&report),
                drivers: Reading::Pending,
                tweaks: &catalogue,
                hardware: Reading::Pending,
                investigation: None,
                mouse: None,
                drift: None,
            });
            let sev = f.items.iter().find(|x| x.key == "readiness:game_mode").map(|x| x.severity);
            assert_eq!(sev == Some(Severity::Healthy), on, "diagnostics, {label}");
            // Recommendations, not changed by Warden.
            let statuses: HashMap<&'static str, Status> = [("game_mode", status)].into_iter().collect();
            let owned = HashSet::new();
            let rec = recommend_with(
                tweak,
                &RecInput { facts: None, statuses: &statuses, warden_owned: &owned, elsewhere: &Default::default() },
                None,
            );
            assert_eq!(rec.status == RecStatus::AlreadyConfigured, on, "recommendations, {label}");
            if off {
                assert_eq!(rec.status, RecStatus::Recommended, "recommendations, {label}");
            }
        }
        // Unrecognised values can't be judged.
        assert_eq!(game_mode_status_from(Some(&RegValue::Dword(2)), None), Status::Unknown);
        assert_eq!(game_mode_status_from(Some(&RegValue::Sz("1".into())), None), Status::Unknown);
    }

    #[test]
    fn hags_absent_is_windows_default_not_off() {
        let tg = vec![t("HKLM", "P", "HwSchMode", RegValue::Dword(2))];
        assert_eq!(status_from("hags", &tg, &[None]), Status::WindowsDefault);
        assert_eq!(status_from("hags", &tg, &[Some(RegValue::Dword(2))]), Status::Applied);
        assert_eq!(status_from("hags", &tg, &[Some(RegValue::Dword(1))]), Status::NotApplied);
        // Other tweaks: absent still means "not Warden's value".
        assert_eq!(status_from("network_throttling", &tg, &[None]), Status::NotApplied);
        let two = vec![t("HKCU", "P", "A", RegValue::Dword(1)), t("HKCU", "P", "B", RegValue::Dword(1))];
        assert_eq!(status_from("game_mode", &two, &[Some(RegValue::Dword(1)), None]), Status::Partial);
    }

    #[test]
    fn network_texts_match_the_implementation() {
        let n = info("nagle_off").unwrap();
        assert!(n.description.contains("TcpAckFrequency = 1") && !n.description.contains("TCPNoDelay = 1"));
        assert!(n.description.contains("no longer sets TCPNoDelay"));
        assert!(n.applies_to.contains("UDP"));
        assert!(n.description.contains("TCP_NODELAY socket option, which this doesn't change"));
        assert!(n.impact.contains("TCP") && n.rationale.contains("UDP"));
        assert!(n.downsides.contains("On Wi-Fi") && n.downsides.contains("downloads can be slower"));
        assert!(info(crate::corrections::OFFLOADS).unwrap().downsides.contains("uploads were slow with them on"));
        let th = info("network_throttling").unwrap();
        assert!(th.description.contains("0xFFFFFFFF"));
        assert!(th.downsides.contains("DPC") && th.description.contains("Vista"));
        assert!(th.impact.contains("Not ping") && th.rationale.contains("doesn't lower ping"));
        match reg_targets("network_throttling") {
            Some(Ok(v)) => {
                assert_eq!(v.len(), 1);
                assert_eq!((v[0].name, &v[0].value), ("NetworkThrottlingIndex", &RegValue::Dword(0xFFFF_FFFF)));
            }
            _ => panic!("throttling targets"),
        }
        let dvr = info("game_dvr_off").unwrap();
        assert!(dvr.name.contains("background recording"));
        assert!(dvr.description.contains("HistoricalCaptureEnabled = 0"));
        assert!(
            info("hags").unwrap().applies_to.contains("RX 7000")
                && !info("hags").unwrap().applies_to.contains("RX 5000")
        );
        assert!(info("windowed_opt").unwrap().rationale.contains("Auto HDR"));
        assert!(info("game_mode").unwrap().rationale.contains("MakeUseOf"));
        assert!(info("power_plan").unwrap().downsides.contains("3D V-Cache"));
    }

    /// Fake registry: a map, with writes failing for chosen names.
    #[derive(Default)]
    struct FakeReg {
        key_gone: bool,
        values: std::collections::HashMap<String, RegValue>,
        fail_write: Vec<&'static str>,
        fail_restore: bool,
        fail_delete: bool,
        /// Reads of these names fail.
        fail_read: Vec<&'static str>,
        log: Vec<String>,
    }

    impl RegWrite for FakeReg {
        fn write(&mut self, _: &str, _: &str, name: &str, value: &RegValue) -> Result<(), String> {
            // With `fail_restore`, every write after the first failure (the rollback) fails too.
            let rolling_back = self.log.iter().any(|l| l.starts_with("FAIL"));
            if self.fail_write.contains(&name) || (self.fail_restore && rolling_back) {
                self.log.push(format!("FAIL {name}"));
                return Err(format!("{name}: access denied"));
            }
            self.log.push(format!("write {name}"));
            self.values.insert(name.to_string(), value.clone());
            Ok(())
        }
        fn delete(&mut self, _: &str, _: &str, name: &str) -> Result<(), String> {
            if self.fail_delete {
                self.log.push(format!("FAIL delete {name}"));
                return Err(format!("{name}: delete denied"));
            }
            self.log.push(format!("delete {name}"));
            self.values.remove(name);
            Ok(())
        }
    }

    impl RegIo for FakeReg {
        fn read(&mut self, _: &str, _: &str, name: &str) -> Result<Option<RegValue>, String> {
            if self.fail_read.contains(&name) {
                return Err(format!("{name}: access denied"));
            }
            Ok(self.values.get(name).cloned())
        }
        fn key_exists(&mut self, _: &str, _: &str) -> Result<bool, String> {
            Ok(!self.key_gone)
        }
    }

    const GD: &str = r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers";
    const DSH: &str = r"SOFTWARE\Policies\Microsoft\Dsh";

    /// A machine-wide record Warden 0.7.0 moved in from an older version: no
    /// record of what Warden wrote.
    fn moved(path: &str, name: &str, original: Option<RegValue>) -> backup::RegEntry {
        backup::RegEntry {
            device: None,
            root: "HKLM".into(),
            path: path.into(),
            name: name.into(),
            original,
            written: None,
            origin: None,
        }
    }

    fn set_aside_keys(b: &Backup) -> Vec<String> {
        b.extras.keys().filter(|k| k.starts_with(crate::legacy::UNCHECKED_PREFIX)).cloned().collect()
    }

    /// Review F1, the Revert path (the window's Revert, History's undo, Undo
    /// everything and the uninstaller all end in `revert_registry_records`):
    /// a moved record with no catalogue rule, or whose live value can't be
    /// read, is never restored. It is set aside for reference and the result
    /// names it as unresolved; a later Revert has nothing of it to restore.
    #[test]
    fn revert_never_restores_a_moved_record_it_cant_check() {
        // No catalogue rule for the value (a debloat policy): planted original 1.
        let mut b = Backup::default();
        b.tweaks.insert("policy_widgets".into(), vec![moved(DSH, "AllowNewsAndInterests", Some(RegValue::Dword(1)))]);
        let mut reg = FakeReg::default();
        reg.values.insert("AllowNewsAndInterests".into(), RegValue::Dword(0));
        let e = revert_registry_records(&mut b, &mut reg, "policy_widgets").unwrap_err();
        assert!(e.contains("AllowNewsAndInterests") && e.contains("won't restore it"), "{e}");
        assert!(reg.log.is_empty(), "nothing written: {:?}", reg.log);
        assert_eq!(reg.values.get("AllowNewsAndInterests"), Some(&RegValue::Dword(0)));
        assert!(!b.has("policy_widgets"), "never reaches a restore again");
        let keys = set_aside_keys(&b);
        assert_eq!(keys.len(), 1, "{keys:?}");
        assert_eq!(b.extras[&keys[0]], "Older record: 1", "kept for reference");
        assert!(backup::extra_is_machine(&keys[0]), "kept in the protected store");
        // Again: nothing to restore.
        assert!(revert_registry_records(&mut b, &mut reg, "policy_widgets").is_ok());
        assert!(reg.log.is_empty());

        // The live value can't be read: same.
        let mut b = Backup::default();
        b.tweaks.insert("hags".into(), vec![moved(GD, "HwSchMode", Some(RegValue::Dword(1)))]);
        let mut reg = FakeReg { fail_read: vec!["HwSchMode"], ..Default::default() };
        reg.values.insert("HwSchMode".into(), RegValue::Dword(2));
        let e = revert_registry_records(&mut b, &mut reg, "hags").unwrap_err();
        assert!(e.contains("couldn't read") && e.contains("won't restore it"), "{e}");
        assert!(reg.log.is_empty(), "{:?}", reg.log);
        assert!(!b.has("hags"));
        assert_eq!(set_aside_keys(&b).len(), 1);
    }

    /// Review F1: a moved record that passes the checks is restored, but only
    /// to the checked value (a planted original becomes Windows' default).
    #[test]
    fn revert_restores_a_checked_moved_record_only_to_a_known_value() {
        let mut b = Backup::default();
        b.tweaks.insert("hags".into(), vec![moved(GD, "HwSchMode", Some(RegValue::Dword(0x41)))]);
        let mut reg = FakeReg::default();
        reg.values.insert("HwSchMode".into(), RegValue::Dword(2));
        revert_registry_records(&mut b, &mut reg, "hags").unwrap();
        assert_eq!(reg.log, vec!["delete HwSchMode".to_string()], "Windows' default (absent), never 0x41");
        assert!(!b.has("hags") && set_aside_keys(&b).is_empty());

        // HAGS forced off is never put back from such a record (review M1):
        // the Windows default again.
        b.tweaks.insert("hags".into(), vec![moved(GD, "HwSchMode", Some(RegValue::Dword(1)))]);
        reg.values.insert("HwSchMode".into(), RegValue::Dword(2));
        revert_registry_records(&mut b, &mut reg, "hags").unwrap();
        assert_eq!(reg.values.get("HwSchMode"), None);
    }

    /// Review M2: a record this version made is restored with full semantics
    /// even when the note of what Warden wrote was never saved (a failed
    /// best-effort save, or a kept backup after a partial rollback), whether
    /// or not the catalogue has a migration rule for it.
    #[test]
    fn this_versions_records_restore_fully_without_a_written_note() {
        let mut b = Backup::default();
        let mut reg = FakeReg::default();
        reg.values.insert("AllowNewsAndInterests".into(), RegValue::Dword(1));
        reg.values.insert("HwSchMode".into(), RegValue::Dword(1));
        let read = |reg: &mut FakeReg, n: &str| Ok(reg.values.get(n).cloned());
        b.record_with("policy_widgets", &[("HKLM", DSH, "AllowNewsAndInterests")], |_, _, n| read(&mut reg, n))
            .unwrap();
        b.record_with("hags", &[("HKLM", GD, "HwSchMode")], |_, _, n| read(&mut reg, n)).unwrap();
        // The change was made; the note of Warden's write was never saved.
        reg.values.insert("AllowNewsAndInterests".into(), RegValue::Dword(0));
        reg.values.insert("HwSchMode".into(), RegValue::Dword(2));
        revert_registry_records(&mut b, &mut reg, "policy_widgets").unwrap();
        revert_registry_records(&mut b, &mut reg, "hags").unwrap();
        assert_eq!(reg.values.get("AllowNewsAndInterests"), Some(&RegValue::Dword(1)), "its own original");
        assert_eq!(reg.values.get("HwSchMode"), Some(&RegValue::Dword(1)), "its own original, not a catalogue value");
        assert!(set_aside_keys(&b).is_empty() && b.tweaks.is_empty());
    }

    /// Review F1, the Apply path: applying a tweak again over a moved record
    /// must not note Warden's write on its unchecked original (that would
    /// make it look like a record this version made, restored as-is later).
    #[test]
    fn apply_never_adopts_an_unchecked_moved_original() {
        let tg = |path: &str, name: &'static str, v: u32| t("HKLM", path, name, RegValue::Dword(v));
        // Can't be checked: set aside, the original is recorded afresh from the live value.
        let mut b = Backup::default();
        b.tweaks.insert("policy_widgets".into(), vec![moved(DSH, "AllowNewsAndInterests", Some(RegValue::Dword(1)))]);
        let mut reg = FakeReg::default();
        reg.values.insert("AllowNewsAndInterests".into(), RegValue::Dword(0));
        record_originals(&mut b, &mut reg, "policy_widgets", &[tg(DSH, "AllowNewsAndInterests", 0)]).unwrap();
        assert_eq!(
            b.tweaks["policy_widgets"][0].original,
            Some(RegValue::Dword(0)),
            "the live value, not the record's"
        );
        assert_eq!(set_aside_keys(&b).len(), 1);

        // Checked: the planted original is replaced by the checked value first.
        let mut b = Backup::default();
        b.tweaks.insert("hags".into(), vec![moved(GD, "HwSchMode", Some(RegValue::Dword(0x41)))]);
        reg.values.insert("HwSchMode".into(), RegValue::Dword(2));
        record_originals(&mut b, &mut reg, "hags", &[tg(GD, "HwSchMode", 2)]).unwrap();
        b.note_written("hags", &[("HKLM", GD, "HwSchMode", &RegValue::Dword(2))]);
        assert_eq!(b.tweaks["hags"].len(), 1);
        assert_eq!(b.tweaks["hags"][0].original, None, "Windows' default, never 0x41");
    }

    /// Audit C3: Revert keeps a value changed after Warden's change (by the
    /// user or another program) and restores the rest.
    #[test]
    fn revert_keeps_a_value_changed_after_warden() {
        let _scratch = util::scratch_data_dir("c3-revert-keeps");
        let ti = apply_allowed("game_mode").expect("game_mode is applicable without admin");
        let targets = vec![
            t("HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled", RegValue::Dword(1)),
            t("HKCU", r"Software\Microsoft\GameBar", "AllowAutoGameMode", RegValue::Dword(1)),
        ];
        let mut reg = FakeReg::default();
        reg.values.insert("AutoGameModeEnabled".into(), RegValue::Dword(0));
        apply_targets(&mut reg, &ti, &targets).expect("apply");
        let saved = Backup::load().tweaks["game_mode"].clone();
        assert!(saved.iter().all(|e| e.written == Some(RegValue::Dword(1))), "{saved:?}");

        // The user turns it off themselves afterwards.
        reg.values.insert("AutoGameModeEnabled".into(), RegValue::Dword(2));
        let e = revert_on(&mut reg, "game_mode").unwrap_err();
        assert!(e.contains("changed after Warden") && e.contains("AutoGameModeEnabled"), "{e}");
        assert_eq!(reg.values.get("AutoGameModeEnabled"), Some(&RegValue::Dword(2)), "the user's choice is kept");
        assert!(!reg.values.contains_key("AllowAutoGameMode"), "the unchanged value is restored");
        assert!(!Backup::load().has("game_mode"), "Warden stops managing it");
    }

    /// Revert (the button, and History's undo through it) with a damaged
    /// protected backup or a damaged per-user one: refused with the reason,
    /// nothing written, nothing saved over either file.
    #[test]
    fn revert_refuses_while_a_backup_is_damaged() {
        let _scratch = util::scratch_data_dir("revert-damaged");
        let ti = apply_allowed("game_mode").expect("game_mode is applicable without admin");
        let targets = vec![t("HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled", RegValue::Dword(1))];
        let mut reg = FakeReg::default();
        reg.values.insert("AutoGameModeEnabled".into(), RegValue::Dword(0));
        apply_targets(&mut reg, &ti, &targets).expect("apply");

        backup::ensure_store().unwrap();
        let cut = r#"{ "version": 2, "protected_store": true, "tweaks": { "hags": [ { "root"#;
        std::fs::write(backup::machine_file_path(), cut).unwrap();
        let user_before = std::fs::read(backup::file_path()).unwrap();
        let e = revert_on(&mut reg, "game_mode").unwrap_err();
        assert!(e.contains("damaged"), "{e}");
        assert_eq!(reg.values.get("AutoGameModeEnabled"), Some(&RegValue::Dword(1)), "nothing restored");
        assert_eq!(std::fs::read_to_string(backup::machine_file_path()).unwrap(), cut);
        assert_eq!(std::fs::read(backup::file_path()).unwrap(), user_before);

        // Per-user file damaged instead.
        std::fs::remove_file(backup::machine_file_path()).unwrap();
        let _ = std::fs::remove_dir_all(backup::machine_file_path().parent().unwrap());
        let cut_user = r#"{ "version": 2, "tweaks": { "game_mode": [ { "root"#;
        std::fs::write(backup::file_path(), cut_user).unwrap();
        let e = revert_on(&mut reg, "game_mode").unwrap_err();
        assert!(e.contains("damaged"), "{e}");
        assert_eq!(reg.values.get("AutoGameModeEnabled"), Some(&RegValue::Dword(1)));
        assert_eq!(std::fs::read_to_string(backup::file_path()).unwrap(), cut_user);
    }

    /// Backups from before 0.7 have no written value: restored as before.
    #[test]
    fn revert_without_a_recorded_write_restores_as_before() {
        let _scratch = util::scratch_data_dir("c3-revert-legacy");
        let mut b = Backup::default();
        b.tweaks.insert(
            "game_mode".into(),
            vec![backup::RegEntry {
                device: None,
                root: "HKCU".into(),
                path: r"Software\Microsoft\GameBar".into(),
                name: "AutoGameModeEnabled".into(),
                original: Some(RegValue::Dword(0)),
                written: None,
                origin: None,
            }],
        );
        b.save().unwrap();
        let mut reg = FakeReg::default();
        reg.values.insert("AutoGameModeEnabled".into(), RegValue::Dword(2));
        revert_on(&mut reg, "game_mode").expect("revert");
        assert_eq!(reg.values.get("AutoGameModeEnabled"), Some(&RegValue::Dword(0)));
    }

    /// The path Diagnostics' Apply uses (the same as readiness and the catalogue),
    /// end to end: real backup and History code, an in-memory registry and a
    /// throwaway data folder. Nothing on this PC is read or changed.
    #[test]
    fn apply_backup_rollback_and_history_end_to_end_on_disposable_data() {
        let _scratch = util::scratch_data_dir("apply-e2e");
        // Game Mode needs no administrator rights, so the real guard runs here.
        let ti = apply_allowed("game_mode").expect("game_mode is applicable without admin");
        let targets = vec![
            t("HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled", RegValue::Dword(1)),
            t("HKCU", r"Software\Microsoft\GameBar", "AllowAutoGameMode", RegValue::Dword(1)),
        ];
        let history_for = || history::list().into_iter().filter(|e| e.target_id == "game_mode").collect::<Vec<_>>();

        // 1. Successful apply: backup first, values written, History records it.
        let mut reg = FakeReg::default();
        reg.values.insert("AutoGameModeEnabled".into(), RegValue::Dword(0)); // B did not exist
        apply_targets(&mut reg, &ti, &targets).expect("apply");
        assert_eq!(reg.values.get("AutoGameModeEnabled"), Some(&RegValue::Dword(1)));
        assert_eq!(reg.values.get("AllowAutoGameMode"), Some(&RegValue::Dword(1)));
        let b = Backup::load();
        let saved = b.tweaks.get("game_mode").expect("backup created before writing");
        assert_eq!(saved.len(), 2);
        assert!(saved.iter().any(|e| e.name == "AutoGameModeEnabled" && e.original == Some(RegValue::Dword(0))));
        assert!(saved.iter().any(|e| e.name == "AllowAutoGameMode" && e.original.is_none()), "absence is recorded too");
        let h = history_for();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].status, history::HistoryStatus::Applied);
        assert!(h[0].restorable);
        assert!(
            h[0].original.contains("AutoGameModeEnabled = 0") && h[0].new_value.contains("AutoGameModeEnabled = 1"),
            "{:?}",
            h[0]
        );

        // 2. Rollback (Revert): exact originals back, backup gone, History updated.
        revert_on(&mut reg, "game_mode").expect("revert");
        assert_eq!(reg.values.get("AutoGameModeEnabled"), Some(&RegValue::Dword(0)));
        assert!(!reg.values.contains_key("AllowAutoGameMode"), "a value that didn't exist is deleted again");
        assert!(!Backup::load().has("game_mode"));
        assert_eq!(history_for()[0].status, history::HistoryStatus::Restored);
        // Reverting again is refused cleanly: nothing left to restore.
        assert!(revert_on(&mut reg, "game_mode").is_err());

        // 3. Failure part-way: earlier writes rolled back, no backup kept, no History entry.
        let mut failing = FakeReg { fail_write: vec!["AllowAutoGameMode"], ..Default::default() };
        failing.values.insert("AutoGameModeEnabled".into(), RegValue::Dword(0));
        let e = apply_targets(&mut failing, &ti, &targets).unwrap_err();
        assert!(e.contains("nothing was changed"), "{e}");
        assert_eq!(failing.values.get("AutoGameModeEnabled"), Some(&RegValue::Dword(0)), "A put back");
        assert!(!Backup::load().has("game_mode"), "a no-op apply leaves no backup");
        assert_eq!(history_for().len(), 1, "a failed apply is not recorded as applied");

        // 4. Failure where putting back also fails: the backup MUST stay, and
        //    a later Revert restores the originals from it.
        let mut stuck = FakeReg { fail_write: vec!["AllowAutoGameMode"], fail_restore: true, ..Default::default() };
        stuck.values.insert("AutoGameModeEnabled".into(), RegValue::Dword(0));
        let e = apply_targets(&mut stuck, &ti, &targets).unwrap_err();
        assert!(e.contains("couldn't be put back"), "{e}");
        assert_eq!(stuck.values.get("AutoGameModeEnabled"), Some(&RegValue::Dword(1)), "A is stuck at the new value");
        assert!(Backup::load().has("game_mode"), "backup kept for Revert");
        let mut healthy = FakeReg { values: stuck.values.clone(), ..Default::default() };
        revert_on(&mut healthy, "game_mode").expect("revert from the kept backup");
        assert_eq!(healthy.values.get("AutoGameModeEnabled"), Some(&RegValue::Dword(0)));
        assert!(!healthy.values.contains_key("AllowAutoGameMode"));
        assert!(!Backup::load().has("game_mode"));
    }

    /// The throwaway folder really replaces the real one for this test thread.
    #[test]
    fn scratch_data_dir_is_used_and_removed() {
        let dir = {
            let s = util::scratch_data_dir("dir-check");
            assert_eq!(util::data_dir(), s.0);
            assert!(!s.0.to_string_lossy().contains(r"AppData\Local\Warden"));
            s.0.clone()
        };
        assert!(!dir.exists(), "removed on drop");
        assert_ne!(util::data_dir(), dir);
    }

    fn three() -> Vec<RegTarget> {
        ["A", "B", "C"].iter().map(|n| t("HKLM", "P", n, RegValue::Dword(1))).collect()
    }

    #[test]
    fn partial_apply_failure_rolls_back_to_the_exact_previous_values() {
        let mut reg = FakeReg { fail_write: vec!["C"], ..Default::default() };
        reg.values.insert("A".into(), RegValue::Sz("orig".into())); // existed, other type
                                                                    // B did not exist before.
        let before = vec![Some(RegValue::Sz("orig".into())), None, None];
        let f = write_all_or_roll_back(&mut reg, &three(), &before).unwrap_err();
        assert!(f.rollback_errors.is_empty(), "{:?}", f.rollback_errors);
        assert_eq!(reg.values.get("A"), Some(&RegValue::Sz("orig".into())), "type and data restored");
        assert!(!reg.values.contains_key("B"), "absent value removed again");
        assert!(!reg.values.contains_key("C"));
        assert!(f.message().contains("nothing was changed"), "{}", f.message());
        // Success path writes everything in order, no rollback.
        let mut ok = FakeReg::default();
        write_all_or_roll_back(&mut ok, &three(), &[None, None, None]).unwrap();
        assert_eq!(ok.log, ["write A", "write B", "write C"]);
    }

    #[test]
    fn failed_rollback_is_reported_and_points_to_revert() {
        let mut reg = FakeReg { fail_write: vec!["B"], ..Default::default() };
        // A's rollback write will also fail.
        reg.fail_restore = true;
        let before = vec![Some(RegValue::Dword(7)), None, None];
        let f = write_all_or_roll_back(&mut reg, &three(), &before).unwrap_err();
        assert_eq!(f.rollback_errors.len(), 1, "{:?}", reg.log);
        let m = f.message();
        assert!(m.contains("couldn't be put back") && m.contains("Revert"), "{m}");
        assert!(!m.contains("nothing was changed"));
    }

    /// Targets of mixed kinds over a registry where A existed as a DWORD,
    /// B existed as a string (a different type from its target), C was absent.
    fn mixed() -> (Vec<RegTarget>, Vec<Option<RegValue>>) {
        let targets = vec![
            t("HKLM", "P", "A", RegValue::Dword(1)),
            t("HKLM", "P", "B", RegValue::Dword(1)),
            t("HKLM", "P", "C", RegValue::Sz("High".into())),
        ];
        let before = vec![Some(RegValue::Dword(5)), Some(RegValue::Sz("Normal".into())), None];
        (targets, before)
    }

    fn reg_with(before: &[Option<RegValue>]) -> FakeReg {
        let mut reg = FakeReg::default();
        for (name, v) in ["A", "B", "C"].iter().zip(before) {
            if let Some(v) = v {
                reg.values.insert(name.to_string(), v.clone());
            }
        }
        reg
    }

    #[test]
    fn every_failure_position_is_an_error_and_restores_exact_values_and_types() {
        let (targets, before) = mixed();
        for (k, failing) in ["A", "B", "C"].iter().enumerate() {
            let mut reg = reg_with(&before);
            let start = reg.values.clone();
            reg.fail_write = vec![failing];
            let f = write_all_or_roll_back(&mut reg, &targets, &before)
                .expect_err("a failed write must never be reported as success");
            if k > 0 {
                // The failure came after at least one setting was really changed.
                assert!(reg.log.iter().any(|l| l == "write A"), "{:?}", reg.log);
            }
            assert!(f.rollback_errors.is_empty(), "position {k}: {:?}", f.rollback_errors);
            // Same values, same types (Dword stays Dword, Sz stays Sz), absent stays absent.
            assert_eq!(reg.values, start, "position {k}: {:?}", reg.log);
            assert!(f.message().contains("nothing was changed"), "{}", f.message());
            // Nothing after the failing target was attempted.
            let fail_at = reg.log.iter().position(|l| l.starts_with("FAIL")).unwrap();
            for later in &targets[k + 1..] {
                assert!(!reg.log[..fail_at].contains(&format!("write {}", later.name)), "{:?}", reg.log);
            }
        }
    }

    #[test]
    fn first_write_failure_changes_nothing_and_needs_no_rollback() {
        let (targets, before) = mixed();
        let mut reg = reg_with(&before);
        let start = reg.values.clone();
        reg.fail_write = vec!["A"];
        let f = write_all_or_roll_back(&mut reg, &targets, &before).unwrap_err();
        assert_eq!(reg.log, ["FAIL A"], "no other write or delete");
        assert_eq!(reg.values, start);
        assert!(f.rollback_errors.is_empty());
    }

    #[test]
    fn failed_rollback_delete_is_reported_never_as_success() {
        // A did not exist; it is written, then B fails, then deleting A fails.
        let targets = three();
        let before = vec![None, None, None];
        let mut reg = FakeReg { fail_write: vec!["B"], fail_delete: true, ..Default::default() };
        let f = write_all_or_roll_back(&mut reg, &targets, &before).unwrap_err();
        assert_eq!(f.rollback_errors.len(), 1, "{:?}", reg.log);
        let m = f.message();
        assert!(m.contains("couldn't be put back") && m.contains("Revert"), "{m}");
        assert!(!m.contains("nothing was changed"), "{m}");
    }

    #[test]
    fn backup_is_kept_whenever_the_rollback_failed() {
        let clean = WriteFailure { error: "x".into(), rollback_errors: vec![] };
        let dirty = WriteFailure { error: "x".into(), rollback_errors: vec!["A: denied".into()] };
        assert!(drop_backup_after_failure(&clean, false), "nothing changed, backup was new: drop it");
        assert!(!drop_backup_after_failure(&clean, true), "an older backup is never dropped");
        assert!(!drop_backup_after_failure(&dirty, false), "Revert needs the originals");
        assert!(!drop_backup_after_failure(&dirty, true));
    }

    #[test]
    fn plan_names() {
        let list = "Existing Power Schemes (* Active)\n-----------------------------------\n\
                    Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Ausbalanciert)\n\
                    Power Scheme GUID: 8C5E7FDA-e8bf-4a96-9a85-a6e23a8c635c  (High performance) *\n";
        assert_eq!(plan_name_from_list(list, BALANCED_GUID).as_deref(), Some("Ausbalanciert"));
        assert_eq!(plan_name_from_list(list, HIGH_PERF_GUID).as_deref(), Some("High performance"));
        assert_eq!(plan_name_from_list(list, ULTIMATE_GUID), None);
    }

    /// C3 for real, in Windows Sandbox only (administrator): Warden sets the
    /// high-performance plan, the user picks Balanced, Revert keeps Balanced
    /// and still deletes Warden's copy of the plan.
    #[test]
    #[ignore = "changes the active power plan; run elevated in Windows Sandbox"]
    fn e2e_power_plan_revert_keeps_a_later_choice() {
        let _d = util::scratch_data_dir("e2e-plan-c3");
        let start = active_scheme().unwrap();
        powercfg(&["-setactive", BALANCED_GUID]).unwrap();
        apply("power_plan").unwrap();
        let created = Backup::load().extras.get(EXTRA_CREATED_PLAN).cloned();
        assert!(created.is_some(), "a copy of Ultimate Performance was made");
        powercfg(&["-setactive", BALANCED_GUID]).unwrap();
        revert("power_plan").unwrap();
        assert_eq!(active_scheme().unwrap(), BALANCED_GUID, "the user's choice is kept");
        assert!(!plan_in(&plan_list(&mut powercfg).unwrap(), &created.unwrap()), "Warden's copy is deleted");
        assert!(!has_backup("power_plan"), "no longer managed");
        let _ = powercfg(&["-setactive", &start]);
    }

    const COPY: &str = "11111111-2222-3333-4444-555555555555";
    const MINE: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

    /// Windows' power plans in memory. `fail`: commands that fail.
    struct Plans {
        active: String,
        list: Vec<(String, String)>,
        fail: Vec<&'static str>,
    }

    impl Plans {
        /// The user's own plan was active; Warden's copy is now.
        fn after_warden() -> (Plans, Backup) {
            let plan = |g: &str, n: &str| (g.to_string(), n.to_string());
            let list = vec![plan(BALANCED_GUID, "Balanced"), plan(MINE, "Mine"), plan(COPY, "Ultimate Performance")];
            let mut b = Backup::default();
            b.extras.insert(EXTRA_PREV_PLAN.into(), MINE.into());
            b.extras.insert(EXTRA_CREATED_PLAN.into(), COPY.into());
            b.tweaks.insert("power_plan".into(), vec![]);
            (Plans { active: COPY.into(), list, fail: vec![] }, b)
        }
        fn run(&mut self, args: &[&str]) -> Result<String, String> {
            if self.fail.contains(&args[0]) {
                return Err(format!("{}: the RPC server is busy", args[0]));
            }
            match args {
                ["/list"] => Ok(self.list.iter().map(|(g, n)| format!("Power Scheme GUID: {g}  ({n})\n")).collect()),
                ["/getactivescheme"] => Ok(format!("Power Scheme GUID: {}  (x)\n", self.active)),
                ["-setactive", g] => {
                    self.active = g.to_string();
                    Ok(String::new())
                }
                ["-delete", g] => {
                    self.list.retain(|(x, _)| x != g);
                    Ok(String::new())
                }
                _ => panic!("{args:?}"),
            }
        }
        fn revert(&mut self, b: &mut Backup) -> Result<(), String> {
            power_plan_revert_with(&mut |a| self.run(a), b, Some("Ultimate Performance"), |_| Ok(()))
        }
        fn has_copy(&self) -> bool {
            self.list.iter().any(|(g, _)| g == COPY)
        }
    }

    /// A question Windows can't answer right now never counts as "your plan
    /// is gone": nothing changes and the record stays for the next try.
    #[test]
    fn a_power_plan_undo_keeps_its_record_while_windows_cant_answer() {
        for failing in ["/list", "/getactivescheme", "-setactive"] {
            let (mut pc, mut b) = Plans::after_warden();
            pc.fail = vec![failing];
            let e = pc.revert(&mut b).unwrap_err();
            assert_eq!(pc.active, COPY, "{failing}: {e}");
            assert!(pc.has_copy() && b.has("power_plan") && b.extras.contains_key(EXTRA_PREV_PLAN), "{failing}");
            pc.fail.clear();
            pc.revert(&mut b).unwrap();
            assert!(pc.active == MINE && !pc.has_copy() && !b.has("power_plan"));
        }
        // The plan is really gone: Balanced, and the user is told.
        let (mut pc, mut b) = Plans::after_warden();
        pc.list.retain(|(g, _)| g != MINE);
        assert!(pc.revert(&mut b).unwrap_err().contains("switched to Balanced"));
        assert!(pc.active == BALANCED_GUID && !b.has("power_plan"));
        // Another plan chosen since stays.
        let (mut pc, mut b) = Plans::after_warden();
        pc.active = BALANCED_GUID.into();
        assert!(pc.revert(&mut b).unwrap_err().contains("left it as it is: Balanced"));
        assert!(pc.active == BALANCED_GUID && !pc.has_copy());
    }

    /// Windows refuses to start the new plan: its copy and record go, unless
    /// something isn't as it was.
    #[test]
    fn a_power_plan_that_cant_be_started_leaves_nothing_behind() {
        let start = |pc: &mut Plans, b: &mut Backup, first| {
            plan_not_started(&mut |a| pc.run(a), b, MINE, first, "refused\r\n", |_| Ok(()))
        };
        let (mut pc, mut b) = Plans::after_warden();
        pc.active = MINE.into();
        assert_eq!(start(&mut pc, &mut b, true), "refused. Your power plan is as it was.");
        assert!(!pc.has_copy() && !b.has("power_plan") && b.extras.is_empty());
        for (active, first, fail) in [(MINE, false, None), (COPY, true, None), (MINE, true, Some("-delete"))] {
            let (mut pc, mut b) = Plans::after_warden();
            pc.active = active.into();
            pc.fail.extend(fail);
            let e = start(&mut pc, &mut b, first);
            assert!(e.contains("Revert") && b.has("power_plan") && pc.has_copy(), "{e}");
        }
    }

    /// The PC lost power around a write. Before it: nothing to undo. After it:
    /// the original goes back, but never over a value chosen since.
    #[test]
    fn a_change_cut_off_around_its_write_is_undone_correctly() {
        const ID: &str = "hags";
        let targets = [t("HKLM", GD, "HwSchMode", RegValue::Dword(2))];
        for (now, back) in [(1, 1), (2, 1), (3, 3)] {
            let mut reg = FakeReg::default();
            reg.values.insert("HwSchMode".into(), RegValue::Dword(1));
            let mut b = Backup::default();
            record_originals(&mut b, &mut reg, ID, &targets).unwrap();
            b.note_planned(ID, &[("HKLM", GD, "HwSchMode", &targets[0].value)]);
            reg.values.insert("HwSchMode".into(), RegValue::Dword(now));
            let r = revert_registry_records(&mut b, &mut reg, ID);
            assert_eq!(r.is_err(), now == 3, "{r:?}");
            assert_eq!(reg.values["HwSchMode"], RegValue::Dword(back));
            assert!(!b.has(ID));
        }
    }

    #[test]
    fn power_plan_chosen_after_warden_is_kept() {
        let copy = "11111111-2222-3333-4444-555555555555";
        assert!(!plan_changed_since_write(copy, copy));
        assert!(!plan_changed_since_write(&copy.to_uppercase(), copy), "case doesn't matter");
        assert!(plan_changed_since_write(BALANCED_GUID, copy), "the user went back to Balanced");
        assert!(!plan_changed_since_write(HIGH_PERF_GUID, HIGH_PERF_GUID));
        assert!(plan_changed_since_write(ULTIMATE_GUID, HIGH_PERF_GUID));
    }

    #[test]
    fn crash_left_power_plan_copy_is_found_only_when_unambiguous() {
        let before = format!("{BALANCED_GUID},{HIGH_PERF_GUID}");
        let copy = "11111111-2222-3333-4444-555555555555";
        let other = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let line = |g: &str, n: &str| format!("Power Scheme GUID: {g}  ({n})\n");
        let base = format!("{}{}", line(BALANCED_GUID, "Balanced"), line(HIGH_PERF_GUID, "High performance"));
        let name = Some("Ultimate Performance");
        // One new plan with the Ultimate name: Warden's copy.
        let list = format!("{base}{}", line(copy, "Ultimate Performance"));
        assert_eq!(orphan_copy(&before, &list, name).as_deref(), Some(copy));
        // Same, GUIDs in another case.
        assert_eq!(orphan_copy(&before.to_uppercase(), &list, name).as_deref(), Some(copy));
        // A new plan with another name is the user's, never adopted.
        let list = format!("{base}{}", line(other, "My plan"));
        assert_eq!(orphan_copy(&before, &list, name), None);
        // Two new plans: ambiguous, left alone.
        let list = format!("{base}{}{}", line(copy, "Ultimate Performance"), line(other, "Ultimate Performance"));
        assert_eq!(orphan_copy(&before, &list, name), None);
        // No new plan (the crash came before duplicating), or the name unknown.
        assert_eq!(orphan_copy(&before, &base, name), None);
        let list = format!("{base}{}", line(copy, "Ultimate Performance"));
        assert_eq!(orphan_copy(&before, &list, None), None);
        // The Ultimate plan itself, now listed, isn't a copy.
        let list = format!("{base}{}", line(ULTIMATE_GUID, "Ultimate Performance"));
        assert_eq!(orphan_copy(&before, &list, name), None);
    }

    #[test]
    fn change_description() {
        let targets = vec![
            t("HKCU", r"System\GameConfigStore", "GameDVR_Enabled", RegValue::Dword(0)),
            t("HKCU", r"Software\X\GameDVR", "AppCaptureEnabled", RegValue::Dword(0)),
        ];
        let backed = vec![backup::RegEntry {
            device: None,
            root: "HKCU".into(),
            path: r"System\GameConfigStore".into(),
            name: "GameDVR_Enabled".into(),
            original: Some(RegValue::Dword(1)),
            written: None,
            origin: None,
        }];
        let (o, n) = describe_change(&targets, &backed);
        assert_eq!(o, "GameDVR_Enabled = 1; AppCaptureEnabled = (unknown)");
        assert_eq!(n, "GameDVR_Enabled = 0; AppCaptureEnabled = 0");

        let nagle = vec![
            t("HKLM", r"X\Interfaces\{A}", "TCPNoDelay", RegValue::Dword(1)),
            t("HKLM", r"X\Interfaces\{B}", "TCPNoDelay", RegValue::Dword(1)),
        ];
        let backed: Vec<backup::RegEntry> = nagle
            .iter()
            .map(|t| backup::RegEntry {
                device: None,
                root: t.root.into(),
                path: t.path.clone(),
                name: t.name.into(),
                original: None,
                written: None,
                origin: None,
            })
            .collect();
        let (o, _) = describe_change(&nagle, &backed);
        assert_eq!(o, r"{A}\TCPNoDelay = (not set); {B}\TCPNoDelay = (not set)");
    }

    // ---- v0.5 ----

    #[test]
    fn settings_string_edits_touch_only_one_entry() {
        assert_eq!(kv_get("A=1;SwapEffectUpgradeEnable=0;B=2;", SWAP_KEY), Some("0"));
        assert_eq!(kv_get("", SWAP_KEY), None);
        assert_eq!(kv_set("", SWAP_KEY, Some("1")), "SwapEffectUpgradeEnable=1;");
        assert_eq!(
            kv_set("VRROptimizeEnable=0;", SWAP_KEY, Some("1")),
            "VRROptimizeEnable=0;SwapEffectUpgradeEnable=1;"
        );
        assert_eq!(kv_set("AutoHDREnable=1", SWAP_KEY, Some("1")), "AutoHDREnable=1;SwapEffectUpgradeEnable=1;");
        assert_eq!(
            kv_set("A=1;SwapEffectUpgradeEnable=0;B=2;", SWAP_KEY, Some("1")),
            "A=1;SwapEffectUpgradeEnable=1;B=2;"
        );
        assert_eq!(kv_set("A=1;SwapEffectUpgradeEnable=1;B=2;", SWAP_KEY, None), "A=1;B=2;");
        assert_eq!(kv_set("A=1;", SWAP_KEY, None), "A=1;", "removing a missing key changes nothing");
    }

    #[test]
    fn windowed_status_never_guesses_off() {
        assert_eq!(windowed_status_from(None), Status::WindowsDefault);
        assert_eq!(windowed_status_from(Some("VRROptimizeEnable=0;")), Status::WindowsDefault);
        assert_eq!(windowed_status_from(Some("SwapEffectUpgradeEnable=1;")), Status::Applied);
        // Windows 10 and Windows 11 21H2 don't have the setting.
        for build in [19045, 22000] {
            assert_eq!(windowed_on_build(Status::WindowsDefault, Some(build)), Status::Unsupported);
            assert_eq!(windowed_on_build(Status::NotApplied, Some(build)), Status::Unsupported);
            assert_eq!(windowed_on_build(Status::Applied, Some(build)), Status::Applied, "can still be undone");
        }
        assert_eq!(windowed_on_build(Status::WindowsDefault, Some(22621)), Status::WindowsDefault);
        assert_eq!(windowed_on_build(Status::WindowsDefault, None), Status::WindowsDefault);
        assert_eq!(windowed_status_from(Some("SwapEffectUpgradeEnable=0;")), Status::NotApplied);
    }

    #[test]
    fn windowed_revert_restores_exactly_or_only_its_own_entry() {
        use WindowedRevert::*;
        // Nothing else changed: exact original (including no trailing ';').
        assert_eq!(
            windowed_revert_plan(Some("AutoHDREnable=1"), Some("AutoHDREnable=1;SwapEffectUpgradeEnable=1;")),
            Exact
        );
        assert_eq!(windowed_revert_plan(None, Some("SwapEffectUpgradeEnable=1;")), Exact);
        // The user changed another preference in Settings afterwards: keep it.
        assert_eq!(
            windowed_revert_plan(
                Some("SwapEffectUpgradeEnable=0;"),
                Some("SwapEffectUpgradeEnable=1;AutoHDREnable=1;")
            ),
            Merge(Some("SwapEffectUpgradeEnable=0;AutoHDREnable=1;".into()))
        );
        assert_eq!(
            windowed_revert_plan(None, Some("SwapEffectUpgradeEnable=1;AutoHDREnable=1;")),
            Merge(Some("AutoHDREnable=1;".into()))
        );
        // Warden's own entry was changed outside Warden: never overwritten.
        assert_eq!(windowed_revert_plan(None, Some("SwapEffectUpgradeEnable=0;")), ChangedOutside);
        assert_eq!(windowed_revert_plan(Some("A=1;"), None), ChangedOutside, "value deleted outside Warden");
    }

    #[test]
    fn nic_status_uses_the_value_in_effect() {
        let s =
            |v: &[Option<&str>]| nic_status_from(&v.iter().map(|x| x.map(String::from)).collect::<Vec<_>>(), &[], "0");
        assert_eq!(s(&[]), Status::Unsupported, "no capable adapter is not 'not applied'");
        assert_eq!(s(&[Some("0")]), Status::Applied);
        assert_eq!(s(&[Some("1"), Some("0")]), Status::Partial);
        assert_eq!(s(&[Some("1")]), Status::NotApplied);
        assert_eq!(s(&[None]), Status::NotApplied, "no value and no default is not proof of 0");
    }

    // ---- 0.8.1: adapters in use (connected now), for nagle_off and the adapter tweaks ----

    const ETH: &str = "{11111111-AAAA-BBBB-CCCC-000000000001}";
    const WIFI: &str = "{22222222-AAAA-BBBB-CCCC-000000000002}";
    const HOTSPOT: &str = "{33333333-AAAA-BBBB-CCCC-000000000003}";

    fn if_path(guid: &str) -> String {
        format!(r"{TCPIP_INTERFACES}\{guid}")
    }

    /// Fake registry keyed by path and name (FakeReg keys by name only, and
    /// these tests need one value per adapter).
    #[derive(Default)]
    struct PathReg(std::collections::HashMap<(String, String), RegValue>, /** Adapters can't be listed. */ bool);

    impl RegWrite for PathReg {
        fn write(&mut self, _: &str, path: &str, name: &str, value: &RegValue) -> Result<(), String> {
            self.0.insert((path.to_lowercase(), name.to_string()), value.clone());
            Ok(())
        }
        fn delete(&mut self, _: &str, path: &str, name: &str) -> Result<(), String> {
            self.0.remove(&(path.to_lowercase(), name.to_string()));
            Ok(())
        }
    }

    impl RegIo for PathReg {
        fn read(&mut self, _: &str, path: &str, name: &str) -> Result<Option<RegValue>, String> {
            Ok(self.0.get(&(path.to_lowercase(), name.to_string())).cloned())
        }
        fn key_exists(&mut self, _: &str, path: &str) -> Result<bool, String> {
            Ok(self.0.keys().any(|(p, _)| *p == path.to_lowercase()))
        }
        fn adapter_key(&mut self, id: &str) -> Result<Option<String>, String> {
            if self.1 {
                return Err("access denied".into());
            }
            let own = RegValue::Sz(id.into());
            Ok(self.0.iter().find(|((_, n), v)| n == "NetCfgInstanceId" && **v == own).map(|((p, _), _)| p.clone()))
        }
    }

    /// Windows gave the adapters' driver keys other numbers (here: swapped):
    /// each one's own original goes back to it, and no new one is recorded.
    #[test]
    fn a_driver_setting_follows_its_adapter_to_another_number() {
        const ID: &str = "nic_eee_off";
        let sz = |s: &str| RegValue::Sz(s.into());
        let key = |n: &str| format!(r"{}\{n}", crate::hw::NET_CLASS);
        let (a, b_key) = (key("0007"), key("0012"));
        let targets = [t("HKLM", &a, "*EEE", sz("0")), t("HKLM", &b_key, "*EEE", sz("0"))];
        let mut reg = PathReg::default();
        let mut put = |path: &str, adapter: &str, eee: &str| {
            reg.write("HKLM", path, "NetCfgInstanceId", &sz(adapter)).unwrap();
            reg.write("HKLM", path, "*EEE", &sz(eee)).unwrap();
            reg = PathReg(std::mem::take(&mut reg.0), false);
        };
        put(&a, ETH, "1");
        put(&b_key, WIFI, "3");
        let mut b = Backup::default();
        record_originals(&mut b, &mut reg, ID, &targets).unwrap();
        let w = sz("0");
        b.note_written(ID, &[("HKLM", a.as_str(), "*EEE", &w), ("HKLM", b_key.as_str(), "*EEE", &w)]);
        for (path, adapter) in [(&a, WIFI), (&b_key, ETH)] {
            reg.write("HKLM", path, "NetCfgInstanceId", &sz(adapter)).unwrap();
            reg.write("HKLM", path, "*EEE", &w).unwrap();
        }
        // Applied again: the same two records, at the new numbers.
        record_originals(&mut b, &mut reg, ID, &targets).unwrap();
        assert_eq!(b.tweaks[ID].len(), 2);
        // Windows can't say where they are now: nothing changes, both stay.
        for e in b.tweaks.get_mut(ID).unwrap() {
            e.path = key("0020");
        }
        reg.1 = true;
        assert!(revert_registry_records(&mut b, &mut reg, ID).unwrap_err().contains("nothing was changed"));
        assert!(record_originals(&mut b, &mut reg, ID, &targets).is_err());
        assert_eq!((b.tweaks[ID].len(), reg.read("HKLM", &a, "*EEE").unwrap()), (2, Some(sz("0"))));
        reg.1 = false;
        revert_registry_records(&mut b, &mut reg, ID).unwrap();
        assert_eq!(reg.read("HKLM", &a, "*EEE").unwrap(), Some(sz("3")));
        assert_eq!(reg.read("HKLM", &b_key, "*EEE").unwrap(), Some(sz("1")));

        // A record of Warden 0.9.0 (no adapter noted) gets it at the next
        // change, only while the value is still Warden's.
        for (now, noted) in [("0", Some(WIFI)), ("2", None)] {
            let mut b = Backup::default();
            record_originals(&mut b, &mut reg, ID, &targets[..1]).unwrap();
            b.note_written(ID, &[("HKLM", a.as_str(), "*EEE", &w)]);
            b.tweaks.get_mut(ID).unwrap()[0].device = None;
            reg.write("HKLM", &a, "*EEE", &sz(now)).unwrap();
            let mut updated = b.clone();
            record_originals(&mut b, &mut reg, ID, &targets[..1]).unwrap();
            assert_eq!(b.tweaks[ID][0].device.as_deref(), noted);
            // The update to this version notes it as well.
            assert_eq!(note_adapters(&mut updated, &mut reg), noted.is_some());
            assert_eq!(updated.tweaks[ID][0].device.as_deref(), noted);
        }
    }

    /// A network adapter's driver settings belong to that adapter: its key
    /// number (`0007`) can be given to another one later.
    #[test]
    fn a_driver_setting_is_only_put_back_on_its_own_adapter() {
        const ID: &str = "nic_eee_off";
        let key = format!(r"{}\0007", crate::hw::NET_CLASS);
        let sz = |s: &str| RegValue::Sz(s.into());
        let target = [t("HKLM", &key, "*EEE", sz("0"))];
        let applied = |reg: &mut PathReg, b: &mut Backup| {
            record_originals(b, reg, ID, &target).unwrap();
            reg.write("HKLM", &key, "*EEE", &sz("0")).unwrap();
            b.note_written(ID, &[("HKLM", key.as_str(), "*EEE", &sz("0"))]);
        };
        let now = |reg: &mut PathReg| reg.read("HKLM", &key, "*EEE").unwrap();

        // The same adapter: put back.
        let (mut reg, mut b) = (PathReg::default(), Backup::default());
        reg.write("HKLM", &key, "NetCfgInstanceId", &sz(ETH)).unwrap();
        reg.write("HKLM", &key, "*EEE", &sz("1")).unwrap();
        applied(&mut reg, &mut b);
        assert_eq!(b.tweaks[ID][0].device.as_deref(), Some(ETH));
        assert!(serde_json::to_string(&b).unwrap().contains(ETH), "the adapter is saved with the record");
        let mut same = b.clone();
        revert_registry_records(&mut same, &mut reg, ID).unwrap();
        assert_eq!(now(&mut reg), Some(sz("1")));

        // Another adapter has the number now, with the same value: left alone.
        reg.write("HKLM", &key, "*EEE", &sz("0")).unwrap();
        reg.write("HKLM", &key, "NetCfgInstanceId", &sz(WIFI)).unwrap();
        let mut other = b.clone();
        let e = revert_registry_records(&mut other, &mut reg, ID).unwrap_err();
        assert!(e.contains("removed or replaced"), "{e}");
        assert_eq!(now(&mut reg), Some(sz("0")), "the other adapter's own setting stays");
        assert!(!other.has(ID), "nothing left to undo");
        // Turning it on there records that adapter's own original.
        reg.write("HKLM", &key, "*EEE", &sz("3")).unwrap();
        applied(&mut reg, &mut b);
        assert_eq!(b.tweaks[ID].len(), 1);
        assert_eq!((b.tweaks[ID][0].device.as_deref(), &b.tweaks[ID][0].original), (Some(WIFI), &Some(sz("3"))));

        // The key is gone: nothing is recreated, also for records without an adapter id.
        for device in [Some(WIFI.to_string()), None] {
            let mut empty = PathReg::default();
            let mut b = b.clone();
            b.tweaks.get_mut(ID).unwrap()[0].device = device;
            let e = revert_registry_records(&mut b, &mut empty, ID).unwrap_err();
            assert!(e.contains("removed or replaced"), "{e}");
            assert!(empty.0.is_empty() && !b.has(ID));
        }
    }

    /// A service Warden changed was removed since (a Windows update, an
    /// uninstall): the undo says so, writes nothing and lets go of the record.
    #[test]
    fn undo_of_a_removed_service_finishes() {
        let (id, name) = crate::debloat::CATALOGUE
            .iter()
            .find_map(|i| match i.kind {
                crate::debloat::Kind::Service { names, .. } => Some((i.id, names[0])),
                _ => None,
            })
            .unwrap();
        let path = format!(r"SYSTEM\CurrentControlSet\Services\{name}");
        let mut b = Backup::default();
        let mut e = moved(&path, "Start", Some(RegValue::Dword(2)));
        e.written = Some(RegValue::Dword(4));
        e.origin = Some(backup::Origin::Current);
        b.tweaks.insert(id.into(), vec![e.clone()]);
        let mut gone = FakeReg { key_gone: true, ..Default::default() };
        let r = revert_registry_records(&mut b, &mut gone, id).unwrap_err();
        assert!(r.contains("no longer on this PC"), "{r}");
        assert!(gone.log.is_empty() && !b.has(id));
        // Still there: put back, whether or not this PC lists it now.
        b.tweaks.insert(id.into(), vec![e]);
        let mut reg = FakeReg::default();
        reg.values.insert("Start".into(), RegValue::Dword(4));
        revert_registry_records(&mut b, &mut reg, id).unwrap();
        assert_eq!(reg.values.get("Start"), Some(&RegValue::Dword(2)));
        // The helper undoes it without asking this PC's service list, and
        // still refuses everything per-user.
        assert!(!revert_touches_user_hive(id));
        for id in ["nagle_off", "nic_rss_on", "nic_eee_off", "nic_im_off", "hags"] {
            assert!(!revert_touches_user_hive(id), "{id}");
        }
        for id in ["game_mode", "windowed_opt", r"gpu_pref:C:\x.exe"] {
            assert!(revert_touches_user_hive(id), "{id}");
        }
        // Only the service's own start type.
        assert!(!restore_target_allowed(id, "HKLM", &path, "ImagePath"));
        assert!(!restore_target_allowed(id, "HKCU", &path, "Start"));
        assert!(!restore_target_allowed(id, "HKLM", r"SYSTEM\CurrentControlSet\Services\WinDefend", "Start"));
    }

    impl PathReg {
        fn ack(&self, guid: &str) -> Option<RegValue> {
            self.0.get(&(if_path(guid).to_lowercase(), "TcpAckFrequency".to_string())).cloned()
        }
    }

    /// nagle_off's status with these interfaces connected and these changed by Warden.
    fn nagle(reg: &mut PathReg, connected: &[&str], changed: &[&str]) -> Status {
        let configured = vec![ETH.to_lowercase(), WIFI.to_lowercase(), HOTSPOT.to_lowercase()];
        let up: Vec<String> = connected.iter().map(|s| s.to_string()).collect();
        let in_use: Vec<String> = in_use(configured, &up).iter().map(|g| if_path(g)).collect();
        let changed: Vec<String> = changed.iter().map(|g| if_path(g)).collect();
        nagle_status_from(&in_use, &changed, |p| reg.read("HKLM", p, "TcpAckFrequency"))
    }

    /// The bug-hunt case: an old phone hotspot's interface keeps its DHCP
    /// lease (172.20.10.5) after disconnecting. It isn't in use, so Apply
    /// doesn't write to it and it doesn't make the status Partial.
    #[test]
    fn a_stale_lease_adapter_is_not_in_use() {
        let configured = vec![ETH.to_lowercase(), HOTSPOT.to_lowercase()];
        assert_eq!(in_use(configured.clone(), &[ETH.to_string()]), vec![ETH.to_lowercase()], "GUID case ignored");
        assert!(in_use(configured, &[]).is_empty(), "nothing connected: nothing in use");
        let mut reg = PathReg::default();
        reg.write("HKLM", &if_path(ETH), "TcpAckFrequency", &RegValue::Dword(1)).unwrap();
        assert_eq!(nagle(&mut reg, &[ETH], &[ETH]), Status::Applied, "the hotspot lacks the value but isn't judged");
        assert_eq!(nagle(&mut reg, &[], &[]), Status::Unknown, "no adapter at all, no backup: as before");
    }

    /// Applied on Wi-Fi, now on a cable: the switch shows it off, but nothing
    /// undid Warden's change.
    #[test]
    fn a_change_is_judged_on_the_adapter_it_was_made_on() {
        let entry = |path: String, name: &str, device: Option<&str>| backup::RegEntry {
            device: device.map(String::from),
            root: "HKLM".into(),
            path,
            name: name.into(),
            original: None,
            written: None,
            origin: None,
        };
        let one = RegValue::Dword(1);
        let class = |n: &str| format!(r"{}\{n}", crate::hw::NET_CLASS);
        let mut reg = PathReg::default();
        for (n, id) in [("0001", ETH), ("0002", WIFI), ("0003", HOTSPOT)] {
            reg.write("HKLM", &class(n), "NetCfgInstanceId", &RegValue::Sz(id.into())).unwrap();
        }
        reg.write("HKLM", &if_path(WIFI), "TcpAckFrequency", &one).unwrap();
        let mut b = Backup::default();
        b.tweaks.insert("nagle_off".into(), vec![entry(if_path(WIFI), "TcpAckFrequency", None)]);
        let now = nagle(&mut reg, &[ETH], &[WIFI]);
        assert_eq!(now, Status::NotApplied);
        let other = (Status::Applied, Some(Elsewhere::OtherAdapter));
        assert_eq!(recorded_adapters(&b, &mut reg, "nagle_off", now), other);
        // Both connected.
        let now = nagle(&mut reg, &[ETH, WIFI], &[WIFI]);
        assert_eq!(now, Status::Partial);
        let some = (Status::Applied, Some(Elsewhere::NotEveryAdapter));
        assert_eq!(recorded_adapters(&b, &mut reg, "nagle_off", now), some);
        // Undone on the adapter itself: a real change.
        reg.write("HKLM", &if_path(WIFI), "TcpAckFrequency", &RegValue::Dword(2)).unwrap();
        assert_eq!(recorded_adapters(&b, &mut reg, "nagle_off", Status::NotApplied), (Status::NotApplied, None));
        // A second changed adapter still has it.
        reg.write("HKLM", &if_path(HOTSPOT), "TcpAckFrequency", &one).unwrap();
        b.tweaks.get_mut("nagle_off").unwrap().push(entry(if_path(HOTSPOT), "TcpAckFrequency", None));
        assert_eq!(recorded_adapters(&b, &mut reg, "nagle_off", Status::NotApplied), (Status::Partial, None));
        // Neither adapter is in the PC any more.
        let mut empty = PathReg::default();
        let gone = (Status::Unsupported, Some(Elsewhere::AdapterGone));
        assert_eq!(recorded_adapters(&b, &mut empty, "nagle_off", Status::NotApplied), gone);
        // Reinstalled: the old TCP/IP key and Warden's value in it stay behind.
        empty.write("HKLM", &if_path(WIFI), "TcpAckFrequency", &one).unwrap();
        assert_eq!(recorded_adapters(&b, &mut empty, "nagle_off", Status::NotApplied), gone);

        // A driver keyword follows its adapter to another key number; the
        // adapter that took the old number isn't mistaken for it.
        let sz = |s: &str| RegValue::Sz(s.into());
        let mut reg = PathReg::default();
        for (n, id, eee) in [("0007", ETH, "1"), ("0012", WIFI, "0")] {
            reg.write("HKLM", &class(n), "NetCfgInstanceId", &sz(id)).unwrap();
            reg.write("HKLM", &class(n), "*EEE", &sz(eee)).unwrap();
        }
        b.tweaks.insert("nic_eee_off".into(), vec![entry(class("0007"), "*EEE", Some(WIFI))]);
        assert_eq!(recorded_adapters(&b, &mut reg, "nic_eee_off", Status::NotApplied), other);
        b.tweaks.insert("nic_eee_off".into(), vec![entry(class("0007"), "*EEE", Some(HOTSPOT))]);
        assert_eq!(recorded_adapters(&b, &mut reg, "nic_eee_off", Status::NotApplied), gone);
        // Not a per-adapter setting: as it was.
        assert_eq!(recorded_adapters(&b, &mut reg, "game_mode", Status::NotApplied), (Status::NotApplied, None));
    }

    /// Warden changed Ethernet and Wi-Fi; Wi-Fi disconnects. The status stays
    /// Applied (judged over Ethernet), the backup still holds Wi-Fi, and Revert
    /// restores both: Revert never looks at link state.
    #[test]
    fn a_changed_adapter_that_disconnects_is_not_partial_and_is_reverted() {
        let mut reg = PathReg::default();
        let entry = |guid: &str| backup::RegEntry {
            device: None,
            root: "HKLM".into(),
            path: if_path(guid),
            name: "TcpAckFrequency".into(),
            original: None,
            written: Some(RegValue::Dword(1)),
            origin: None,
        };
        for g in [ETH, WIFI] {
            reg.write("HKLM", &if_path(g), "TcpAckFrequency", &RegValue::Dword(1)).unwrap();
        }
        let mut b = Backup::default();
        b.tweaks.insert("nagle_off".into(), vec![entry(ETH), entry(WIFI)]);
        // Wi-Fi disconnected: judged over Ethernet only.
        assert_eq!(nagle(&mut reg, &[ETH], &[ETH, WIFI]), Status::Applied);
        // Even if the disconnected adapter's value were gone, it isn't judged.
        reg.delete("HKLM", &if_path(WIFI), "TcpAckFrequency").unwrap();
        assert_eq!(nagle(&mut reg, &[ETH], &[ETH, WIFI]), Status::Applied);
        reg.write("HKLM", &if_path(WIFI), "TcpAckFrequency", &RegValue::Dword(1)).unwrap();
        // Revert while Wi-Fi is still disconnected: both originals (absent) restored.
        revert_registry_records(&mut b, &mut reg, "nagle_off").expect("revert");
        assert_eq!(reg.ack(ETH), None, "Ethernet restored");
        assert_eq!(reg.ack(WIFI), None, "the disconnected Wi-Fi restored too");
        assert!(!b.has("nagle_off"), "nothing left to restore");
        // The adapter tweaks: same rule.
        let sz = |s: &str| Some(RegValue::Sz(s.into()));
        assert_eq!(nic_status_from(&[Some("0".into())], &[], "0"), Status::Applied, "in use only");
        assert_eq!(nic_status_from(&[], &[sz("0"), Some(RegValue::Dword(0))], "0"), Status::Applied, "offline");
        assert_eq!(nic_status_from(&[], &[sz("1")], "0"), Status::NotApplied, "changed back outside Warden");
    }

    /// Wi-Fi drops and reconnects: the status doesn't flip. With nothing
    /// connected it is judged over the adapters Warden changed, so an offline
    /// PC still shows the change and its switch can undo it.
    #[test]
    fn wifi_reconnecting_does_not_flip_the_status() {
        let mut reg = PathReg::default();
        for g in [ETH, WIFI] {
            reg.write("HKLM", &if_path(g), "TcpAckFrequency", &RegValue::Dword(1)).unwrap();
        }
        let changed = [ETH, WIFI];
        assert_eq!(nagle(&mut reg, &[ETH, WIFI], &changed), Status::Applied, "both connected");
        assert_eq!(nagle(&mut reg, &[ETH], &changed), Status::Applied, "Wi-Fi dropped");
        assert_eq!(nagle(&mut reg, &[ETH, WIFI], &changed), Status::Applied, "Wi-Fi back");
        assert_eq!(nagle(&mut reg, &[], &changed), Status::Applied, "offline: Warden's change still shown");
        assert_eq!(nagle(&mut reg, &[WIFI], &[WIFI]), Status::Applied, "Wi-Fi-only PC reconnects");
        // An adapter Warden never changed that connects is judged as it is:
        // the hotspot lacks the value, so Apply has something left to do.
        assert_eq!(nagle(&mut reg, &[ETH, HOTSPOT], &changed), Status::Partial);
        // adapter_status itself: in use wins over the changed list.
        assert_eq!(adapter_status(&[true], &[false], Status::Unknown), Status::Applied);
        assert_eq!(adapter_status(&[], &[true, false], Status::Unknown), Status::Partial);
        assert_eq!(adapter_status(&[], &[], Status::Unsupported), Status::Unsupported);
    }

    #[test]
    fn catalogue_invariants() {
        let all = all();
        let mut ids: Vec<&str> = all.iter().map(|t| t.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len(), "duplicate tweak id");
        for t in &all {
            assert!(!t.applies_to.is_empty() && !t.rationale.is_empty() && !t.downsides.is_empty(), "{}", t.id);
            if t.class == TweakClass::Experimental {
                assert_ne!(t.tier, Tier::Recommended, "{}: experimental tweaks are never Recommended", t.id);
            }
            if t.tier == Tier::PerformanceExperimental {
                // The opt-in shows these; each must say something real.
                assert!(!t.advantages.is_empty() && !t.description.is_empty(), "{}", t.id);
                assert_ne!(t.class, TweakClass::VerifiedBenefit, "{}: not established by definition", t.id);
            }
            assert!(info(t.id).is_some());
            assert!(retired_info(t.id).is_none(), "{} is both active and retired", t.id);
        }
        // RSS is left alone on Wi-Fi, except where Warden already changed it
        // (it must stay visible and undoable).
        assert!(!nic_in_scope("*RSS", true, false, false));
        assert!(nic_in_scope("*RSS", true, false, true));
        assert!(nic_in_scope("*RSS", false, false, false));
        assert!(!nic_in_scope("*RSS", false, true, false), "a driver that ships with it off is left alone");
        assert!(nic_in_scope("*InterruptModeration", true, true, false));
        for id in ["nic_rss_on", "nic_eee_off", "nic_im_off"] {
            let t = info(id).unwrap();
            assert!(t.needs_admin && t.needs_reboot, "{id}: driver keys are HKLM and read at adapter start");
        }
        assert_eq!(nic_static_name("*EEE"), "*EEE");
    }

    /// 0.8: nagle_off writes only TcpAckFrequency, but a 0.7 backup that
    /// includes TCPNoDelay is restored exactly (value and absence).
    #[test]
    fn nagle_legacy_tcpnodelay_backup_restores_exactly() {
        let path = format!(r"{TCPIP_INTERFACES}\{{0a1b2c3d-0000-1111-2222-333344445555}}");
        let entry = |name: &str, original: Option<RegValue>| backup::RegEntry {
            device: None,
            root: "HKLM".into(),
            path: path.clone(),
            name: name.into(),
            original,
            written: Some(RegValue::Dword(1)),
            origin: None,
        };
        let mut b = Backup::default();
        b.tweaks.insert(
            "nagle_off".into(),
            vec![entry("TcpAckFrequency", None), entry("TCPNoDelay", Some(RegValue::Dword(0)))],
        );
        let mut reg = FakeReg::default();
        reg.values.insert("TcpAckFrequency".into(), RegValue::Dword(1));
        reg.values.insert("TCPNoDelay".into(), RegValue::Dword(1));
        // revert_inner checks admin rights for nagle_off; test the restore itself.
        let cell = std::cell::RefCell::new(&mut reg);
        let r = b.restore_allowed_with(
            "nagle_off",
            |root, p, n| restore_target_allowed("nagle_off", root, p, n),
            |root, p, n, v| cell.borrow_mut().write_existing(root, p, n, v),
            |root, p, n| cell.borrow_mut().delete(root, p, n),
        );
        r.expect("restore");
        assert_eq!(reg.values.get("TCPNoDelay"), Some(&RegValue::Dword(0)), "0.7's original put back");
        assert!(!reg.values.contains_key("TcpAckFrequency"), "absent before: removed again");
        // New applications never write TCPNoDelay.
        let only_ack = |v: &[RegTarget]| v.iter().all(|t| t.name == "TcpAckFrequency" && t.value == RegValue::Dword(1));
        if let Some(Ok(v)) = reg_targets("nagle_off") {
            assert!(only_ack(&v), "nagle_off targets");
        }
    }

    /// 0.8: game_dvr_off sets only HistoricalCaptureEnabled; 0.7's two
    /// values stay restorable and judge the status of a 0.7 backup.
    #[test]
    fn game_dvr_narrow_change_and_legacy_restore() {
        let v = match reg_targets("game_dvr_off") {
            Some(Ok(v)) => v,
            _ => panic!("targets"),
        };
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].root, v[0].name, &v[0].value), ("HKCU", HISTORICAL_CAPTURE, &RegValue::Dword(0)));
        let ok = |p: &str, n: &str| restore_target_allowed("game_dvr_off", "HKCU", p, n);
        assert!(ok(GAMEDVR_KEY, HISTORICAL_CAPTURE));
        assert!(ok(r"System\GameConfigStore", "GameDVR_Enabled"), "0.7 value restorable");
        assert!(ok(GAMEDVR_KEY, "AppCaptureEnabled"), "0.7 value restorable");
        assert!(!ok(GAMEDVR_KEY, "Other"));
        assert!(!restore_target_allowed("game_dvr_off", "HKLM", GAMEDVR_KEY, "AppCaptureEnabled"));
        // Offered only while background recording is on.
        let d = RegValue::Dword;
        assert_eq!(game_dvr_status_from(Some(1), None), Status::NotApplied);
        assert_eq!(game_dvr_status_from(Some(0), None), Status::Applied);
        assert_eq!(game_dvr_status_from(None, None), Status::Applied, "absent = Windows' default, off");
        assert_eq!(game_dvr_status_from(Some(2), None), Status::Unknown, "unrecognised: never offered");
        // A 0.7 backup: judged by the values 0.7 wrote.
        let old = earlier_writes("game_dvr_off");
        assert_eq!(game_dvr_status_from(None, Some((&old, &[Some(d(0)), Some(d(0))]))), Status::Applied);
        assert_eq!(game_dvr_status_from(None, Some((&old, &[Some(d(1)), None]))), Status::NotApplied);
        assert_eq!(game_dvr_status_from(Some(0), Some((&old, &[Some(d(0)), None]))), Status::Partial);
        // Per-user, never the administrator helper.
        assert!(per_user("game_dvr_off") && touches_user_hive("game_dvr_off"));
    }

    /// 0.7 backup of game_dvr_off, reverted on 0.8: both values exactly back.
    #[test]
    fn game_dvr_legacy_backup_reverts_exactly() {
        let _scratch = util::scratch_data_dir("dvr-legacy");
        let mut b = Backup::default();
        let e = |path: &str, name: &str, original: Option<RegValue>| backup::RegEntry {
            device: None,
            root: "HKCU".into(),
            path: path.into(),
            name: name.into(),
            original,
            written: Some(RegValue::Dword(0)),
            origin: None,
        };
        b.tweaks.insert(
            "game_dvr_off".into(),
            vec![
                e(r"System\GameConfigStore", "GameDVR_Enabled", Some(RegValue::Dword(1))),
                e(GAMEDVR_KEY, "AppCaptureEnabled", None),
            ],
        );
        b.save().unwrap();
        let mut reg = FakeReg::default();
        reg.values.insert("GameDVR_Enabled".into(), RegValue::Dword(0));
        reg.values.insert("AppCaptureEnabled".into(), RegValue::Dword(0));
        revert_on(&mut reg, "game_dvr_off").expect("revert");
        assert_eq!(reg.values.get("GameDVR_Enabled"), Some(&RegValue::Dword(1)));
        assert!(!reg.values.contains_key("AppCaptureEnabled"));
        assert!(!reg.values.contains_key(HISTORICAL_CAPTURE), "never touched");
        assert!(!Backup::load().has("game_dvr_off"));
    }

    /// Review L5: a 0.7 user re-enabled Game Bar capture, so the switch reads
    /// Partial. Apply here makes it read Applied, and the 0.7 originals stay
    /// in the backup exactly as they were, so Revert still puts them back.
    #[test]
    fn game_dvr_apply_over_a_07_backup_reads_applied_and_keeps_the_originals() {
        let _scratch = util::scratch_data_dir("dvr-l5");
        let e = |path: &str, name: &str, original: Option<RegValue>| backup::RegEntry {
            device: None,
            root: "HKCU".into(),
            path: path.into(),
            name: name.into(),
            original,
            written: Some(RegValue::Dword(0)),
            origin: None,
        };
        let old = vec![
            e(r"System\GameConfigStore", "GameDVR_Enabled", Some(RegValue::Dword(1))),
            e(GAMEDVR_KEY, "AppCaptureEnabled", None),
        ];
        let mut b = Backup::default();
        b.tweaks.insert("game_dvr_off".into(), old.clone());
        b.save().unwrap();
        let mut reg = FakeReg::default();
        reg.values.insert("GameDVR_Enabled".into(), RegValue::Dword(0)); // still Warden's
        reg.values.insert("AppCaptureEnabled".into(), RegValue::Dword(1)); // re-enabled by the user
        reg.values.insert(HISTORICAL_CAPTURE.into(), RegValue::Dword(1));
        let status = |reg: &FakeReg| {
            let entries = Backup::load().tweaks["game_dvr_off"].clone();
            let earlier = earlier_writes("game_dvr_off");
            let values: Vec<_> = earlier.iter().map(|t| reg.values.get(t.name).cloned()).collect();
            let hist = match reg.values.get(HISTORICAL_CAPTURE) {
                Some(RegValue::Dword(v)) => Some(*v),
                _ => None,
            };
            let judged = game_dvr_judged_by_earlier(&entries).then_some((earlier.as_slice(), values.as_slice()));
            game_dvr_status_from(hist, judged)
        };
        assert_eq!(status(&reg), Status::Partial, "before: judged by the 0.7 values");

        let ti = apply_allowed("game_dvr_off").expect("per-user");
        let targets = match reg_targets("game_dvr_off") {
            Some(Ok(v)) => v,
            _ => panic!("targets"),
        };
        apply_targets(&mut reg, &ti, &targets).expect("apply");
        assert_eq!(status(&reg), Status::Applied, "Apply makes the switch read Applied");
        let saved = Backup::load().tweaks["game_dvr_off"].clone();
        let json = |v: &[backup::RegEntry]| serde_json::to_value(v).unwrap();
        assert_eq!(json(&saved[..2]), json(&old), "the 0.7 records are unchanged");

        // Revert: the 0.7 original comes back, the user's later
        // AppCaptureEnabled is kept (audit C3), and this version's change is undone.
        let _ = revert_on(&mut reg, "game_dvr_off");
        assert_eq!(reg.values.get("GameDVR_Enabled"), Some(&RegValue::Dword(1)), "0.7 original restored");
        assert_eq!(reg.values.get("AppCaptureEnabled"), Some(&RegValue::Dword(1)), "the user's change kept");
        assert_eq!(reg.values.get(HISTORICAL_CAPTURE), Some(&RegValue::Dword(1)), "this version's original");
    }

    /// 0.8 (research C2): D3DKMT_WDDM_2_7_CAPS bits. The layout comes from
    /// d3dkmthk.h and the windows-rs binding; real hardware still has to
    /// confirm the values (NVIDIA and AMD, HAGS on and off).
    #[test]
    fn hags_caps_parsing_and_status() {
        let c = |s, e, d| Some(HagsCaps { supported: s, enabled: e, enabled_by_default: d, mixed: false });
        assert_eq!(hags_caps_from(&[]), None, "no adapter answered");
        assert_eq!(hags_caps_from(&[0]), c(false, false, false), "e.g. an RX 6000 or the Basic Render Driver");
        assert_eq!(hags_caps_from(&[0b001]), c(true, false, false));
        assert_eq!(hags_caps_from(&[0b011]), c(true, true, false));
        assert_eq!(hags_caps_from(&[0b111]), c(true, true, true));
        assert_eq!(hags_caps_from(&[0b1101]), c(true, false, true), "bit 3 (vsync control) ignored");
        // Bits from an adapter that doesn't support it don't count.
        assert_eq!(hags_caps_from(&[0b110, 0b001]), c(true, false, false));
        // Two supporting adapters that disagree: mixed, never "on".
        let m = hags_caps_from(&[0b111, 0b001]).unwrap();
        assert!(m.mixed && !m.enabled && !m.enabled_by_default, "{m:?}");
        assert_eq!(hags_caps_from(&[0, 0b111]), c(true, true, true), "iGPU + supporting dGPU");

        let d = RegValue::Dword;
        let on = c(true, true, true);
        let unsupported = c(false, false, false);
        assert_eq!(hags_status_from(Some(&d(2)), None), Status::Applied);
        assert_eq!(hags_status_from(Some(&d(2)), unsupported), Status::Applied, "Warden's value stays revertable");
        assert_eq!(hags_status_from(Some(&d(1)), on), Status::NotApplied);
        assert_eq!(hags_status_from(Some(&d(1)), unsupported), Status::Unsupported);
        assert_eq!(hags_status_from(None, unsupported), Status::Unsupported, "never offered");
        assert_eq!(hags_status_from(None, on), Status::WindowsDefault);
        assert_eq!(hags_status_from(None, None), Status::WindowsDefault, "query failed: as before");
        // Undocumented values: Partial, as the audit's "Unrecognised value".
        assert_eq!(hags_status_from(Some(&d(0)), on), Status::Partial);
        assert_eq!(hags_status_from(Some(&d(3)), None), Status::Partial);
        assert_eq!(crate::audit::hags_state(Some(0), None, on).0, crate::audit::ConfigState::UnableToVerify);
    }

    /// The real query: read-only, never fails the suite (a PC or Sandbox may
    /// have no supporting adapter).
    #[test]
    fn hags_query_runs_read_only() {
        let raw = query_wddm27_caps();
        let caps = hags_caps_from(&raw);
        assert_eq!(caps.is_none(), raw.is_empty());
    }

    #[test]
    fn wifi_correction_needs_a_wifi_adapter_unless_warden_changed_it() {
        assert_eq!(wifi_gate(Ok(false), false), Some(Status::Unsupported));
        // Modern Standby: Balanced-based plans only, but Warden's own change stays revertable.
        assert_eq!(power_plan_refusal(true, false), Some(MODERN_STANDBY_PLAN));
        assert_eq!(power_plan_refusal(false, true), Some(X3D_PLAN));
        assert_eq!(power_plan_refusal(false, false), None);
        assert_eq!(power_plan_gate(true), None);
        assert_eq!(wifi_gate(Ok(true), false), None);
        assert_eq!(wifi_gate(Err("x".into()), false), Some(Status::Unknown));
        assert_eq!(wifi_gate(Ok(false), true), None, "Warden's change stays revertable");
        assert_eq!(wifi_gate(Err("x".into()), true), None);
        let w = info(crate::corrections::WIFI_POWER).unwrap();
        assert!(!w.needs_admin && w.class == TweakClass::Situational && w.tier == Tier::Advanced);
        let tcp = info(crate::corrections::TCP_DEFAULTS).unwrap();
        assert!(tcp.needs_admin && tcp.tier == Tier::Recommended && tcp.rationale.contains("BBR2"));
        // Neither has registry targets, so neither is per-user.
        for id in [crate::corrections::WIFI_POWER, crate::corrections::TCP_DEFAULTS] {
            assert!(reg_targets(id).is_none() && !per_user(id) && !touches_user_hive(id), "{id}");
        }
    }

    /// Audit C10: every correction has a reader for its originals, so a
    /// profile's preflight never blocks it as "can't be backed up" for want of
    /// one. Reads only (power plan settings, page file value, one registry value).
    #[test]
    fn every_correction_can_check_its_originals() {
        for id in crate::corrections::ALL {
            if let Err(e) = originals_readable(id) {
                assert!(!e.contains("Unknown tweak"), "{id}: {e}");
            }
        }
    }
}

#[cfg(test)]
mod restore_allowlist_tests {
    use super::restore_target_allowed as ok;

    const IF: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
    const GUID: &str = "{0a1B2c3d-0000-1111-2222-333344445555}";

    #[test]
    fn fixed_targets_case_insensitive_and_nothing_else() {
        assert!(ok("game_mode", "HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled"));
        assert!(ok("game_mode", "hkcu", r"software\microsoft\gamebar", "allowautogamemode"));
        assert!(!ok("game_mode", "HKLM", r"Software\Microsoft\GameBar", "AutoGameModeEnabled"));
        assert!(!ok("game_mode", "HKCU", r"Software\Microsoft\GameBar", "Other"));
        assert!(ok("hags", "HKLM", r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode"));
        assert!(!ok("hags", "HKLM", r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run", "x"));
        // Retired tweaks keep their old targets restorable.
        assert!(ok(
            "mmcss_games",
            "HKLM",
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile",
            "SystemResponsiveness"
        ));
        // Ids with no registry values of their own, and unknown ids.
        for id in ["power_plan", "fix_pagefile", "made_up", ""] {
            assert!(!ok(id, "HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled"), "{id}");
        }
    }

    #[test]
    fn per_adapter_targets_must_have_the_right_shape() {
        assert!(ok("nagle_off", "HKLM", &format!(r"{IF}\{GUID}"), "TcpAckFrequency"));
        assert!(ok("nagle_off", "HKLM", &format!(r"{IF}\{GUID}"), "TCPNoDelay"));
        assert!(!ok("nagle_off", "HKLM", &format!(r"{IF}\{GUID}"), "EnableDHCP"));
        assert!(!ok("nagle_off", "HKLM", &format!(r"{IF}\{GUID}\Sub"), "TCPNoDelay"));
        assert!(!ok("nagle_off", "HKLM", &format!(r"{IF}\notaguid"), "TCPNoDelay"));
        assert!(!ok("nagle_off", "HKLM", IF, "TCPNoDelay"));
        let class = crate::hw::NET_CLASS;
        assert!(ok("nic_eee_off", "HKLM", &format!(r"{class}\0007"), "*EEE"));
        assert!(!ok("nic_eee_off", "HKLM", &format!(r"{class}\0007"), "*RSS"));
        assert!(!ok("nic_eee_off", "HKLM", &format!(r"{class}\Properties"), "*EEE"));
        assert!(!ok("nic_eee_off", "HKLM", &format!(r"{class}\0007\x"), "*EEE"));
    }

    #[test]
    fn per_app_values_only_for_their_own_program() {
        let key = crate::gpu_pref::KEY;
        let id = crate::gpu_pref::id_for(r"D:\Games\game.exe");
        assert!(ok(&id, "HKCU", key, r"D:\Games\game.exe"));
        assert!(!ok(&id, "HKCU", key, r"D:\Games\other.exe"));
        assert!(!ok(&id, "HKLM", key, r"D:\Games\game.exe"));
        assert!(!ok("gpu_pref:", "HKCU", key, ""));
        assert!(ok("windowed_opt", "HKCU", key, "DirectXUserGlobalSettings"));
        assert!(!ok("windowed_opt", "HKCU", key, r"D:\Games\game.exe"));
    }
}

/// Windows Sandbox only (0.8.4): the two "put back Windows' default" corrections, end to
/// end through Warden's normal apply and undo code on the real registry.
///
/// ```text
/// warden-tests.exe sandbox_put_back_defaults --ignored --exact --nocapture --test-threads=1
/// ```
#[cfg(test)]
mod sandbox_put_back_tests {
    use super::*;
    use crate::backup::{self, RegValue};
    use crate::corrections::{DATAGRAM_DEFAULT, PRIORITY_DEFAULT};

    #[test]
    #[ignore = "changes HKLM; runs only inside Windows Sandbox"]
    fn sandbox_put_back_defaults() {
        assert!(
            std::path::Path::new(r"C:\Users\WDAGUtilityAccount").is_dir(),
            "runs only inside Windows Sandbox; nothing was changed"
        );
        let cases = [
            (PRIORITY_DEFAULT, PRIORITY_CONTROL, "Win32PrioritySeparation", 0x18u32, 2u32, 0x26u32),
            (DATAGRAM_DEFAULT, AFD_PARAMETERS, "FastSendDatagramThreshold", 64000, DATAGRAM_DEFAULT_BYTES, 1024),
        ];
        let mut failures = Vec::new();
        let mut check = |ok: bool, what: String| {
            println!("{} {what}", if ok { "PASS" } else { "FAIL" });
            if !ok {
                failures.push(what);
            }
        };
        for (id, path, name, changed, default, harmless) in cases {
            let original = backup::read_value("HKLM", path, name).unwrap();
            let read = || backup::read_value("HKLM", path, name).unwrap();

            // Changed by another tool: offered, put back to the default, undo restores the changed value.
            backup::write_value("HKLM", path, name, &RegValue::Dword(changed)).unwrap();
            check(status(id) == Status::NotApplied, format!("{id}: {name}={changed:#x} is offered"));
            check(apply(id).is_ok(), format!("{id}: apply"));
            check(read() == Some(RegValue::Dword(default)), format!("{id}: now {default} (read {:?})", read()));
            check(status(id) == Status::Applied, format!("{id}: status Applied after apply"));
            check(revert(id).is_ok(), format!("{id}: undo"));
            check(
                read() == Some(RegValue::Dword(changed)),
                format!("{id}: undo restored {changed:#x} (read {:?})", read()),
            );

            // A value that is already fine (or the default written out) is not offered.
            backup::write_value("HKLM", path, name, &RegValue::Dword(harmless)).unwrap();
            check(status(id) != Status::NotApplied, format!("{id}: {name}={harmless:#x} is not offered"));

            // Put the Sandbox back as it started.
            match &original {
                Some(v) => backup::write_value("HKLM", path, name, v).unwrap(),
                None => backup::delete_value("HKLM", path, name).unwrap(),
            }
            check(read() == original, format!("{id}: original {original:?} restored"));
        }
        assert!(failures.is_empty(), "failed: {failures:#?}");
    }
}

#[cfg(test)]
mod adversarial_tests;
