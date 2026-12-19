//! The hardware knowledge catalogue (docs/design/v0.8-knowledge-catalogue.md):
//! BIOS settings with their evidence, vendor menu paths, vendor keys and board
//! recovery facts, as versioned JSON shards listed in a signed index.
//!
//! The catalogue built from `data/knowledge/` is compiled into Warden, so it
//! works fully offline. A newer signed catalogue downloaded by
//! [`super::update`] replaces it whole (no mixing of versions). Parsing is
//! per entry: an entry this Warden can't read is left out, never guessed at.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, RwLock};

use serde::Deserialize;

use super::board::BoardVendor;
use super::rules::{self, Rule};

/// Index format this Warden reads. A catalogue with another schema is never
/// used (a newer one is for a newer Warden).
pub const SCHEMA: u32 = 1;

// ---------------------------------------------------------------------------
// Index
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ShardRef {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// Where a published shard is downloaded from, relative to the catalogue
    /// address. Published catalogues use the immutable, content-addressed
    /// `shards/<sha256>.json`, so a CDN can never serve other bytes there for
    /// a new index. An index without it (the built-in one) means
    /// `shards/<name>`. Only those two forms are accepted.
    #[serde(default)]
    pub path: Option<String>,
}

impl ShardRef {
    /// The download path relative to the catalogue address. Comes only from
    /// the signed index (checked by `Index::parse`), never from this PC.
    pub fn remote_path(&self) -> String {
        self.path.clone().unwrap_or_else(|| format!("shards/{}", self.name))
    }
}

/// The content-addressed path of a shard with this SHA-256.
pub fn content_path(sha256: &str) -> String {
    format!("shards/{sha256}.json")
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Index {
    pub schema: u32,
    /// Increases with every published catalogue; never goes back.
    pub version: u64,
    /// "YYYY-MM-DD".
    pub generated: String,
    /// "YYYY-MM-DD", signed with the rest (optional). A downloaded index past
    /// this date is refused, so a replayed old index can't pass as current
    /// (a "freeze"), and a cached one past it is named as stale.
    #[serde(default)]
    pub expires: Option<String>,
    pub shards: Vec<ShardRef>,
}

/// "YYYY-MM-DD" with digits only (compared as text, which sorts by date).
pub fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Shard file names: lowercase letters, digits, '-' and '_', ending ".json".
/// They become part of a download URL and a file name, so nothing else.
pub fn valid_shard_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else { return false };
    !stem.is_empty()
        && stem.len() <= 64
        && stem.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

impl Index {
    pub fn parse(bytes: &[u8]) -> Result<Index, String> {
        let i: Index = serde_json::from_slice(bytes).map_err(|e| format!("index unreadable: {e}"))?;
        if i.schema != SCHEMA {
            return Err(format!("index schema {} isn't supported (this Warden reads {SCHEMA})", i.schema));
        }
        if i.shards.is_empty() {
            return Err("index lists no shards".into());
        }
        if let Some(e) = &i.expires {
            if !is_date(e) || (is_date(&i.generated) && e.as_str() < i.generated.as_str()) {
                return Err(format!("bad expiry date {e:?}"));
            }
        }
        let mut seen = HashSet::new();
        for s in &i.shards {
            if !valid_shard_name(&s.name) || !seen.insert(s.name.as_str()) {
                return Err(format!("bad shard name {:?}", s.name));
            }
            if s.sha256.len() != 64 || !s.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
                return Err(format!("bad hash for {}", s.name));
            }
            // A path, if given, must be the content address of this very hash:
            // nothing else can become a download address.
            if s.path.as_ref().is_some_and(|p| *p != content_path(&s.sha256)) {
                return Err(format!("bad path for {}", s.name));
            }
        }
        Ok(i)
    }
}

// ---------------------------------------------------------------------------
// Entries
// ---------------------------------------------------------------------------

/// How strongly Warden suggests a setting.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// Documented or measured benefit, low risk, easy to undo.
    Recommended,
    /// Measured benefit with a cost (power, heat) or a game-dependent effect.
    Optional,
    /// Needs your own stability testing, or the evidence is mostly reports.
    Advanced,
    /// Keep it as it is: games or Windows security need it, or there's no
    /// evidence of a gain.
    LeaveAsIs,
}

