//! Handheld gaming PCs, recognised from the names Windows already reports
//! (Win32_ComputerSystem Manufacturer and Model, Win32_BaseBoard Manufacturer
//! and Product). Read-only text matching: nothing is queried here.
//!
//! A handheld is named only from an exact maker plus model code. Anything
//! else stays unrecognised; Warden then treats the PC as any laptop or PC.
//! What it changes: the BIOS guide treats it like a laptop with the device
//! maker's own firmware (desktop board manuals don't apply, even though the
//! ROG Ally reports ASUS as its board maker), and graphics drivers point to
//! the device maker, because AMD's Adrenalin release notes say the package
//! doesn't support handheld gaming devices.

/// AMD Software: Adrenalin Edition 26.12.1 release notes (2026-12-16):
/// "AMD Software: Adrenalin Edition does not include support for handheld
/// gaming devices. Users should check with the OEM for device specific
/// drivers."
pub const AMD_HANDHELD_NOTE: &str =
    "https://www.amd.com/en/resources/support-articles/release-notes/RN-RAD-WIN-26-12-1.html";

#[derive(Debug, PartialEq, Eq)]
pub struct Handheld {
    /// As the maker names it.
    pub name: &'static str,
    /// The device maker, as people say it.
    pub maker: &'static str,
    /// Where the model code comes from (official where there is one).
    pub id_source: &'static str,
    /// The maker's support page for drivers and BIOS updates, when read.
    pub support_url: Option<&'static str>,
    /// One sourced sentence about the maker's own tools, if any.
    pub tools: Option<&'static str>,
}

const ASUS_ACSE: &str = "ASUS's BIOS notes for this model say some BIOS features need Armoury Crate SE, its \
                         control app.";

/// Which name Windows reports carries the model code.
#[derive(Clone, Copy)]
enum By {
    /// Win32_BaseBoard.Product starting with the code (ASUS).
    Board,
    /// Win32_ComputerSystem.Model starting with the code (Lenovo: the
    /// machine type, then the rest of the part number).
    System,
    /// Win32_ComputerSystem.Model equal to the code (Valve: the code name).
    SystemExact,
}

/// (maker prefix, where the code is, model code, handheld). Compared with
/// case ignored.
#[rustfmt::skip]
const HANDHELDS: &[(&str, By, &str, Handheld)] = &[
    ("asustek", By::Board, "RC71L", Handheld {
        name: "ROG Ally (2023)", maker: "ASUS",
        id_source: "ASUS support names the model RC71L; Linux asus-wmi.c matches the board name RC71L",
        support_url: Some("https://www.asus.com/us/supportonly/rc71l/helpdesk_bios/"),
        tools: Some(ASUS_ACSE),
    }),
    ("asustek", By::Board, "RC72LA", Handheld {
        name: "ROG Ally X (2024)", maker: "ASUS",
        id_source: "ASUS support names the model RC72LA; Linux asus-wmi.c matches the board name RC72L",
        support_url: Some("https://www.asus.com/us/supportonly/rc72la/helpdesk_bios/"),
        tools: Some(ASUS_ACSE),
    }),
    ("lenovo", By::System, "83E1", Handheld {
        name: "Legion Go (8APU1)", maker: "Lenovo",
        id_source: "Lenovo PSREF, Legion Go 8APU1 spec: machine type 83E1",
        support_url: None, tools: None,
    }),
    ("lenovo", By::System, "83N6", Handheld {
        name: "Legion Go S (8APU1)", maker: "Lenovo",
        id_source: "Lenovo PSREF, Legion Go S 8APU1 spec: machine type 83N6",
        support_url: None, tools: None,
    }),
    ("lenovo", By::System, "83L3", Handheld {
        name: "Legion Go S (8ARP1)", maker: "Lenovo",
        id_source: "Lenovo PSREF, Legion Go S 8ARP1 spec: machine type 83L3",
        support_url: None, tools: None,
    }),
    ("valve", By::SystemExact, "Jupiter", Handheld {
        name: "Steam Deck (LCD)", maker: "Valve",
        id_source: "Linux drm_panel_orientation_quirks.c: Valve Jupiter (secondary source)",
        support_url: None, tools: None,
    }),
    ("valve", By::SystemExact, "Galileo", Handheld {
        name: "Steam Deck (OLED)", maker: "Valve",
        id_source: "Linux drm_panel_orientation_quirks.c: Valve Galileo (secondary source)",
        support_url: None, tools: None,
    }),
];

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.trim().get(..prefix.len()).is_some_and(|h| h.eq_ignore_ascii_case(prefix))
}

