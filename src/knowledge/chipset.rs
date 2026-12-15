//! Desktop chipset capabilities, as the chipset makers publish them. Every row
//! cites its source; facts the source doesn't state are `Unknown`, never
//! guessed. What Windows reports (for example the graphics card's negotiated
//! PCIe link) always wins over this table. Research and the full notes:
//! research_notes/hardware-knowledge-tables.md, section 1 (sources read
//! 2026-12-13). Consumers arrive with hardware intelligence phases 4 and 6.
#![allow(dead_code)]

/// Whether the chipset maker allows something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    Yes,
    No,
    /// The source doesn't say.
    Unknown,
}

/// The PCIe generation of the CPU-attached graphics slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuSlot {
    /// The generation the maker lists for the chipset; `None` if not stated.
    pub listed: Option<u8>,
    /// The highest a board with this chipset can offer (board makers decide;
    /// for Intel every row is "up to"); `None` if not stated.
    pub up_to: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chipset {
    pub name: &'static str,
    pub socket: &'static str,
    /// Processor overclocking, AMD Precision Boost Overdrive included (AMD has
    /// no separate PBO field and counts it as overclocking). Intel also needs
    /// an unlocked (K) processor.
    pub cpu_oc: Support,
    /// Memory overclocking profiles (AMD EXPO, Intel XMP).
    pub memory_oc: Support,
    pub gpu_slot: GpuSlot,
    pub source: &'static str,
}

const AMD_AM4: &str = "https://www.amd.com/en/products/processors/chipsets/am4.html";
const AMD_AM5: &str = "https://www.amd.com/en/products/processors/chipsets/am5.html";
const AMD_AM5_2024: &str =
    "http://web.archive.org/web/20240528184416/https://www.amd.com/en/products/processors/chipsets/am5.html";
/// An Intel ARK specification page, from its SKU path.
macro_rules! ark {
    ($sku:literal) => {
        concat!("https://www.intel.com/content/www/us/en/products/sku/", $sku, "/specifications.html")
    };
}

use Support::{No, Unknown, Yes};

const fn slot(listed: Option<u8>, up_to: Option<u8>) -> GpuSlot {
    GpuSlot { listed, up_to }
}

const fn row(
    name: &'static str,
    socket: &'static str,
    cpu_oc: Support,
    memory_oc: Support,
    gpu_slot: GpuSlot,
    source: &'static str,
) -> Chipset {
    Chipset { name, socket, cpu_oc, memory_oc, gpu_slot, source }
}