impl Class {
    pub fn label(self) -> &'static str {
        match self {
            Class::Recommended => "Recommended",
            Class::Optional => "Optional",
            Class::Advanced => "Advanced",
            Class::LeaveAsIs => "Leave as it is",
        }
    }
}

/// What kind of evidence a source is. Shown with every source and never
/// treated as equivalent.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// The hardware, firmware or software maker's own documentation.
    Official,
    /// Measured by an independent reviewer or lab.
    IndependentMeasurement,
    /// Reports from users, forums or news without a controlled measurement.
    Community,
    /// Untested or contested; for information only.
    Experimental,
}

impl Evidence {
    pub fn label(self) -> &'static str {
        match self {
            Evidence::Official => "Official",
            Evidence::IndependentMeasurement => "Measured",
            Evidence::Community => "Community",
            Evidence::Experimental => "Experimental",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Source {
    pub url: String,
    pub title: String,
    /// "YYYY-MM-DD" (or shorter) when the source shows a date.
    #[serde(default)]
    pub published: Option<String>,
    pub category: Evidence,
}

/// Statuses Warden works out from live readings rather than catalogue text.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Computed {
    BiosUpdate,
    MemoryProfile,
    Rebar,
    KeepSecurity,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Suggested,
    AlreadySet,
    Keep,
    Unknown,
}

/// A status text for the PCs its rule matches. The first match is used.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Variant {
    #[serde(default)]
    pub applies: Rule,
    pub kind: Kind,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum StatusRule {
    Computed(Computed),
    Variants(Vec<Variant>),
}

/// One BIOS setting and what Warden knows about it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Setting {
    pub id: String,
    /// Position on the page (lower first).
    pub order: i64,
    pub name: String,
    pub class: Class,
    /// The PCs it's shown for (default: every PC).
    #[serde(default)]
    pub applies: Rule,
    pub status: StatusRule,
    pub what: String,
    pub benefit: String,
    pub risks: String,
    /// A safe value to start from.
    pub start: String,
    /// When to keep the default.
    pub leave_default: String,
    /// How Warden (or the user) can tell from Windows that it took effect.
    pub check: String,
    pub sources: Vec<Source>,
}

/// Where a navigation step comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verified {
    /// From the vendor's manual: the document's address and page.
    Documentation { url: String, page: String },
    /// Checked on a real board (which one, and the BIOS version).
    Hardware(String),
}

/// A menu path for one setting on one vendor's boards.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuPath {
    pub setting: String,
    pub vendor: BoardVendor,
    /// Platform, chipsets and so on it holds for.
    pub applies: Rule,
    pub path: String,
    pub verified: Verified,
}

/// How to enter the BIOS, reset it and save settings, for one vendor's boards
/// on one platform.
#[derive(Clone, Debug, PartialEq)]
pub struct VendorKeys {
    pub vendor: BoardVendor,
    /// "am5", "lga1851", ...
    pub platform: String,
    /// Chipsets (or other conditions) within the platform, when the vendor's
    /// manuals differ by series. The first matching entry is used.
    pub applies: Rule,
    pub enter: String,
    pub defaults: String,
    pub profile: String,
    pub url: String,
}

/// Recovery facts from one board's own manual.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardManual {
    pub vendor: BoardVendor,
    /// The model the manual is for, as shown.
    pub model: String,
    /// Models it's matched against exactly (`rules::normalize_model`).
    pub match_models: Vec<String>,
    pub clear_cmos: String,
    pub safe_boot: Option<String>,
    pub flashback: Option<String>,
    pub url: String,
}

/// How sure Warden is of a PC maker's entry key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OemVerified {
    /// Read in the maker's own support document.
    Documentation,
    /// Only seen in a search summary of the maker's page (the page itself
    /// couldn't be opened). Always shown as unverified, never as fact.
    Unverified,
}

