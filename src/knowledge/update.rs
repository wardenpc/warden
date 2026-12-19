//! Online updates of the knowledge catalogue (docs/design/v0.8-knowledge-catalogue.md).
//!
//! At most once a day, at start, on a background thread: fetch `index.json`
//! and `index.sig` from the catalogue address, check the signature against
//! the production key, and if the catalogue is newer than the active one,
//! fetch only the shards whose hash changed, check each, and install the new
//! catalogue whole (it replaces the old one; versions are never mixed).
//!
//! Privacy: every request is a plain GET under the base address of
//! `index.json`, `index.sig` or a shard path the signed index names (no query
//! strings, no per-board addresses, nothing about this PC), so the server
//! can't learn what hardware asked. Published shards are content-addressed
//! (`shards/<sha256>.json`) and never change, so a CDN can't mix an old shard
//! into a new release; a mismatch is rejected anyway. Offline or on any failure
//! Warden keeps the catalogue it has and records why; the UI never waits.
//!
//! Cache (`%LOCALAPPDATA%\Warden\knowledge`): `v<version>\` holds the signed
//! index, its signature and the shards; `active.json` names the version in
//! use and is replaced in one step after the folder is complete; `state.json`
//! records the last check. At start the cache is used only if its signature
//! and hashes verify and its version is newer than the built-in catalogue.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::catalogue::{self, Catalogue, Index, Origin};
use super::http::{Transport, WinHttp};
use super::sig;

/// Where published catalogues live (`<base>index.json`, `<base>index.sig`,
/// and the shard paths the signed index names). Set only when Warden is
/// compiled, from the `WARDEN_CATALOGUE_URL` environment variable of the
/// build (the maintainer's release build; docs/design/v0.8-knowledge-catalogue.md,
/// "Production hosting on Cloudflare R2"). Never read from a file, the
/// registry or the environment at run time. Empty or unset: online updates
/// are off in this build.
pub const BASE_URL: &str = match option_env!("WARDEN_CATALOGUE_URL") {
    Some(u) => u,
    None => "",
};

// A build with a catalogue address that isn't `https://host/...` ending in
// `/` doesn't compile, so a mistyped address can't ship.
const _: () = assert!(
    build_url_ok(BASE_URL),
    "WARDEN_CATALOGUE_URL must be empty or an https:// address ending in / (no query, user name or fragment)"
);

/// Compile-time check of `WARDEN_CATALOGUE_URL`: empty, or `https://`, a
/// host, a path ending in `/`, printable ASCII without `?`, `#`, `@` or `\`.
/// `configured` checks it again with the downloader's own rules.
const fn build_url_ok(u: &str) -> bool {
    let b = u.as_bytes();
    if b.is_empty() {
        return true;
    }
    let scheme = b"https://";
    if b.len() <= scheme.len() + 1 || b[b.len() - 1] != b'/' {
        return false;
    }
    let mut i = 0;
    while i < scheme.len() {
        if b[i] != scheme[i] {
            return false;
        }
        i += 1;
    }
    if b[scheme.len()] == b'/' {
        return false;
    }
    while i < b.len() {
        let c = b[i];
        if c <= b' ' || c >= 0x7f || c == b'?' || c == b'#' || c == b'@' || c == b'\\' {
            return false;
        }
        i += 1;
    }
    true
}

/// Test builds only (`--features test-instance`, `WARDEN_TEST_INSTANCE` set,
/// not elevated): a different base address, which may be
/// `http://127.0.0.1:<port>/` for a local test server.
pub const TEST_URL_VAR: &str = "WARDEN_TEST_CATALOGUE_URL";

/// The release address if it is one Warden downloads from: HTTPS only, the
/// same rules as every download (`http::parse_url`), ending in `/`.
fn configured(build: &str) -> Option<String> {
    let ok = !build.is_empty()
        && build.ends_with('/')
        && build_url_ok(build)
        && super::http::parse_url(build, false).is_ok_and(|u| u.secure);
    ok.then(|| build.to_string())
}

