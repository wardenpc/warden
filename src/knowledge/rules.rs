//! Applicability rules of the knowledge catalogue: which hardware an entry is
//! for. A rule is a set of conditions that must all hold; a list condition
//! holds when any of its values matches. A fact Warden couldn't read never
//! matches a condition that asks for it, so unknown hardware gets nothing
//! that was written for specific hardware.
//!
//! Rules are plain strings in the catalogue so new hardware needs no app
//! update. A condition this version of Warden doesn't know makes the rule
//! match nothing (never everything), so a newer catalogue can't widen advice
//! on an older Warden.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::board::BoardVendor;
use super::gpu::Arch;

/// What Warden knows about this PC, as the catalogue names things.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// "amd" or "intel".
    pub cpu_vendor: Option<&'static str>,
    /// The processor name Windows reports.
    pub cpu_model: Option<String>,
    /// Families Warden derives from the name, e.g. "ryzen_9000",
    /// "intel_raptor_lake", "intel_arrow_lake_desktop".
    pub cpu_families: Vec<String>,
    pub x3d: Option<bool>,
    pub dual_ccd_x3d: Option<bool>,
    /// "am5", "am4", "lga1700", "lga1851".
    pub platform: Option<&'static str>,
    /// Chipset from the board name, e.g. "B650".
    pub chipset: Option<&'static str>,
    /// "msi", "asus", "gigabyte", "asrock", "biostar", "nzxt".
    pub board_vendor: Option<&'static str>,
    /// The board model Windows reports.
    pub board_model: Option<String>,
    /// "rdna4", "ada", "battlemage", ...
    pub gpu_arch: Option<&'static str>,
    /// `Some(true)` only when Windows reports a battery.
    pub laptop: Option<bool>,
}

pub fn vendor_id(v: BoardVendor) -> &'static str {
    match v {
        BoardVendor::Asus => "asus",
        BoardVendor::Msi => "msi",
        BoardVendor::Gigabyte => "gigabyte",
        BoardVendor::Asrock => "asrock",
        BoardVendor::Biostar => "biostar",
        BoardVendor::Nzxt => "nzxt",
    }
}

pub fn vendor_from_id(id: &str) -> Option<BoardVendor> {
    [
        BoardVendor::Asus,
        BoardVendor::Msi,
        BoardVendor::Gigabyte,
        BoardVendor::Asrock,
        BoardVendor::Biostar,
        BoardVendor::Nzxt,
    ]
    .into_iter()
    .find(|v| vendor_id(*v) == id)
}

pub fn arch_id(a: Arch) -> &'static str {
    match a {
        Arch::Polaris => "polaris",
        Arch::Vega => "vega",
        Arch::Rdna1 => "rdna1",
        Arch::Rdna2 => "rdna2",
        Arch::Maxwell => "maxwell",
        Arch::Pascal => "pascal",
        Arch::Volta => "volta",
        Arch::Turing => "turing",
        Arch::Rdna3 => "rdna3",
        Arch::Rdna4 => "rdna4",
        Arch::Ampere => "ampere",
        Arch::Ada => "ada",
        Arch::Blackwell => "blackwell",
        Arch::Alchemist => "alchemist",
        Arch::Battlemage => "battlemage",
    }
}