/// How to enter the firmware settings on one PC maker's prebuilts and
/// laptops. Their menus differ by model, so there are no menu paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OemKeys {
    /// The maker as shown ("Dell").
    pub maker: String,
    /// Prefixes of the manufacturer name Windows reports (case ignored).
    pub match_makers: Vec<String>,
    pub enter: String,
    pub verified: OemVerified,
    pub urls: Vec<String>,
}

// Raw forms, checked before use.

#[derive(Deserialize)]
struct RawOem {
    maker: String,
    match_makers: Vec<String>,
    enter: String,
    verified: String,
    urls: Vec<String>,
}

#[derive(Deserialize)]
struct RawMenuPath {
    setting: String,
    vendor: String,
    #[serde(default)]
    applies: Rule,
    path: String,
    #[serde(default)]
    manual_url: Option<String>,
    #[serde(default)]
    page: Option<String>,
    verified: String,
    #[serde(default)]
    checked_on: Option<String>,
}

#[derive(Deserialize)]
struct RawKeys {
    vendor: String,
    platform: String,
    #[serde(default)]
    applies: Rule,
    enter: String,
    defaults: String,
    profile: String,
    manual_url: String,
}

#[derive(Deserialize)]
struct RawBoard {
    vendor: String,
    model: String,
    match_models: Vec<String>,
    clear_cmos: String,
    #[serde(default)]
    safe_boot: Option<String>,
    #[serde(default)]
    flashback: Option<String>,
    manual_url: String,
}

fn https(url: &str) -> bool {
    url.starts_with("https://") && url.len() > "https://".len() && !url.chars().any(char::is_whitespace)
}

fn filled(s: &str) -> bool {
    !s.trim().is_empty()
}

fn setting_ok(s: &Setting) -> bool {
    let texts = [&s.id, &s.name, &s.what, &s.benefit, &s.risks, &s.start, &s.leave_default, &s.check];
    let status_ok = match &s.status {
        StatusRule::Computed(_) => true,
        StatusRule::Variants(v) => !v.is_empty() && v.iter().all(|v| filled(&v.text)),
    };
    texts.iter().all(|t| filled(t))
        && status_ok
        && !s.sources.is_empty()
        && s.sources.iter().all(|src| https(&src.url) && filled(&src.title))
}

// ---------------------------------------------------------------------------
// Catalogue
// ---------------------------------------------------------------------------

/// Where the active catalogue came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Compiled into this Warden.
    BuiltIn,
    /// Downloaded and verified; the date it was installed ("YYYY-MM-DD").
    Downloaded { installed: String },
}

#[derive(Debug)]
pub struct Catalogue {
    pub version: u64,
    pub generated: String,
    pub origin: Origin,
    pub settings: Vec<Setting>,
    pub menu_paths: Vec<MenuPath>,
    pub vendor_keys: Vec<VendorKeys>,
    pub boards: Vec<BoardManual>,
    pub oem_keys: Vec<OemKeys>,
    /// Entries left out because this Warden couldn't read or check them.
    pub skipped: usize,
    /// The index and the shard files it was built from (reused by updates
    /// for shards that didn't change).
    pub index: Index,
    pub files: BTreeMap<String, Vec<u8>>,
}

fn entries<T: serde::de::DeserializeOwned>(
    shard: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    skipped: &mut usize,
) -> Vec<T> {
    let Some(list) = shard.get(key) else { return Vec::new() };
    let Some(list) = list.as_array() else {
        *skipped += 1;
        return Vec::new();
    };
    list.iter()
        .filter_map(|v| {
            let parsed = serde_json::from_value(v.clone()).ok();
            if parsed.is_none() {
                *skipped += 1;
            }
            parsed
        })
        .collect()
}

