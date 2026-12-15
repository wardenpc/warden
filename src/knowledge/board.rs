//! Motherboard identification from the names Windows reports
//! (Win32_BaseBoard Manufacturer and Product). Read-only text parsing: nothing
//! is queried here, and nothing about the BIOS is changed anywhere in Warden.

/// Board makers whose names Warden recognises. Used by the BIOS guide
/// (hardware intelligence phase 6); tested now so the parsing is settled.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardVendor {
    Asus,
    Msi,
    Gigabyte,
    Asrock,
    Biostar,
    Nzxt,
}

#[allow(dead_code)]
impl BoardVendor {
    pub fn name(self) -> &'static str {
        match self {
            BoardVendor::Asus => "ASUS",
            BoardVendor::Msi => "MSI",
            BoardVendor::Gigabyte => "Gigabyte",
            BoardVendor::Asrock => "ASRock",
            BoardVendor::Biostar => "Biostar",
            BoardVendor::Nzxt => "NZXT",
        }
    }
}

/// The board maker, from the manufacturer text (or the manufacturer and model
/// joined, as Warden shows them). `None` for anything else, including PC
/// makers' own boards (Dell, HP, Lenovo), whose BIOS menus differ by model.
#[allow(dead_code)]
pub fn vendor(manufacturer: &str) -> Option<BoardVendor> {
    let m = manufacturer.trim().to_ascii_lowercase();
    // Prefixes as Windows reports them, e.g. "ASUSTeK COMPUTER INC.",
    // "Micro-Star International Co., Ltd.", "Gigabyte Technology Co., Ltd.".
    let table: [(&str, BoardVendor); 7] = [
        ("asustek", BoardVendor::Asus),
        ("asus", BoardVendor::Asus),
        ("micro-star", BoardVendor::Msi),
        ("gigabyte", BoardVendor::Gigabyte),
        ("asrock", BoardVendor::Asrock),
        ("biostar", BoardVendor::Biostar),
        ("nzxt", BoardVendor::Nzxt),
    ];
    table.iter().find(|(p, _)| m.starts_with(p)).map(|&(_, v)| v)
}

/// Desktop chipsets Warden recognises in board names. The `E` variants are
/// separate chipsets (B650E is not B650), so longer names are matched first.
#[rustfmt::skip]
pub const CHIPSETS: &[&str] = &[
    // AMD AM4 (B550A is AMD's separate OEM chipset)
    "A320", "B350", "X370", "B450", "X470", "A520", "B550A", "B550", "X570",
    // AMD AM5
    "A620", "B650E", "B650", "X670E", "X670", "B840", "B850", "X870E", "X870",
    // Intel LGA1700
    "H610", "B660", "H670", "Z690", "B760", "H770", "Z790",
    // Intel LGA1851
    "H810", "B860", "Z890",
];

