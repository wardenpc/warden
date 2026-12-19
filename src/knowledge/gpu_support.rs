//! Graphics driver support status, from the graphics makers' own notices
//! only. Keyed by the chip's architecture, which comes from the exact PCI id
//! (`gpu::lookup`), never from a name or a guess.
//!
//! Owner rule: the driver's age never produces a notice. A card is mentioned
//! here only because its maker published how it is supported now; the
//! installed driver's date and version play no part (tested below and in
//! `drivers.rs`).

use super::gpu::Arch;

/// How the maker supports the card's drivers now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// The maker still ships drivers for it, but only security updates.
    SecurityOnly,
    /// The maker ships its drivers as a separate package from the main one.
    SeparatePackage,
}

/// One maker's notice about a group of architectures.
#[derive(Debug, PartialEq, Eq)]
pub struct Notice {
    pub support: Support,
    /// Short title, plain words.
    pub title: &'static str,
    /// What the maker says, in plain words. No advice to replace anything.
    pub text: &'static str,
    /// The maker's page.
    pub url: &'static str,
    /// The page's date as it shows it, or when it was read.
    pub dated: &'static str,
}

const NVIDIA_MAXWELL_PASCAL_VOLTA: Notice = Notice {
    support: Support::SecurityOnly,
    title: "NVIDIA graphics on security-only driver updates",
    text: "NVIDIA released the last Game Ready driver for GeForce graphics based on Maxwell, Pascal and Volta \
           in October 2025. NVIDIA says these get quarterly security updates through October 2028, without new \
           game optimisations. Nothing changes on your PC; the installed driver keeps working.",
    url: "https://www.nvidia.com/en-us/geforce/news/gfecnt/20257/mafia-the-old-country-geforce-game-ready-driver/",
    dated: "page undated (August 2025 driver announcement), read 2026-12-17",
};

const AMD_POLARIS_VEGA: Notice = Notice {
    support: Support::SeparatePackage,
    title: "AMD graphics with a separate driver package",
    text: "AMD lists the Radeon RX 400, RX 500, RX Vega and Radeon VII in a separate Adrenalin package \"for \
           Polaris & Vega\", not in its main one. Get drivers for this card from that package.",
    url: "https://www.amd.com/en/resources/support-articles/release-notes/RN-RAD-WIN-26-12-1-POLARIS-VEGA.html",
    dated: "Adrenalin 26.12.1 release notes, read 2026-12-17",
};

/// The maker's notice for an architecture, if it published one. RDNA 1 and
/// newer, Turing and newer and every Intel Arc are in the makers' main
/// driver packages (AMD 26.12.1 release notes, NVIDIA's notice above), so
/// they get nothing.
pub fn notice(arch: Arch) -> Option<&'static Notice> {
    match arch {
        Arch::Maxwell | Arch::Pascal | Arch::Volta => Some(&NVIDIA_MAXWELL_PASCAL_VOLTA),
        Arch::Polaris | Arch::Vega => Some(&AMD_POLARIS_VEGA),
        Arch::Rdna1
        | Arch::Rdna2
        | Arch::Rdna3
        | Arch::Rdna4
        | Arch::Turing
        | Arch::Ampere
        | Arch::Ada
        | Arch::Blackwell
        | Arch::Alchemist
        | Arch::Battlemage => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::gpu::{lookup, AMD, NVIDIA};

    #[test]
    fn notices_follow_the_chip_from_the_pci_id() {
        let of = |v, d| lookup(v, d).and_then(|c| notice(c.arch)).map(|n| n.support);
        assert_eq!(of(NVIDIA, 0x1B80), Some(Support::SecurityOnly), "GTX 1080 (Pascal)");
        assert_eq!(of(NVIDIA, 0x1401), Some(Support::SecurityOnly), "GTX 960 (Maxwell)");
        assert_eq!(of(NVIDIA, 0x1C8C), Some(Support::SecurityOnly), "GTX 1050 Ti laptop (Pascal)");
        assert_eq!(of(AMD, 0x67DF), Some(Support::SeparatePackage), "RX 580 (Polaris)");
        assert_eq!(of(AMD, 0x66AF), Some(Support::SeparatePackage), "Radeon VII (Vega 20)");
        assert_eq!(of(NVIDIA, 0x2184), None, "GTX 1660 (Turing) is in the main driver");
        assert_eq!(of(AMD, 0x731F), None, "RX 5700 XT (RDNA 1) is in AMD's main package");
        assert_eq!(of(NVIDIA, 0x2684), None, "RTX 4090");
        assert_eq!(of(NVIDIA, 0x1004), None, "an unlisted id gives nothing");
    }

    #[test]
    fn notices_cite_the_makers_own_pages_and_never_alarm() {
        for n in [&NVIDIA_MAXWELL_PASCAL_VOLTA, &AMD_POLARIS_VEGA] {
            assert!(n.url.starts_with("https://www.nvidia.com/") || n.url.starts_with("https://www.amd.com/"));
            assert!(!n.dated.is_empty());
            let t = n.text.to_ascii_lowercase();
            for word in ["outdated", "unsafe", "replace", "upgrade", "old driver", "too old"] {
                assert!(!t.contains(word), "{word} in {}", n.title);
            }
        }
    }
}