impl Catalogue {
    /// Build from an index and its shard files. Every listed shard must be
    /// present with the listed size and SHA-256; any problem rejects the
    /// whole catalogue. Single entries that fail their checks are left out.
    pub fn from_parts(index: Index, files: BTreeMap<String, Vec<u8>>, origin: Origin) -> Result<Catalogue, String> {
        let mut skipped = 0;
        let mut settings: Vec<Setting> = Vec::new();
        let mut raw_paths: Vec<RawMenuPath> = Vec::new();
        let mut raw_keys: Vec<RawKeys> = Vec::new();
        let mut raw_boards: Vec<RawBoard> = Vec::new();
        let mut raw_oem: Vec<RawOem> = Vec::new();
        for s in &index.shards {
            let bytes = files.get(&s.name).ok_or_else(|| format!("shard {} is missing", s.name))?;
            if bytes.len() as u64 != s.size {
                return Err(format!("shard {} has the wrong size", s.name));
            }
            if super::sig::sha256_hex(bytes)? != s.sha256 {
                return Err(format!("shard {} doesn't match its hash", s.name));
            }
            let value: serde_json::Value =
                serde_json::from_slice(bytes).map_err(|e| format!("shard {} unreadable: {e}", s.name))?;
            let obj = value.as_object().ok_or_else(|| format!("shard {} isn't an object", s.name))?;
            settings.extend(entries::<Setting>(obj, "settings", &mut skipped));
            raw_paths.extend(entries::<RawMenuPath>(obj, "menu_paths", &mut skipped));
            raw_keys.extend(entries::<RawKeys>(obj, "vendor_keys", &mut skipped));
            raw_boards.extend(entries::<RawBoard>(obj, "boards", &mut skipped));
            raw_oem.extend(entries::<RawOem>(obj, "oem_keys", &mut skipped));
        }

        let mut ids = HashSet::new();
        let before = settings.len();
        settings.retain(|s| setting_ok(s) && ids.insert(s.id.clone()));
        skipped += before - settings.len();
        settings.sort_by_key(|s| s.order);
        if settings.is_empty() {
            return Err("the catalogue has no settings".into());
        }

        let mut menu_paths = Vec::new();
        for p in raw_paths {
            let verified = match p.verified.as_str() {
                "documentation" => match (p.manual_url, p.page) {
                    (Some(url), Some(page)) if https(&url) && filled(&page) => Verified::Documentation { url, page },
                    _ => {
                        skipped += 1;
                        continue;
                    }
                },
                "hardware" => match p.checked_on {
                    Some(b) if filled(&b) => Verified::Hardware(b),
                    _ => {
                        skipped += 1;
                        continue;
                    }
                },
                _ => {
                    skipped += 1;
                    continue;
                }
            };
            match rules::vendor_from_id(&p.vendor) {
                Some(vendor) if filled(&p.path) && ids.contains(&p.setting) => {
                    menu_paths.push(MenuPath { setting: p.setting, vendor, applies: p.applies, path: p.path, verified })
                }
                _ => skipped += 1,
            }
        }

        let mut vendor_keys = Vec::new();
        for k in raw_keys {
            match rules::vendor_from_id(&k.vendor) {
                Some(vendor)
                    if [&k.platform, &k.enter, &k.defaults, &k.profile].iter().all(|t| filled(t))
                        && https(&k.manual_url) =>
                {
                    vendor_keys.push(VendorKeys {
                        vendor,
                        platform: k.platform,
                        applies: k.applies,
                        enter: k.enter,
                        defaults: k.defaults,
                        profile: k.profile,
                        url: k.manual_url,
                    })
                }
                _ => skipped += 1,
            }
        }

        let mut boards = Vec::new();
        for b in raw_boards {
            let optional_ok = |o: &Option<String>| o.as_deref().is_none_or(filled);
            match rules::vendor_from_id(&b.vendor) {
                Some(vendor)
                    if filled(&b.model)
                        && !b.match_models.is_empty()
                        && b.match_models.iter().all(|m| filled(m))
                        && filled(&b.clear_cmos)
                        && optional_ok(&b.safe_boot)
                        && optional_ok(&b.flashback)
                        && https(&b.manual_url) =>
                {
                    boards.push(BoardManual {
                        vendor,
                        model: b.model,
                        match_models: b.match_models,
                        clear_cmos: b.clear_cmos,
                        safe_boot: b.safe_boot,
                        flashback: b.flashback,
                        url: b.manual_url,
                    })
                }
                _ => skipped += 1,
            }
        }

        let mut oem_keys = Vec::new();
        for o in raw_oem {
            let verified = match o.verified.as_str() {
                "documentation" => OemVerified::Documentation,
                "unverified" => OemVerified::Unverified,
                _ => {
                    skipped += 1;
                    continue;
                }
            };
            if filled(&o.maker)
                && filled(&o.enter)
                && !o.match_makers.is_empty()
                && o.match_makers.iter().all(|m| filled(m))
                && !o.urls.is_empty()
                && o.urls.iter().all(|u| https(u))
            {
                oem_keys.push(OemKeys {
                    maker: o.maker,
                    match_makers: o.match_makers,
                    enter: o.enter,
                    verified,
                    urls: o.urls,
                });
            } else {
                skipped += 1;
            }
        }

        Ok(Catalogue {
            version: index.version,
            generated: index.generated.clone(),
            origin,
            settings,
            menu_paths,
            vendor_keys,
            boards,
            oem_keys,
            skipped,
            index,
            files,
        })
    }