/// A board model as compared with the catalogue: case and repeated spaces
/// ignored, and MSI's trailing "(MS-7D77)" project code dropped, with or
/// without a space before it ("...DDR4(MS-7D91)" is reported too). Other
/// brackets are part of the name: ASUS "(WI-FI)" tells WiFi and non-WiFi
/// boards apart.
pub fn normalize_model(model: &str) -> String {
    let mut m = model.trim();
    if let Some(open) = m.rfind('(') {
        let code = &m[open..];
        let is_msi_code = code.len() == 9
            && code.is_ascii()
            && code[1..4].eq_ignore_ascii_case("ms-")
            && code[4..8].bytes().all(|b| b.is_ascii_alphanumeric())
            && code.ends_with(')');
        if is_msi_code {
            m = &m[..open];
        }
    }
    m.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

/// One applicability rule (see the module docs). Every field is optional.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Rule {
    #[serde(default)]
    pub cpu_vendor: Vec<String>,
    #[serde(default)]
    pub cpu_family: Vec<String>,
    /// Part of the processor name, e.g. "9800X3D" (case ignored): for claims
    /// measured on one processor only.
    #[serde(default)]
    pub cpu_model: Vec<String>,
    #[serde(default)]
    pub x3d: Option<bool>,
    #[serde(default)]
    pub dual_ccd_x3d: Option<bool>,
    #[serde(default)]
    pub platform: Vec<String>,
    #[serde(default)]
    pub chipset: Vec<String>,
    #[serde(default)]
    pub board_vendor: Vec<String>,
    /// Exact board models (see `normalize_model`).
    #[serde(default)]
    pub board_model: Vec<String>,
    #[serde(default)]
    pub gpu_arch: Vec<String>,
    /// "desktop" (anything not reported as a laptop) or "laptop".
    #[serde(default)]
    pub form: Option<String>,
    /// Conditions this Warden doesn't know: the rule then matches nothing.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, serde_json::Value>,
}

fn any_of(want: &[String], fact: Option<&str>) -> bool {
    want.is_empty() || fact.is_some_and(|f| want.iter().any(|w| w.eq_ignore_ascii_case(f)))
}

fn flag(want: Option<bool>, fact: Option<bool>) -> bool {
    want.is_none() || want == fact
}

