//! Graphics driver settings worth knowing for competitive games (0.9.1): what
//! to pick in the NVIDIA app, AMD Software or Intel's app, and why. Text only.
//! Warden never reads or writes driver settings; each entry names its source.

use crate::hw::GpuVendor;

/// One setting in the driver's own app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub id: &'static str,
    pub name: &'static str,
    /// What to pick, in a few words.
    pub pick: &'static str,
    pub why: &'static str,
    /// What the advice rests on, in plain words.
    pub evidence: &'static str,
    pub source: &'static str,
}

const GSYNC_101: &str =
    "https://web.archive.org/web/2025/https://blurbusters.com/gsync/gsync101-input-lag-tests-and-settings/11/";
const LOW_LATENCY_TESTS: &str = "https://www.tomshardware.com/news/reflex-destroys-radeon-boost-low-latency";

const IN_GAME: Entry = Entry {
    id: "in_game",
    name: "In the game first: Reflex, Anti-Lag 2 or XeLL",
    pick: "On, in every game that has it",
    why: "It stops frames from waiting in a queue when the graphics card is fully loaded, which is one of the \
          largest delays a setting can remove. When the graphics card isn't the limit, it changes little. Reflex 2, in \
          a few games on GeForce RTX cards, also shortens camera movement then, for about a tenth fewer frames.",
    evidence: "Measured by ComputerBase (August 2026) in Battlefield 6 with the graphics card at its limit: 32% less \
               delay with Reflex, 29% with Anti-Lag 2 and 15% with XeLL, at the same frame rate. In some other games \
               the slowest frames got slower: up to 8% with Reflex and Anti-Lag 2, and up to 25% with XeLL, where the \
               average fell 14% too. So compare in yours. An older test of Reflex found at most about 1 ms less \
               with the processor as the limit.",
    source: "https://www.computerbase.de/artikel/grafikkarten/reflex-anti-lag-2-xell-benchmark-vergleich.98595/seite-2",
};

const FRAME_GENERATION: Entry = Entry {
    id: "frame_generation",
    name: "Frame generation",
    pick: "Off for competitive games",
    why: "It adds pictures between the real frames, so the game looks smoother, but your input still counts only in \
          the real ones.",
    evidence: "Follows from how it works. AMD's figure of 28% less delay, from one game, compares it with AMD's \
               earlier frame generation, not with having it off.",
    source: "https://www.tomshardware.com/pc-components/gpus/amd-fluid-motion-frames-2-lowers-latency-by-28-percent",
};

const V_SYNC: Entry = Entry {
    id: "v_sync",
    name: "V-Sync",
    pick: "On here only with G-SYNC or FreeSync; otherwise off",
    why: "With variable refresh on, use V-Sync in the driver, turn it off in the game, and keep the frame rate a \
          little under the refresh rate. In borderless or windowed games NVIDIA says to use the game's V-Sync \
          instead. Without variable refresh, V-Sync adds about a frame of delay, and more when the game runs faster \
          than the monitor.",
    evidence: "Measured with a high-speed camera (2017) at several refresh rates.",
    source: GSYNC_101,
};

const FRAME_LIMIT: Entry = Entry {
    id: "frame_limit",
    name: "Frame rate limit",
    pick: "Use the game's own limit; this one only if it has none",
    why: "The driver's limit works, but it adds about a frame of delay compared with a limit inside the game.",
    evidence: "Measured with a high-speed camera (2017).",
    source: GSYNC_101,
};

const REST: Entry = Entry {
    id: "rest",
    name: "Everything else",
    pick: "Leave at the default",
    why: "Texture filtering, threaded optimization, shader cache size and similar settings are popular in tweak \
          lists. If a game stutters after a change here, the driver app's Restore or Reset button undoes it.",
    evidence: "Warden's research found no test showing a gain in competitive games.",
    source: "",
};

const NVIDIA: [Entry; 6] = [
    IN_GAME,
    Entry {
        id: "low_latency",
        name: "Low Latency Mode",
        pick: "Only for games without Reflex",
        why: "It limits how far the processor runs ahead, from the driver. In a comparison, a frame limit that \
              keeps the graphics card below its maximum did better. Reflex works inside the game and goes further.",
        evidence: "One tester's measurements, reported by Tom's Hardware. Newer drivers added DirectX 12 games, \
                   which that test didn't cover.",
        source: LOW_LATENCY_TESTS,
    },
    V_SYNC,
    FRAME_LIMIT,
    FRAME_GENERATION,
    REST,
];