/// The chipset named in a board model, e.g. "PRO B650M-A WIFI (MS-7D77)" →
/// B650, "ROG STRIX X670E-E GAMING WIFI" → X670E. Letters may follow the name
/// with no separator ("B850MPOWER", "B660GTN", "A620I"); a digit may not, so
/// part numbers aren't mistaken for chipsets. ASRock's older names put an A in
/// front ("AB350 Pro4" is a B350 board). `None` when no recognised chipset
/// appears, or when two different ones do. Patterns and test strings:
/// research_notes/hardware-knowledge-tables.md, section 3.
pub fn chipset(model: &str) -> Option<&'static str> {
    let starts_token = |t: &str, c: &str| {
        t.strip_prefix(c).is_some_and(|rest| rest.bytes().next().is_none_or(|b| b.is_ascii_alphabetic()))
    };
    let mut found: Option<&'static str> = None;
    for token in model.split(|c: char| !c.is_ascii_alphanumeric()) {
        let t = token.to_ascii_uppercase();
        let asrock = t.strip_prefix('A').filter(|u| u.starts_with('B'));
        // CHIPSETS lists the E names first, so "B650E" is found before "B650".
        let hit = CHIPSETS.iter().copied().find(|c| starts_token(&t, c) || asrock.is_some_and(|u| starts_token(u, c)));
        if let Some(c) = hit {
            match found {
                Some(f) if f != c => return None,
                _ => found = Some(c),
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendors_as_windows_reports_them() {
        assert_eq!(vendor("ASUSTeK COMPUTER INC."), Some(BoardVendor::Asus));
        assert_eq!(vendor("Micro-Star International Co., Ltd."), Some(BoardVendor::Msi));
        assert_eq!(vendor("Gigabyte Technology Co., Ltd."), Some(BoardVendor::Gigabyte));
        assert_eq!(vendor("ASRock"), Some(BoardVendor::Asrock));
        assert_eq!(vendor("BIOSTAR Group"), Some(BoardVendor::Biostar));
        assert_eq!(vendor("NZXT, Inc."), Some(BoardVendor::Nzxt));
        assert_eq!(vendor("Dell Inc."), None);
        assert_eq!(vendor("To Be Filled By O.E.M."), None);
        assert_eq!(vendor(""), None);
    }

    #[test]
    fn chipset_from_board_models() {
        for (model, want) in [
            // This PC (read-only Win32_BaseBoard, 2026-12-13).
            ("Micro-Star International Co., Ltd. PRO B650M-A WIFI (MS-7D77)", Some("B650")),
            // Real SMBIOS product strings, each cited in
            // research_notes/hardware-knowledge-tables.md section 3c.
            ("PRO B850M-A WIFI (MS-7E66)", Some("B850")),
            ("MAG B850 TOMAHAWK WIFI (MS-7E53)", Some("B850")),
            ("B850MPOWER (MS-7E83)", Some("B850")),
            ("PRO B840-P WIFI (MS-7E57)", Some("B840")),
            ("MPG Z890 CARBON WIFI (MS-7E17)", Some("Z890")),
            ("MEG X870E GODLIKE (MS-7E48)", Some("X870E")),
            ("B550-A PRO (MS-7C56)", Some("B550")),
            ("ROG STRIX X670E-E GAMING WIFI", Some("X670E")),
            ("ROG STRIX B650E-E GAMING WIFI", Some("B650E")),
            ("ROG CROSSHAIR X870E HERO", Some("X870E")),
            ("ROG MAXIMUS Z790 HERO", Some("Z790")),
            ("PRIME B650M-A WIFI II", Some("B650")),
            ("EX-B760M-V5 D4", Some("B760")),
            ("B550 AORUS ELITE AX V2", Some("B550")),
            ("B550I AORUS PRO AX", Some("B550")),
            ("Z690M AORUS ELITE AX DDR4", Some("Z690")),
            ("B450M DS3H-CF", Some("B450")),
            ("B650E AORUS ELITE AX ICE", Some("B650E")),
            ("A620I AX", Some("A620")),
            ("X870E Taichi", Some("X870E")),
            ("Z790 Nova WiFi", Some("Z790")),
            ("AB350 Pro4", Some("B350")),
            ("Fatal1ty AB350 Gaming K4", Some("B350")),
            ("X670E VALKYRIE", Some("X670E")),
            ("B660GTN", Some("B660")),
            // No chipset in the name (no token, out-of-scope HEDT, placeholders,
            // PC makers' part numbers).
            ("ROG CROSSHAIR VIII HERO", None),
            ("ROG ZENITH II EXTREME", None),
            ("To be filled by O.E.M.", None),
            ("FRANMDCP07", None),
            ("0F6P3V", None),
            ("Default string", None),
            ("MS-7D77", None),
            // A longer part number isn't a chipset.
            ("B6500X", None),
            // Two different chipsets: ambiguous.
            ("B650 to X670 adapter", None),
        ] {
            assert_eq!(chipset(model), want, "{model}");
        }
    }

    #[test]
    fn longer_names_come_first_where_one_extends_another() {
        for (i, a) in CHIPSETS.iter().enumerate() {
            for b in &CHIPSETS[i + 1..] {
                assert!(!b.starts_with(a) || b == a, "{b} must come before {a}");
            }
        }
    }
}