impl Rule {
    pub fn matches(&self, f: &Facts) -> bool {
        if !self.unknown.is_empty() {
            return false;
        }
        let model = f.cpu_model.as_deref().map(str::to_ascii_lowercase);
        let cpu_model = self.cpu_model.is_empty()
            || model.as_deref().is_some_and(|m| self.cpu_model.iter().any(|w| m.contains(&w.to_ascii_lowercase())));
        let family =
            self.cpu_family.is_empty() || self.cpu_family.iter().any(|w| f.cpu_families.iter().any(|c| c == w));
        let board = f.board_model.as_deref().map(normalize_model);
        let board_model = self.board_model.is_empty()
            || board.as_deref().is_some_and(|b| self.board_model.iter().any(|w| normalize_model(w) == b));
        let form = match self.form.as_deref() {
            None => true,
            Some("desktop") => f.laptop != Some(true),
            Some("laptop") => f.laptop == Some(true),
            Some(_) => false,
        };
        any_of(&self.cpu_vendor, f.cpu_vendor)
            && family
            && cpu_model
            && flag(self.x3d, f.x3d)
            && flag(self.dual_ccd_x3d, f.dual_ccd_x3d)
            && any_of(&self.platform, f.platform)
            && any_of(&self.chipset, f.chipset)
            && any_of(&self.board_vendor, f.board_vendor)
            && board_model
            && any_of(&self.gpu_arch, f.gpu_arch)
            && form
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(json: &str) -> Rule {
        serde_json::from_str(json).unwrap()
    }

    fn reference() -> Facts {
        Facts {
            cpu_vendor: Some("amd"),
            cpu_model: Some("AMD Ryzen 7 9800X3D 8-Core Processor".into()),
            cpu_families: vec!["ryzen_9000".into()],
            x3d: Some(true),
            dual_ccd_x3d: Some(false),
            platform: Some("am5"),
            chipset: Some("B650"),
            board_vendor: Some("msi"),
            board_model: Some("PRO B650M-A WIFI (MS-7D77)".into()),
            gpu_arch: Some("rdna4"),
            laptop: Some(false),
        }
    }

    #[test]
    fn empty_rule_matches_everything_and_conditions_combine() {
        assert!(Rule::default().matches(&reference()));
        assert!(Rule::default().matches(&Facts::default()));
        assert!(rule(r#"{"cpu_vendor":["intel","AMD"],"platform":["am5"],"form":"desktop"}"#).matches(&reference()));
        assert!(!rule(r#"{"cpu_vendor":["amd"],"platform":["am4"]}"#).matches(&reference()));
        assert!(rule(r#"{"cpu_family":["ryzen_9000"],"x3d":true,"dual_ccd_x3d":false}"#).matches(&reference()));
        assert!(!rule(r#"{"dual_ccd_x3d":true}"#).matches(&reference()));
        assert!(rule(r#"{"gpu_arch":["rdna4"],"chipset":["b650"],"board_vendor":["msi"]}"#).matches(&reference()));
    }

    #[test]
    fn processor_claims_match_only_that_processor() {
        let r = rule(r#"{"cpu_model":["9800X3D"]}"#);
        assert!(r.matches(&reference()));
        let mut f = reference();
        f.cpu_model = Some("AMD Ryzen 9 9950X3D 16-Core Processor".into());
        assert!(!r.matches(&f));
        f.cpu_model = None;
        assert!(!r.matches(&f));
    }

    #[test]
    fn unknown_facts_and_unknown_conditions_never_match() {
        let f = Facts::default();
        assert!(!rule(r#"{"platform":["am5"]}"#).matches(&f));
        assert!(!rule(r#"{"x3d":false}"#).matches(&f));
        assert!(rule(r#"{"form":"desktop"}"#).matches(&f), "unknown form counts as desktop, as before");
        assert!(!rule(r#"{"form":"laptop"}"#).matches(&f));
        assert!(!rule(r#"{"form":"tablet"}"#).matches(&reference()));
        assert!(!rule(r#"{"socket_revision":["2"]}"#).matches(&reference()), "a newer condition matches nothing");
    }

    #[test]
    fn board_models_match_exactly_without_the_project_code() {
        assert_eq!(normalize_model("PRO B650M-A WIFI (MS-7D77)"), "pro b650m-a wifi");
        assert_eq!(normalize_model("  TUF GAMING   X870-PLUS WIFI "), "tuf gaming x870-plus wifi");
        // Reported with no space before the code (linux-hardware DMI dumps).
        assert_eq!(normalize_model("MAG Z790 TOMAHAWK WIFI DDR4(MS-7D91)"), "mag z790 tomahawk wifi ddr4");
        assert_eq!(normalize_model("MAG B860 TOMAHAWK WIFI (ms-7e39)"), "mag b860 tomahawk wifi");
        // Other brackets stay: ASUS WiFi and non-WiFi boards are different boards.
        assert_eq!(normalize_model("ROG STRIX B550-F GAMING (WI-FI)"), "rog strix b550-f gaming (wi-fi)");
        assert_ne!(normalize_model("ROG STRIX B550-F GAMING (WI-FI)"), normalize_model("ROG STRIX B550-F GAMING"));
        assert_eq!(normalize_model("B760M DS3H (AX)"), "b760m ds3h (ax)");
        // Non-ASCII near the end never splits a character.
        assert_eq!(normalize_model("Board (Ü-1234)"), "board (Ü-1234)", "only ASCII letters are lowered");
        let r = rule(r#"{"board_model":["PRO B650M-A WIFI","PRO B650M-A"]}"#);
        assert!(r.matches(&reference()));
        let mut f = reference();
        f.board_model = Some("PRO B650M-A II".into());
        assert!(!r.matches(&f), "a different board whose name starts the same");
    }

    #[test]
    fn ids_round_trip() {
        for v in [BoardVendor::Asus, BoardVendor::Msi, BoardVendor::Gigabyte, BoardVendor::Asrock] {
            assert_eq!(vendor_from_id(vendor_id(v)), Some(v));
        }
        assert_eq!(vendor_from_id("dell"), None);
    }
}