const AMD: [Entry; 7] = [
    IN_GAME,
    Entry {
        id: "anti_lag",
        name: "Radeon Anti-Lag",
        pick: "Only for games without Anti-Lag 2",
        why: "It limits how far the processor runs ahead. Avoid tools that bring back the old Anti-Lag+: it changed \
              game code, and AMD withdrew it in 2023 after Counter-Strike 2 players were banned.",
        evidence: "One tester measured it the same as NVIDIA's Low Latency Mode, reported by Tom's Hardware.",
        source: LOW_LATENCY_TESTS,
    },
    Entry {
        id: "chill",
        name: "Radeon Chill and Radeon Boost",
        pick: "Off for competitive games",
        why: "Chill lowers the frame rate to save power and can't run together with Anti-Lag. Boost lowers the \
              resolution while you move.",
        evidence: "AMD documents the Chill conflict. One tester found Boost unstable in Fortnite and Apex Legends.",
        source: "https://www.amd.com/en/resources/support-articles/faqs/DH-033.html",
    },
    V_SYNC,
    FRAME_LIMIT,
    FRAME_GENERATION,
    REST,
];

const INTEL: [Entry; 5] = [
    IN_GAME,
    Entry {
        id: "low_latency",
        name: "Low Latency Mode",
        pick: "Only for games without XeLL",
        why: "Intel describes it as meant for older games. It works in DirectX 9 and 11 games.",
        evidence: "Intel's own description; no independent measurement was found.",
        source: "https://intel.com/content/www/us/en/developer/articles/technical/xess2-whitepaper.html",
    },
    V_SYNC,
    FRAME_LIMIT,
    REST,
];

/// The guide for one graphics maker: the app's name and its entries. None for
/// makers without a settings app of their own.
pub fn guide(vendor: GpuVendor) -> Option<(&'static str, &'static [Entry])> {
    match vendor {
        GpuVendor::Nvidia => Some(("the NVIDIA app (Graphics > Global Settings)", &NVIDIA)),
        GpuVendor::Amd => Some(("AMD Software (Gaming > Graphics)", &AMD)),
        GpuVendor::Intel => Some(("Intel Graphics Software", &INTEL)),
        _ => None,
    }
}

/// The makers to show: each one in the PC once, a separate card before the
/// processor's own graphics.
pub fn vendors(gpus: &[crate::hw::GpuFacts]) -> Vec<GpuVendor> {
    use crate::findings::{gpu_kind, GpuKind};
    let mut order: Vec<&crate::hw::GpuFacts> = gpus.iter().filter(|g| guide(g.vendor).is_some()).collect();
    order.sort_by_key(|g| gpu_kind(&g.name) == GpuKind::Integrated);
    // With a separate card, games run on it: the processor's graphics would
    // only repeat the list for hardware nobody plays on.
    if order.iter().any(|g| gpu_kind(&g.name) == GpuKind::Discrete) {
        order.retain(|g| gpu_kind(&g.name) != GpuKind::Integrated);
    }
    let mut out = Vec::new();
    for g in order {
        if !out.contains(&g.vendor) {
            out.push(g.vendor);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(vendor: GpuVendor, name: &str) -> crate::hw::GpuFacts {
        crate::hw::GpuFacts {
            vendor,
            name: name.into(),
            driver_raw: None,
            driver_vendor_version: None,
            driver_date: None,
        }
    }

    #[test]
    fn entries_are_plain_short_and_sourced() {
        for v in [GpuVendor::Nvidia, GpuVendor::Amd, GpuVendor::Intel] {
            let (_, list) = guide(v).unwrap();
            let mut ids = std::collections::HashSet::new();
            assert_eq!(list[0].id, "in_game", "the largest gain comes first");
            assert_eq!(list.last().unwrap().id, "rest");
            for e in list {
                assert!(ids.insert(e.id), "{} twice", e.id);
                assert!(e.pick.len() <= 60 && !e.pick.ends_with('.'), "{}", e.pick);
                assert!(e.source.starts_with("https://") || e.id == "rest", "{} has no source", e.id);
                let all = format!("{} {} {}", e.pick, e.why, e.evidence).to_lowercase();
                for promise in ["fps boost", "guarantee", "safe from bans", "undetect", "best setting"] {
                    assert!(!all.contains(promise), "{}: {promise}", e.id);
                }
            }
        }
        assert!(guide(GpuVendor::MicrosoftBasic).is_none() && guide(GpuVendor::Other).is_none());
    }

    #[test]
    fn the_card_games_run_on_decides_the_guide() {
        let igpu = gpu(GpuVendor::Amd, "AMD Radeon(TM) Graphics");
        let nv = gpu(GpuVendor::Nvidia, "NVIDIA GeForce RTX 4070");
        assert_eq!(vendors(&[igpu.clone(), nv.clone()]), [GpuVendor::Nvidia]);
        assert_eq!(vendors(std::slice::from_ref(&igpu)), [GpuVendor::Amd]);
        assert_eq!(vendors(&[nv.clone(), nv]), [GpuVendor::Nvidia]);
        assert!(vendors(&[gpu(GpuVendor::MicrosoftBasic, "Microsoft Basic Display Adapter")]).is_empty());
        assert!(vendors(&[]).is_empty());
    }
}