    #[cfg(test)]
    pub fn setting(&self, id: &str) -> Option<&Setting> {
        self.settings.iter().find(|s| s.id == id)
    }

    /// "version 1 from 2026-12-14, built into Warden" or
    /// "version 3 from 2026-12-20, updated 2026-12-21".
    pub fn describe(&self) -> String {
        let from = if self.generated.is_empty() { String::new() } else { format!(" from {}", self.generated) };
        match &self.origin {
            Origin::BuiltIn => format!("version {}{from}, built into Warden", self.version),
            Origin::Downloaded { installed } => format!("version {}{from}, updated {installed}", self.version),
        }
    }
}

// ---------------------------------------------------------------------------
// The built-in catalogue
// ---------------------------------------------------------------------------

const BUILT_IN_INDEX: &[u8] = include_bytes!("../../data/knowledge/index.json");

/// Every shard file in `data/knowledge/shards/` (a test checks the index
/// lists exactly these).
const BUILT_IN_SHARDS: &[(&str, &[u8])] = &[
    ("boards.json", include_bytes!("../../data/knowledge/shards/boards.json")),
    ("menus-asrock.json", include_bytes!("../../data/knowledge/shards/menus-asrock.json")),
    ("menus-asus.json", include_bytes!("../../data/knowledge/shards/menus-asus.json")),
    ("menus-biostar.json", include_bytes!("../../data/knowledge/shards/menus-biostar.json")),
    ("menus-gigabyte.json", include_bytes!("../../data/knowledge/shards/menus-gigabyte.json")),
    ("menus-msi.json", include_bytes!("../../data/knowledge/shards/menus-msi.json")),
    ("menus-nzxt.json", include_bytes!("../../data/knowledge/shards/menus-nzxt.json")),
    ("oem-keys.json", include_bytes!("../../data/knowledge/shards/oem-keys.json")),
    ("settings.json", include_bytes!("../../data/knowledge/shards/settings.json")),
    ("vendor-keys.json", include_bytes!("../../data/knowledge/shards/vendor-keys.json")),
];

pub fn built_in() -> Result<Catalogue, String> {
    let index = Index::parse(BUILT_IN_INDEX)?;
    let files = BUILT_IN_SHARDS.iter().map(|(n, b)| (n.to_string(), b.to_vec())).collect();
    Catalogue::from_parts(index, files, Origin::BuiltIn)
}

/// The built-in catalogue's version (0 if it somehow fails to load).
pub fn built_in_version() -> u64 {
    Index::parse(BUILT_IN_INDEX).map(|i| i.version).unwrap_or(0)
}

/// An empty catalogue: only if the built-in one can't be read (a build
/// mistake the tests catch). The guide then shows its general advice only.
fn empty() -> Catalogue {
    Catalogue {
        version: 0,
        generated: String::new(),
        origin: Origin::BuiltIn,
        settings: Vec::new(),
        menu_paths: Vec::new(),
        vendor_keys: Vec::new(),
        boards: Vec::new(),
        oem_keys: Vec::new(),
        skipped: 0,
        index: Index { schema: SCHEMA, version: 0, generated: String::new(), expires: None, shards: Vec::new() },
        files: BTreeMap::new(),
    }
}

// ---------------------------------------------------------------------------
// The active catalogue
// ---------------------------------------------------------------------------

static ACTIVE: RwLock<Option<Arc<Catalogue>>> = RwLock::new(None);