const DAY: u64 = 86_400;
const MAX_INDEX: usize = 256 * 1024;
const MAX_SIG: usize = 1024;
const MAX_SHARD: u64 = 4 * 1024 * 1024;
const MAX_TOTAL: u64 = 16 * 1024 * 1024;

/// The base address and whether plain HTTP to 127.0.0.1 is allowed (test
/// builds only). `None`: updates aren't set up in this build.
pub fn base_url() -> Option<(String, bool)> {
    if crate::util::test_instance() {
        if let Some(v) = std::env::var_os(TEST_URL_VAR).and_then(|v| v.into_string().ok()) {
            return Some((v, true));
        }
    }
    configured(BASE_URL).map(|u| (u, false))
}

fn with_slash(base: &str) -> String {
    if base.ends_with('/') {
        base.to_string()
    } else {
        format!("{base}/")
    }
}

// ---------------------------------------------------------------------------
// Dates
// ---------------------------------------------------------------------------

pub fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// "YYYY-MM-DD" (UTC) for a Unix time.
pub fn date(unix: u64) -> String {
    // Howard Hinnant's days-to-civil algorithm.
    let z = (unix / DAY) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// A check is due if there was none, the last was a day or more ago, or the
/// clock has gone back since.
pub fn due(last: Option<u64>, now: u64) -> bool {
    last.is_none_or(|l| now >= l.saturating_add(DAY) || now < l)
}

// ---------------------------------------------------------------------------
// Cache
// ---------------------------------------------------------------------------

pub fn cache_root() -> PathBuf {
    crate::util::data_dir().join("knowledge")
}

#[derive(Serialize, Deserialize)]
struct Pointer {
    version: u64,
    installed: String,
}

#[derive(Serialize, Deserialize, Default)]
struct State {
    last_check: Option<u64>,
    result: Option<String>,
}

fn version_dir(root: &Path, version: u64) -> PathBuf {
    root.join(format!("v{version}"))
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    crate::safe_fs::read_user_file(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The cached catalogue, if it verifies with `key_b64` and is newer than
/// `newer_than`.
pub fn load_cache(root: &Path, key_b64: &str, newer_than: u64) -> Result<Catalogue, String> {
    let p: Pointer =
        serde_json::from_slice(&read(&root.join("active.json"))?).map_err(|e| format!("active.json: {e}"))?;
    if p.version <= newer_than {
        return Err(format!("cached version {} isn't newer than {newer_than}", p.version));
    }
    let dir = version_dir(root, p.version);
    let index_bytes = read(&dir.join("index.json"))?;
    if !sig::verify_index(key_b64, &index_bytes, &read(&dir.join("index.sig"))?) {
        return Err("the cached catalogue's signature isn't valid".into());
    }
    let index = Index::parse(&index_bytes)?;
    if index.version != p.version {
        return Err("the cached catalogue isn't the version recorded".into());
    }
    let mut files = BTreeMap::new();
    for s in &index.shards {
        files.insert(s.name.clone(), read(&dir.join("shards").join(&s.name))?);
    }
    Catalogue::from_parts(index, files, Origin::Downloaded { installed: p.installed })
}

/// Write a verified catalogue to `root\v<version>`, then point `active.json`
/// at it, then remove older versions.
fn write_cache(
    root: &Path,
    index_bytes: &[u8],
    sig_bytes: &[u8],
    cat: &Catalogue,
    installed: &str,
) -> Result<(), String> {
    let io = |e: std::io::Error| format!("saving the catalogue: {e}");
    let dir = version_dir(root, cat.version);
    if dir.exists() {
        crate::safe_fs::remove_tree(&dir).map_err(io)?;
    }
    std::fs::create_dir_all(dir.join("shards")).map_err(io)?;
    for (name, bytes) in &cat.files {
        crate::safe_fs::write_new_file(&dir.join("shards").join(name), bytes).map_err(io)?;
    }
    crate::safe_fs::write_new_file(&dir.join("index.sig"), sig_bytes).map_err(io)?;
    crate::safe_fs::write_new_file(&dir.join("index.json"), index_bytes).map_err(io)?;
    let pointer = Pointer { version: cat.version, installed: installed.to_string() };
    let json = serde_json::to_vec_pretty(&pointer).map_err(|e| e.to_string())?;
    crate::safe_fs::replace_file(&root.join("active.json"), &json).map_err(io)?;
    // Older versions are no longer needed (best effort).
    if let Ok(entries) = std::fs::read_dir(root) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let old = name.strip_prefix('v').and_then(|v| v.parse::<u64>().ok()).is_some_and(|v| v != cat.version);
            if old {
                let _ = crate::safe_fs::remove_tree(&e.path());
            }
        }
    }
    Ok(())
}

fn load_state(root: &Path) -> State {
    read(&root.join("state.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_state(root: &Path, s: &State) {
    if std::fs::create_dir_all(root).is_ok() {
        if let Ok(json) = serde_json::to_vec_pretty(s) {
            let _ = crate::safe_fs::replace_file(&root.join("state.json"), &json);
        }
    }
}

// ---------------------------------------------------------------------------
// One check
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub enum Outcome {
    /// The published catalogue isn't newer than the active one.
    UpToDate { published: u64 },
    /// A newer catalogue, verified and saved.
    Updated(Box<Catalogue>),
}

/// Look for a newer catalogue at `base` and install it into `root`.
pub fn check(
    t: &dyn Transport,
    base: &str,
    key_b64: &str,
    active: &Catalogue,
    root: &Path,
    today: &str,
) -> Result<Outcome, String> {
    let base = with_slash(base);
    let index_bytes = t.get(&format!("{base}index.json"), MAX_INDEX)?;
    let sig_bytes = t.get(&format!("{base}index.sig"), MAX_SIG)?;
    if !sig::verify_index(key_b64, &index_bytes, &sig_bytes) {
        return Err("the catalogue's signature isn't valid".into());
    }
    let index = Index::parse(&index_bytes)?;
    // Before the version check: an old signed index replayed by the network
    // or a stale mirror must not read as "no newer catalogue".
    if let Some(e) = index.expires.as_deref().filter(|e| *e < today) {
        return Err(format!("the published catalogue expired on {e}"));
    }
    if index.version <= active.version {
        return Ok(Outcome::UpToDate { published: index.version });
    }
    let total: u64 = index.shards.iter().map(|s| s.size).sum();
    if total > MAX_TOTAL || index.shards.iter().any(|s| s.size > MAX_SHARD) {
        return Err("the catalogue is larger than Warden accepts".into());
    }
    let mut files = BTreeMap::new();
    for s in &index.shards {
        // A shard with the same name and hash is already here: reuse it.
        let unchanged = active.index.shards.iter().any(|o| o.name == s.name && o.sha256 == s.sha256);
        if let Some(bytes) = active.files.get(&s.name).filter(|_| unchanged) {
            files.insert(s.name.clone(), bytes.clone());
            continue;
        }
        // The path comes from the signed index (`Index::parse` allows only
        // `shards/<name>` or the shard's own content address).
        let bytes = t.get(&format!("{base}{}", s.remote_path()), s.size as usize)?;
        if bytes.len() as u64 != s.size || sig::sha256_hex(&bytes)? != s.sha256 {
            // A CDN serving an older copy, or an unfinished upload: nothing
            // is installed, and the next check tries again.
            return Err(format!("shard {} doesn't match the signed index", s.name));
        }
        files.insert(s.name.clone(), bytes);
    }
    let cat = Catalogue::from_parts(index, files, Origin::Downloaded { installed: today.to_string() })?;
    write_cache(root, &index_bytes, &sig_bytes, &cat, today)?;
    Ok(Outcome::Updated(Box::new(cat)))
}

// ---------------------------------------------------------------------------
// Background check and status
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum Status {
    Idle,
    Checking,
    Done { at: u64, text: String },
}

static STATUS: Mutex<Status> = Mutex::new(Status::Idle);
static CACHE_LOADED: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);

fn set_status(s: Status) {
    *STATUS.lock().unwrap_or_else(|p| p.into_inner()) = s;
}

/// The Settings line for online updates.
pub fn status_text(enabled: bool) -> String {
    if base_url().is_none() {
        return "Online updates aren't set up in this build.".into();
    }
    if !enabled {
        return "Online updates are off; Warden uses the catalogue it has.".into();
    }
    let line = match &*STATUS.lock().unwrap_or_else(|p| p.into_inner()) {
        Status::Idle => "Not checked yet. Warden checks at most once a day, when it starts.".to_string(),
        Status::Checking => "Checking for a newer catalogue…".to_string(),
        Status::Done { at, text } => format!("Last check {}: {text}", date(*at)),
    };
    match stale_note(&super::catalogue::active(), &date(now_unix())) {
        Some(note) => format!("{line} {note}"),
        None => line,
    }
}

/// A downloaded catalogue past its signed expiry date is still used (it is
/// newer than the built-in one), but the user is told it may be out of date.
fn stale_note(c: &super::catalogue::Catalogue, today: &str) -> Option<String> {
    if !matches!(c.origin, super::catalogue::Origin::Downloaded { .. }) {
        return None;
    }
    let e = c.index.expires.as_deref().filter(|e| *e < today)?;
    Some(format!(
        "The catalogue in use was valid until {e} and Warden couldn't get a newer one, so some hardware details may be \
         out of date."
    ))
}

fn result_text(r: &Result<Outcome, String>) -> String {
    match r {
        Ok(Outcome::UpToDate { published }) => {
            format!("no newer catalogue (the published one is version {published}).")
        }
        Ok(Outcome::Updated(c)) => format!("updated to version {}.", c.version),
        Err(e) => format!("couldn't update ({e}). Warden keeps using the catalogue it has."),
    }
}

/// At start (and when the user turns updates on): use a valid newer cache,
/// then check online if updates are on, set up and due. Runs on a background
/// thread; never blocks, never fails loudly.
pub fn start(enabled: bool) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new().name("catalogue-update".into()).spawn(move || {
        let _ = std::panic::catch_unwind(|| run(enabled));
        RUNNING.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

fn run(enabled: bool) {
    let root = cache_root();
    if !CACHE_LOADED.swap(true, Ordering::SeqCst) {
        if let Ok(c) = load_cache(&root, sig::PRODUCTION_KEY_B64, catalogue::built_in_version()) {
            catalogue::set_active(c);
        }
        let state = load_state(&root);
        if let (Some(at), Some(text)) = (state.last_check, state.result) {
            set_status(Status::Done { at, text });
        }
    }
    let Some((base, allow_loopback_http)) = base_url() else { return };
    let now = now_unix();
    if !enabled || !due(load_state(&root).last_check, now) {
        return;
    }
    set_status(Status::Checking);
    let active = catalogue::active();
    let transport = WinHttp::new(allow_loopback_http);
    let (updated, text) = check_and_record(&transport, &base, sig::PRODUCTION_KEY_B64, &active, &root, now);
    if let Some(c) = updated {
        catalogue::set_active(c);
    }
    set_status(Status::Done { at: now, text });
}

/// One check whose result, success or failure, is saved in `state.json`
/// (shown in Settings). Never fails: offline, a 404 or 5xx, a stale CDN copy
/// or a bad catalogue leave the catalogue in use as it is. Returns the newly
/// installed catalogue, if any, and the status text.
fn check_and_record(
    t: &dyn Transport,
    base: &str,
    key_b64: &str,
    active: &Catalogue,
    root: &Path,
    now: u64,
) -> (Option<Catalogue>, String) {
    let result = check(t, base, key_b64, active, root, &date(now));
    let text = result_text(&result);
    let mut state = load_state(root);
    state.last_check = Some(now);
    state.result = Some(text.clone());
    save_state(root, &state);
    let updated = match result {
        Ok(Outcome::Updated(c)) => Some(*c),
        _ => None,
    };
    (updated, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::catalogue::built_in;
    use crate::knowledge::sig::test_key::TestKey;
    use std::cell::RefCell;
    use std::collections::HashMap;

    const BASE: &str = "https://catalogue.example/warden/";

    /// Files by address; remembers every address asked for.
    #[derive(Default)]
    struct Mem {
        files: HashMap<String, Vec<u8>>,
        asked: RefCell<Vec<String>>,
    }

    impl Transport for Mem {
        fn get(&self, url: &str, max: usize) -> Result<Vec<u8>, String> {
            self.asked.borrow_mut().push(url.to_string());
            let b = self.files.get(url).cloned().ok_or("the server answered 404")?;
            if b.len() > max {
                return Err("the file is larger than expected".into());
            }
            Ok(b)
        }
    }

    /// A published catalogue: the built-in shards with `changes` applied,
    /// indexed as `version` and signed with `key`.
    fn publish(key: &TestKey, version: u64, changes: &[(&str, Vec<u8>)]) -> (Mem, Vec<u8>) {
        publish_with(key, version, changes, None)
    }

    fn publish_with(key: &TestKey, version: u64, changes: &[(&str, Vec<u8>)], expires: Option<&str>) -> (Mem, Vec<u8>) {
        let base = built_in().unwrap();
        let mut files = base.files.clone();
        for (n, b) in changes {
            files.insert(n.to_string(), b.clone());
        }
        let shards: Vec<String> = files
            .iter()
            .map(|(n, b)| format!(r#"{{"name":"{n}","size":{},"sha256":"{}"}}"#, b.len(), sig::sha256_hex(b).unwrap()))
            .collect();
        let index = format!(
            r#"{{"schema":1,"version":{version},"generated":"2026-12-20",{}"shards":[{}]}}"#,
            expires.map(|e| format!(r#""expires":"{e}","#)).unwrap_or_default(),
            shards.join(",")
        )
        .into_bytes();
        let mut m = Mem::default();
        m.files.insert(format!("{BASE}index.json"), index.clone());
        m.files.insert(format!("{BASE}index.sig"), key.sign(&index));
        for (n, b) in files {
            m.files.insert(format!("{BASE}shards/{n}"), b);
        }
        (m, index)
    }

    fn changed_settings() -> Vec<u8> {
        let s = String::from_utf8(built_in().unwrap().files["settings.json"].clone()).unwrap();
        s.replace("\"name\": \"Curve Optimizer\"", "\"name\": \"Curve Optimizer (updated)\"").into_bytes()
    }

    #[test]
    fn a_newer_signed_catalogue_is_installed_fetching_only_changed_shards() {
        let _dir = crate::util::scratch_data_dir("catalogue-update");
        let root = cache_root();
        let key = TestKey::generate();
        let (m, _) = publish(&key, 15, &[("settings.json", changed_settings())]);
        let active = built_in().unwrap();
        let out = check(&m, BASE, &key.public_b64(), &active, &root, "2026-12-21").unwrap();
        let Outcome::Updated(c) = out else { panic!("not updated") };
        assert_eq!(c.version, 15);
        assert_eq!(c.origin, Origin::Downloaded { installed: "2026-12-21".into() });
        assert_eq!(c.setting("curve_optimizer").unwrap().name, "Curve Optimizer (updated)");
        assert_eq!(
            *m.asked.borrow(),
            [format!("{BASE}index.json"), format!("{BASE}index.sig"), format!("{BASE}shards/settings.json")],
            "only the changed shard is downloaded"
        );
        // Every request is a fixed file under the base: nothing about this PC.
        assert!(m.asked.borrow().iter().all(|u| u.starts_with(BASE) && !u.contains('?')));

        // Next start: the cache verifies and is used...
        let cached = load_cache(&root, &key.public_b64(), active.version).unwrap();
        assert_eq!(cached.version, 15);
        assert_eq!(cached.setting("curve_optimizer").unwrap().name, "Curve Optimizer (updated)");
        // ...but never with another key (the production key rejects test signatures)...
        assert!(load_cache(&root, sig::PRODUCTION_KEY_B64, active.version).is_err());
        // ...and never if it isn't newer than the built-in catalogue.
        assert!(load_cache(&root, &key.public_b64(), 15).is_err());

        // The same version again is "up to date": no shard is fetched.
        m.asked.borrow_mut().clear();
        let out = check(&m, BASE, &key.public_b64(), &cached, &root, "2026-12-22").unwrap();
        assert!(matches!(out, Outcome::UpToDate { published: 15 }));
        assert_eq!(m.asked.borrow().len(), 2);
    }

    #[test]
    fn older_catalogues_are_never_installed() {
        let _dir = crate::util::scratch_data_dir("catalogue-rollback");
        let key = TestKey::generate();
        let (m, _) = publish(&key, 3, &[]);
        let (m6, _) = publish(&key, 16, &[]);
        let active = built_in().unwrap();
        let Outcome::Updated(v6) = check(&m6, BASE, &key.public_b64(), &active, &cache_root(), "d").unwrap() else {
            panic!()
        };
        let out = check(&m, BASE, &key.public_b64(), &v6, &cache_root(), "d").unwrap();
        assert!(matches!(out, Outcome::UpToDate { published: 3 }));
        assert_eq!(load_cache(&cache_root(), &key.public_b64(), 1).unwrap().version, 16);
    }

    #[test]
    fn an_expired_index_is_refused_even_when_not_newer() {
        let _dir = crate::util::scratch_data_dir("catalogue-expiry");
        let key = TestKey::generate();
        let active = built_in().unwrap();
        // Valid until 2026-12-31: installed on the 30th.
        let (m, _) = publish_with(&key, 20, &[], Some("2026-12-31"));
        let Outcome::Updated(v20) = check(&m, BASE, &key.public_b64(), &active, &cache_root(), "2026-12-30").unwrap()
        else {
            panic!("not installed while valid")
        };
        assert_eq!(stale_note(&v20, "2026-12-31"), None, "valid through its last day");
        // A replay of the same signed index after it expired: an error, not "up to date".
        let e = check(&m, BASE, &key.public_b64(), &v20, &cache_root(), "2027-01-05").unwrap_err();
        assert!(e.contains("expired on 2026-12-31"), "{e}");
        // The catalogue in use stays, and is named as stale.
        assert!(stale_note(&v20, "2027-01-05").unwrap().contains("valid until 2026-12-31"));
        // The built-in catalogue never expires.
        assert_eq!(stale_note(&active, "2099-01-01"), None);
        // Bad dates are refused when the index is read.
        for bad in [r#""expires":"soon","#, r#""expires":"2026-12-01","#] {
            let i = format!(
                r#"{{"schema":1,"version":2,"generated":"2026-12-20",{bad}"shards":[{{"name":"a.json","size":1,"sha256":"{}"}}]}}"#,
                "0".repeat(64)
            );
            assert!(Index::parse(i.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn bad_signatures_and_bad_shards_change_nothing() {
        let _dir = crate::util::scratch_data_dir("catalogue-bad");
        let root = cache_root();
        let key = TestKey::generate();
        let active = built_in().unwrap();

        // Signed by another key.
        let (m, _) = publish(&TestKey::generate(), 15, &[]);
        assert!(check(&m, BASE, &key.public_b64(), &active, &root, "d").unwrap_err().contains("signature"));
        // Signed index, but a shard on the server differs from it.
        let (mut m, _) = publish(&key, 15, &[("settings.json", changed_settings())]);
        m.files.insert(format!("{BASE}shards/settings.json"), built_in().unwrap().files["settings.json"].clone());
        assert!(check(&m, BASE, &key.public_b64(), &active, &root, "d").is_err());
        // An index changed after signing.
        let (mut m, index) = publish(&key, 15, &[]);
        let tampered = String::from_utf8(index).unwrap().replace("\"version\":15", "\"version\":19");
        m.files.insert(format!("{BASE}index.json"), tampered.into_bytes());
        assert!(check(&m, BASE, &key.public_b64(), &active, &root, "d").unwrap_err().contains("signature"));
        // Offline.
        assert!(check(&Mem::default(), BASE, &key.public_b64(), &active, &root, "d").is_err());

        assert!(!root.join("active.json").exists(), "nothing was installed");
    }

    #[test]
    fn a_tampered_cache_falls_back_to_the_built_in_catalogue() {
        let _dir = crate::util::scratch_data_dir("catalogue-tamper");
        let root = cache_root();
        let key = TestKey::generate();
        let (m, _) = publish(&key, 15, &[("settings.json", changed_settings())]);
        check(&m, BASE, &key.public_b64(), &built_in().unwrap(), &root, "d").unwrap();
        let shard = root.join("v15").join("shards").join("settings.json");
        let mut bytes = std::fs::read(&shard).unwrap();
        bytes[100] ^= 1;
        std::fs::write(&shard, bytes).unwrap();
        assert!(load_cache(&root, &key.public_b64(), 1).is_err());
        assert!(load_cache(&root.join("missing"), &key.public_b64(), 1).is_err());
    }

    #[test]
    fn updates_are_off_without_an_address_and_checks_are_daily() {
        // Builds without WARDEN_CATALOGUE_URL (every build but the maintainer's
        // release build) have no address.
        if option_env!("WARDEN_CATALOGUE_URL").is_none_or(str::is_empty) {
            assert!(BASE_URL.is_empty());
            assert_eq!(base_url(), None);
            assert_eq!(status_text(true), "Online updates aren't set up in this build.");
        }
        assert!(due(None, 1_000_000));
        assert!(!due(Some(1_000_000), 1_000_000 + DAY - 1));
        assert!(due(Some(1_000_000), 1_000_000 + DAY));
        assert!(due(Some(1_000_000), 999_000), "clock went back");
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(1_797_206_400), "2026-12-14");
        assert_eq!(date(951_782_400), "2000-02-29");
    }

    #[test]
    fn the_build_time_address_must_be_https() {
        assert_eq!(configured(""), None, "unset: updates off");
        assert_eq!(configured("https://knowledge.example.org/").as_deref(), Some("https://knowledge.example.org/"));
        assert_eq!(
            configured("https://knowledge.example.org/catalogue/v1/").as_deref(),
            Some("https://knowledge.example.org/catalogue/v1/")
        );
        for bad in [
            " ",
            "http://knowledge.example.org/",
            "http://127.0.0.1:8080/",
            "https://knowledge.example.org",
            "https://knowledge.example.org/catalogue",
            "https:///",
            "https://user@knowledge.example.org/",
            "https://knowledge.example.org/?x=1/",
            "https://knowledge.example.org/#/",
            "https://knowledge example.org/",
            "https://knöwledge.example.org/",
            "HTTPS://knowledge.example.org/",
            "ftp://knowledge.example.org/",
            "file:///C:/catalogue/",
        ] {
            assert_eq!(configured(bad), None, "{bad:?}");
            assert!(bad.is_empty() || !build_url_ok(bad) || parse_url_rejects(bad), "{bad:?}");
        }
        // The compile-time check agrees with the run-time one.
        assert!(build_url_ok("") && build_url_ok("https://a.example/"));
        assert!(!build_url_ok("http://a.example/") && !build_url_ok("https://a.example"));
    }

    fn parse_url_rejects(u: &str) -> bool {
        crate::knowledge::http::parse_url(u, false).is_err()
    }
}

#[cfg(test)]
#[path = "update_hosting_tests.rs"]
mod hosting_tests;