/// The handheld these names belong to, if Warden knows it. The maker must
/// match as well as the model code, so another maker's part number that
/// happens to start the same way is never taken for one.
pub fn identify(
    system_maker: Option<&str>,
    system_model: Option<&str>,
    board_maker: Option<&str>,
    board_model: Option<&str>,
) -> Option<&'static Handheld> {
    HANDHELDS.iter().find_map(|(maker, by, code, h)| {
        let (who, what) = match by {
            By::Board => (board_maker.or(system_maker), board_model),
            By::System | By::SystemExact => (system_maker, system_model),
        };
        let model_fits = what.is_some_and(|m| match by {
            By::SystemExact => m.trim().eq_ignore_ascii_case(code),
            By::Board | By::System => starts_with_ci(m, code),
        });
        (who.is_some_and(|m| starts_with_ci(m, maker)) && model_fits).then_some(h)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASUS: &str = "ASUSTeK COMPUTER INC.";
    const MSI: &str = "Micro-Star International Co., Ltd.";

    #[test]
    fn handhelds_from_the_names_windows_reports() {
        let name = |sm, smod, bm, bmod| identify(sm, smod, bm, bmod).map(|h| h.name);
        assert_eq!(name(Some(ASUS), Some("ROG Ally RC71L_RC71L"), Some(ASUS), Some("RC71L")), Some("ROG Ally (2023)"));
        assert_eq!(
            name(Some(ASUS), Some("ROG Ally X RC72LA_RC72LA"), Some(ASUS), Some("RC72LA")),
            Some("ROG Ally X (2024)")
        );
        assert_eq!(name(Some("LENOVO"), Some("83E1"), Some("LENOVO"), Some("LNVNB161216")), Some("Legion Go (8APU1)"));
        assert_eq!(name(Some("LENOVO"), Some("83E1000RCD"), None, None), Some("Legion Go (8APU1)"));
        assert_eq!(name(Some("LENOVO"), Some("83N6000AUS"), None, None), Some("Legion Go S (8APU1)"));
        assert_eq!(name(Some("LENOVO"), Some("83L3001VUS"), None, None), Some("Legion Go S (8ARP1)"));
        assert_eq!(name(Some("Valve"), Some("Jupiter"), Some("Valve"), Some("Jupiter")), Some("Steam Deck (LCD)"));
        assert_eq!(name(Some("Valve"), Some("Galileo"), Some("Valve"), Some("Galileo")), Some("Steam Deck (OLED)"));
    }

    #[test]
    fn other_pcs_and_unknown_models_stay_unrecognised() {
        let none = |sm, smod, bm, bmod| assert_eq!(identify(sm, smod, bm, bmod), None, "{smod:?} {bmod:?}");
        // A desktop ASUS board and an ASUS laptop.
        none(
            Some("System manufacturer"),
            Some("System Product Name"),
            Some(ASUS),
            Some("ROG STRIX B650E-F GAMING WIFI"),
        );
        none(Some(ASUS), Some("ROG Zephyrus G14 GA402RJ"), Some(ASUS), Some("GA402RJ"));
        // The ROG Xbox Ally (RC73) and Legion Go 2 aren't sourced yet: unknown.
        none(Some(ASUS), Some("ROG Xbox Ally X RC73XA"), Some(ASUS), Some("RC73XA"));
        none(Some("LENOVO"), Some("83N1"), None, None);
        // The model code with another maker, a longer code name, or nothing read.
        none(Some("Dell Inc."), Some("83E1"), None, None);
        none(Some(MSI), None, Some(MSI), Some("RC71L"));
        none(Some("Valve"), Some("Jupiter2"), None, None);
        none(None, None, None, None);
    }

    #[test]
    fn every_entry_cites_where_its_code_comes_from() {
        for (_, _, code, h) in HANDHELDS {
            assert!(h.id_source.contains(code.trim_end_matches('A')), "{}", h.name);
            assert!(h.support_url.is_none_or(|u| u.starts_with("https://")), "{}", h.name);
        }
        assert!(AMD_HANDHELD_NOTE.starts_with("https://www.amd.com/"));
    }
}