/// The table. AM4 has one "Overclocking Enabled" field covering both kinds;
/// where it says No, memory overclocking is Unknown (AMD doesn't state it).
pub const CHIPSETS: &[Chipset] = &[
    row("A320", "AM4", No, Unknown, slot(Some(3), Some(3)), AMD_AM4),
    row("B350", "AM4", Yes, Yes, slot(Some(3), Some(3)), AMD_AM4),
    row("X370", "AM4", Yes, Yes, slot(Some(3), Some(3)), AMD_AM4),
    row("B450", "AM4", Yes, Yes, slot(Some(3), Some(3)), AMD_AM4),
    row("X470", "AM4", Yes, Yes, slot(Some(3), Some(3)), AMD_AM4),
    row("A520", "AM4", No, Unknown, slot(Some(3), Some(3)), AMD_AM4),
    // PCIe 4.0 needs a Ryzen 3000 or newer processor (AMD footnote).
    row("B550", "AM4", Yes, Yes, slot(Some(4), Some(4)), AMD_AM4),
    row("B550A", "AM4", Yes, Yes, slot(Some(3), Some(3)), AMD_AM4),
    row("X570", "AM4", Yes, Yes, slot(Some(4), Some(4)), AMD_AM4),
    // AMD lists no CPU overclocking (so no PBO) for A620; some boards expose it anyway.
    row("A620", "AM5", No, Yes, slot(Some(4), Some(4)), AMD_AM5),
    row("B650", "AM5", Yes, Yes, slot(Some(4), Some(4)), AMD_AM5_2024),
    row("B650E", "AM5", Yes, Yes, slot(Some(5), Some(5)), AMD_AM5_2024),
    // AMD's launch release: PCIe 5.0 graphics optional on X670.
    row("X670", "AM5", Yes, Yes, slot(Some(4), Some(5)), AMD_AM5),
    row("X670E", "AM5", Yes, Yes, slot(Some(5), Some(5)), AMD_AM5),
    row("B840", "AM5", No, Yes, slot(Some(4), Some(4)), AMD_AM5),
    // Listed 4.0; some boards have a 5.0 slot (MSI MAG B850 TOMAHAWK WIFI datasheet).
    row("B850", "AM5", Yes, Yes, slot(Some(4), Some(5)), AMD_AM5),
    row("X870", "AM5", Yes, Yes, slot(Some(5), Some(5)), AMD_AM5),
    row("X870E", "AM5", Yes, Yes, slot(Some(5), Some(5)), AMD_AM5),
    // Intel ARK: graphics lanes are "up to"; the board decides.
    row("H610", "LGA1700", No, No, slot(None, Some(5)), ark!("218829/intel-h610-chipset")),
    row("B660", "LGA1700", No, Yes, slot(None, Some(5)), ark!("218832/intel-b660-chipset")),
    row("H670", "LGA1700", No, Yes, slot(None, Some(5)), ark!("218831/intel-h670-chipset")),
    row("Z690", "LGA1700", Yes, Yes, slot(None, Some(5)), ark!("218833/intel-z690-chipset")),
    row("B760", "LGA1700", No, Yes, slot(None, Some(5)), ark!("229719/intel-b760-chipset")),
    // ARK gives no generation for H770's graphics lanes.
    row("H770", "LGA1700", No, Yes, slot(None, None), ark!("229720/intel-h770-chipset")),
    row("Z790", "LGA1700", Yes, Yes, slot(None, Some(5)), ark!("229721/intel-z790-chipset")),
    row("H810", "LGA1851", No, No, slot(None, Some(5)), ark!("241150/intel-h810-chipset")),
    row("B860", "LGA1851", No, Yes, slot(None, Some(5)), ark!("241152/intel-b860-chipset")),
    row("Z890", "LGA1851", Yes, Yes, slot(None, Some(5)), ark!("237777/intel-z890-chipset")),
];

/// The row for a chipset name (as `board::chipset` returns it).
pub fn lookup(name: &str) -> Option<&'static Chipset> {
    CHIPSETS.iter().find(|c| c.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_cites_a_primary_source() {
        for c in CHIPSETS {
            let url = c.source;
            assert!(
                url.starts_with("https://www.amd.com/")
                    || url.starts_with("http://web.archive.org/web/2024")
                    || url.starts_with("https://www.intel.com/content/www/us/en/products/sku/"),
                "{}: {url}",
                c.name
            );
        }
    }

    #[test]
    fn every_chipset_the_board_parser_knows_has_a_row_and_back() {
        for name in super::super::board::CHIPSETS {
            assert!(lookup(name).is_some(), "{name} has no row");
        }
        for c in CHIPSETS {
            assert!(super::super::board::CHIPSETS.contains(&c.name), "{} isn't parsed", c.name);
        }
    }

    #[test]
    fn rows_match_the_makers_tables() {
        let a620 = lookup("A620").unwrap();
        assert_eq!((a620.cpu_oc, a620.memory_oc), (No, Yes), "A620: no CPU overclocking (PBO included), EXPO yes");
        assert_eq!(lookup("b650e").unwrap().gpu_slot, slot(Some(5), Some(5)));
        assert_eq!(lookup("X670").unwrap().gpu_slot, slot(Some(4), Some(5)));
        assert_eq!(lookup("A520").unwrap().memory_oc, Unknown);
        assert_eq!(lookup("Z790").unwrap().cpu_oc, Yes);
        assert_eq!(lookup("B760").unwrap().cpu_oc, No);
        assert_eq!(lookup("H770").unwrap().gpu_slot, slot(None, None));
        assert!(lookup("X399").is_none(), "workstation chipsets are out of scope");
        assert_eq!(
            lookup("Z890").unwrap().source,
            "https://www.intel.com/content/www/us/en/products/sku/237777/intel-z890-chipset/specifications.html"
        );
    }
}