/// The catalogue Warden uses now: a verified download newer than the
/// built-in one, else the built-in one.
pub fn active() -> Arc<Catalogue> {
    if let Some(c) = ACTIVE.read().unwrap_or_else(|p| p.into_inner()).as_ref() {
        return c.clone();
    }
    let mut slot = ACTIVE.write().unwrap_or_else(|p| p.into_inner());
    slot.get_or_insert_with(|| Arc::new(built_in().unwrap_or_else(|_| empty()))).clone()
}

/// Replace the active catalogue (only with a newer, verified one).
pub fn set_active(c: Catalogue) {
    let mut slot = ACTIVE.write().unwrap_or_else(|p| p.into_inner());
    if slot.as_ref().is_none_or(|cur| c.version > cur.version) {
        *slot = Some(Arc::new(c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_catalogue_loads_completely() {
        let c = built_in().expect("built-in catalogue");
        assert_eq!(c.skipped, 0, "every built-in entry must be readable");
        assert_eq!(c.origin, Origin::BuiltIn);
        assert!(c.version >= 1);
        assert_eq!(c.settings.len(), 14);
        assert!(!c.menu_paths.is_empty() && !c.vendor_keys.is_empty() && !c.boards.is_empty());
        assert!(!c.oem_keys.is_empty());
        let names: Vec<_> = c.index.shards.iter().map(|s| s.name.as_str()).collect();
        let files: Vec<_> = BUILT_IN_SHARDS.iter().map(|s| s.0).collect();
        assert_eq!(names, files, "index.json lists exactly the bundled shards (run tools/catalogue/build-index.ps1)");
    }

    #[test]
    fn the_shard_folder_holds_only_bundled_shards() {
        // The folder as listed at build time (build.rs), so this runs without
        // the repository too (Windows Sandbox).
        let on_disk: &[&str] = include!(concat!(env!("OUT_DIR"), "/shard_files.rs"));
        let bundled: Vec<&str> = BUILT_IN_SHARDS.iter().map(|s| s.0).collect();
        assert_eq!(on_disk, bundled.as_slice());
    }

    #[test]
    fn every_source_has_a_category_and_every_path_a_page() {
        let c = built_in().unwrap();
        for s in &c.settings {
            assert!(s.sources.iter().all(|src| src.url.starts_with("https://") && !src.title.is_empty()), "{}", s.id);
        }
        for p in &c.menu_paths {
            let Verified::Documentation { url, page } = &p.verified else { panic!("{}", p.setting) };
            assert!(url.starts_with("https://") && !page.is_empty() && !p.path.is_empty(), "{}", p.setting);
        }
    }

    fn one_shard(json: &str) -> (Index, BTreeMap<String, Vec<u8>>) {
        let bytes = json.as_bytes().to_vec();
        let index = Index {
            schema: SCHEMA,
            version: 7,
            generated: "2026-12-14".into(),
            expires: None,
            shards: vec![ShardRef {
                name: "a.json".into(),
                size: bytes.len() as u64,
                sha256: super::super::sig::sha256_hex(&bytes).unwrap(),
                path: None,
            }],
        };
        (index, [("a.json".to_string(), bytes)].into())
    }

    const SETTING: &str = r#"{"id":"x","order":1,"name":"X","class":"optional",
        "status":{"variants":[{"kind":"unknown","text":"t"}]},
        "what":"w","benefit":"b","risks":"r","start":"s","leave_default":"l","check":"c",
        "sources":[{"url":"https://example.com","title":"T","category":"community"}]}"#;

    #[test]
    fn unreadable_entries_are_left_out_and_counted() {
        let bad_category = SETTING.replace("\"x\"", "\"y\"").replace("community", "rumour");
        let http_source = SETTING.replace("\"x\"", "\"z\"").replace("https://", "http://");
        let json = format!(
            r#"{{"settings":[{SETTING},{bad_category},{http_source},{SETTING}],
               "menu_paths":[{{"setting":"x","vendor":"msi","path":"A > B","verified":"documentation"}},
                             {{"setting":"x","vendor":"dell","path":"A","verified":"hardware","checked_on":"b"}},
                             {{"setting":"nope","vendor":"msi","path":"A","verified":"hardware","checked_on":"b"}},
                             {{"setting":"x","vendor":"msi","path":"A","verified":"hardware","checked_on":"board"}}],
               "future_section":[1,2]}}"#
        );
        let (index, files) = one_shard(&json);
        let c = Catalogue::from_parts(index, files, Origin::BuiltIn).unwrap();
        assert_eq!(c.settings.len(), 1);
        assert_eq!(c.menu_paths.len(), 1);
        assert_eq!(c.menu_paths[0].verified, Verified::Hardware("board".into()));
        // 2 bad settings + 1 duplicate + 3 bad paths.
        assert_eq!(c.skipped, 6);
    }

    #[test]
    fn a_shard_that_doesnt_match_the_index_rejects_the_catalogue() {
        let (mut index, files) = one_shard(&format!(r#"{{"settings":[{SETTING}]}}"#));
        assert!(Catalogue::from_parts(index.clone(), files.clone(), Origin::BuiltIn).is_ok());
        index.shards[0].size += 1;
        assert!(Catalogue::from_parts(index.clone(), files.clone(), Origin::BuiltIn).is_err());
        index.shards[0].size -= 1;
        index.shards[0].sha256 = "0".repeat(64);
        assert!(Catalogue::from_parts(index.clone(), files.clone(), Origin::BuiltIn).is_err());
        let (index, _) = one_shard(&format!(r#"{{"settings":[{SETTING}]}}"#));
        assert!(Catalogue::from_parts(index, BTreeMap::new(), Origin::BuiltIn).is_err(), "missing shard");
        let (index, files) = one_shard(r#"{"settings":[]}"#);
        assert!(Catalogue::from_parts(index, files, Origin::BuiltIn).is_err(), "no settings");
    }

    #[test]
    fn index_checks() {
        let ok = r#"{"schema":1,"version":3,"generated":"2026-12-14","shards":[{"name":"a-b_1.json","size":1,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#;
        assert!(Index::parse(ok.as_bytes()).is_ok());
        assert!(Index::parse(ok.replace("\"schema\":1", "\"schema\":2").as_bytes()).is_err());
        for name in ["../a.json", "a.JSON", "A.json", ".json", "a/b.json", "a.json?x=1", "a b.json"] {
            assert!(Index::parse(ok.replace("a-b_1.json", name).as_bytes()).is_err(), "{name}");
        }
        assert!(Index::parse(ok.replace("\"0000", "\"ABCD").as_bytes()).is_err(), "uppercase hash");
        let dup = ok.replace("}]}", "},{\"name\":\"a-b_1.json\",\"size\":1,\"sha256\":\"0000000000000000000000000000000000000000000000000000000000000000\"}]}");
        assert!(Index::parse(dup.as_bytes()).is_err());
    }

    #[test]
    fn a_shard_path_must_be_the_content_address_of_its_hash() {
        let h = "ab".repeat(32);
        let good = format!("shards/{h}.json");
        let ok = format!(
            r#"{{"schema":1,"version":3,"generated":"2026-12-14","shards":[{{"name":"a.json","size":1,"sha256":"{h}","path":"{good}"}}]}}"#
        );
        assert_eq!(Index::parse(ok.as_bytes()).unwrap().shards[0].remote_path(), good);
        let other = "cd".repeat(32);
        for bad in [
            format!("shards/{other}.json"),
            "shards/a.json".to_string(),
            format!("/{good}"),
            format!("../{good}"),
            format!("v3/{good}"),
            format!("{good}?board=x"),
            format!("https://elsewhere.example/{good}"),
            format!("shards/{}.json", h.to_ascii_uppercase()),
            String::new(),
        ] {
            let json = ok.replace(&format!(r#""path":"{good}""#), &format!(r#""path":"{bad}""#));
            assert!(Index::parse(json.as_bytes()).is_err(), "{bad}");
        }
        let null_path = ok.replace(&format!(r#""path":"{good}""#), r#""path":null"#);
        assert_eq!(Index::parse(null_path.as_bytes()).unwrap().shards[0].remote_path(), "shards/a.json");
        // No path: the layout by name.
        let legacy = ok.replace(&format!(r#","path":"{good}""#), "");
        assert_eq!(Index::parse(legacy.as_bytes()).unwrap().shards[0].remote_path(), "shards/a.json");
        // The built-in index has no paths and still reads.
        assert!(Index::parse(BUILT_IN_INDEX).unwrap().shards.iter().all(|s| s.path.is_none()));
    }
}

/// Property tests (security review before 1.0): any index or shard bytes give
/// a catalogue or an error, never a panic, and an accepted index always meets
/// the checks.
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    fn index_json(names: &[String], hashes: &[String], version: u64) -> serde_json::Value {
        let shards: Vec<_> = names
            .iter()
            .zip(hashes)
            .map(|(n, h)| serde_json::json!({"name": n, "size": 1, "sha256": h, "path": content_path(h)}))
            .collect();
        serde_json::json!({"schema": SCHEMA, "version": version, "generated": "2026-12-14",
                           "expires": "2027-03-01", "shards": shards})
    }

    fn valid_index() -> impl Strategy<Value = (Vec<String>, Vec<String>, u64)> {
        (
            proptest::collection::btree_set("[a-z0-9_-]{1,20}\\.json", 1..4),
            proptest::collection::vec("[0-9a-f]{64}", 4),
            any::<u64>(),
        )
            .prop_map(|(names, hashes, v)| {
                let names: Vec<String> = names.into_iter().collect();
                let n = names.len();
                (names, hashes[..n].to_vec(), v)
            })
    }

    /// An accepted index meets every check `Index::parse` documents.
    fn meets_checks(i: &Index) -> bool {
        i.schema == SCHEMA
            && !i.shards.is_empty()
            && i.shards.iter().all(|s| {
                valid_shard_name(&s.name)
                    && s.sha256.len() == 64
                    && s.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                    && s.path.as_ref().is_none_or(|p| *p == content_path(&s.sha256))
            })
    }

    proptest! {
        #![proptest_config(crate::util::proptest_config(256))]

        #[test]
        fn random_bytes_are_not_an_index(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            if let Ok(i) = Index::parse(&bytes) {
                prop_assert!(meets_checks(&i));
            }
        }

        /// A valid index with one byte changed or cut short: refused, or still
        /// meets every check.
        #[test]
        fn a_damaged_index_is_refused_or_still_valid(
            (names, hashes, v) in valid_index(),
            at in any::<proptest::sample::Index>(),
            byte in any::<u8>(),
            cut in any::<bool>(),
        ) {
            let mut b = serde_json::to_vec(&index_json(&names, &hashes, v)).unwrap();
            let i = at.index(b.len());
            if cut { b.truncate(i) } else { b[i] = byte }
            if let Ok(i) = Index::parse(&b) {
                prop_assert!(meets_checks(&i));
            }
        }

        #[test]
        fn a_valid_index_round_trips((names, hashes, v) in valid_index()) {
            let i = Index::parse(&serde_json::to_vec(&index_json(&names, &hashes, v)).unwrap()).unwrap();
            prop_assert_eq!(i.version, v);
            prop_assert_eq!(i.shards.iter().map(|s| s.name.clone()).collect::<Vec<_>>(), names);
            prop_assert_eq!(i.shards.iter().map(|s| s.sha256.clone()).collect::<Vec<_>>(), hashes);
        }

        /// Shard bytes that match their index entry but hold anything: a
        /// catalogue or an error, never a panic.
        #[test]
        fn any_shard_content_gives_a_catalogue_or_an_error(shard in prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..512),
            "(?s)\\{\"settings\":\\[.{0,200}".prop_map(String::into_bytes),
        ]) {
            let index = Index {
                schema: SCHEMA,
                version: 1,
                generated: "2026-12-14".into(),
                expires: None,
                shards: vec![ShardRef {
                    name: "a.json".into(),
                    size: shard.len() as u64,
                    sha256: super::super::sig::sha256_hex(&shard).unwrap(),
                    path: None,
                }],
            };
            let _ = Catalogue::from_parts(index, [("a.json".to_string(), shard)].into(), Origin::BuiltIn);
        }
    }
}
