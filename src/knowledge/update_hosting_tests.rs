//! Catalogue updates against controlled hosting: a local HTTP server on
//! 127.0.0.1 (tests only) serving the production layout of
//! docs/design/v0.8-knowledge-catalogue.md, "Production hosting on Cloudflare
//! R2": a mutable entry point (`index.json`, `index.sig`) and immutable,
//! content-addressed shards (`shards/<sha256>.json`). Downloads go through
//! the real WinHTTP transport. The server can also play a CDN that serves
//! stale or mixed copies, or an origin that is down.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use super::*;
use crate::knowledge::catalogue::{built_in, content_path};
use crate::knowledge::http::WinHttp;
use crate::knowledge::sig::test_key::TestKey;

type Files = Arc<Mutex<HashMap<String, (u16, Vec<u8>)>>>;

/// A bucket behind a static file server: path (without the leading `/`) to
/// status and body. Logs every path asked for.
struct Hosting {
    base: String,
    files: Files,
    log: Arc<Mutex<Vec<String>>>,
}

impl Hosting {
    fn start() -> Hosting {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let files: Files = Arc::default();
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let (f, l) = (files.clone(), log.clone());
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut s) = conn else { return };
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&req).into_owned();
                let path = req.split(' ').nth(1).unwrap_or("").trim_start_matches('/').to_string();
                l.lock().unwrap().push(path.clone());
                let (code, body) = f.lock().unwrap().get(&path).cloned().unwrap_or((404, b"not found".to_vec()));
                let mut resp =
                    format!("HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                        .into_bytes();
                resp.extend_from_slice(&body);
                let _ = s.write_all(&resp);
            }
        });
        Hosting { base: format!("http://127.0.0.1:{port}/"), files, log }
    }

    fn put(&self, path: &str, body: Vec<u8>) {
        self.files.lock().unwrap().insert(path.to_string(), (200, body));
    }

    fn get(&self, path: &str) -> Vec<u8> {
        self.files.lock().unwrap()[path].1.clone()
    }

    fn fail(&self, path: &str, code: u16) {
        self.files.lock().unwrap().insert(path.to_string(), (code, b"error".to_vec()));
    }

    fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }

    /// Publish a release the way `tools/catalogue/publish-r2.ps1` does:
    /// shards to their content addresses (old ones stay), then `index.sig`
    /// with the new signature and the previous release's, then `index.json`.
    /// Returns the release's index bytes and its own signature line.
    fn publish(&self, key: &TestKey, version: u64, shards: &BTreeMap<String, Vec<u8>>) -> (Vec<u8>, Vec<u8>) {
        let index = r2_index(version, shards);
        for b in shards.values() {
            self.put(&content_path(&sig::sha256_hex(b).unwrap()), b.clone());
        }
        let new_sig = key.sign(&index);
        let previous = self.files.lock().unwrap().get("index.json").map(|(_, b)| key.sign(b)).unwrap_or_default();
        self.put("index.sig", [new_sig.clone(), previous].concat());
        self.put("index.json", index.clone());
        (index, new_sig)
    }

    /// A check through WinHTTP (plain HTTP allowed to 127.0.0.1, as in test
    /// builds), recording the result like `run` does.
    fn check(&self, key: &TestKey, active: &Catalogue, root: &Path) -> (Option<Catalogue>, String) {
        check_and_record(&WinHttp::new(true), &self.base, &key.public_b64(), active, root, 1_797_206_400)
    }
}

/// An index in the published form (as `build-index.ps1 -ContentAddressed`
/// writes it): every shard with its content-addressed path.
fn r2_index(version: u64, shards: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let entries: Vec<String> = shards
        .iter()
        .map(|(n, b)| {
            let h = sig::sha256_hex(b).unwrap();
            format!(r#"{{ "name": "{n}", "size": {}, "sha256": "{h}", "path": "{}" }}"#, b.len(), content_path(&h))
        })
        .collect();
    format!(
        "{{\n  \"schema\": 1,\n  \"version\": {version},\n  \"generated\": \"2026-12-20\",\n  \"shards\": [\n    {}\n  ]\n}}\n",
        entries.join(",\n    ")
    )
    .into_bytes()
}

fn shards_with(changes: &[(&str, &str, &str)]) -> BTreeMap<String, Vec<u8>> {
    let mut files = built_in().unwrap().files.clone();
    for (shard, from, to) in changes {
        let s = String::from_utf8(files[*shard].clone()).unwrap();
        assert!(s.contains(from), "{from} in {shard}");
        files.insert(shard.to_string(), s.replacen(from, to, 1).into_bytes());
    }
    files
}

const CO: (&str, &str, &str) = ("settings.json", "\"name\": \"Curve Optimizer\"", "\"name\": \"Curve Optimizer (v5)\"");

fn shard_path(files: &BTreeMap<String, Vec<u8>>, name: &str) -> String {
    content_path(&sig::sha256_hex(&files[name]).unwrap())
}

fn installed_version(root: &Path, key: &TestKey) -> Option<u64> {
    load_cache(root, &key.public_b64(), 0).ok().map(|c| c.version)
}

#[test]
fn an_update_installs_and_later_releases_fetch_only_changed_shards() {
    let _dir = crate::util::scratch_data_dir("r2-install");
    let root = cache_root();
    let key = TestKey::generate();
    let host = Hosting::start();
    let v5 = shards_with(&[CO]);
    host.publish(&key, 15, &v5);

    let (c5, text) = host.check(&key, &built_in().unwrap(), &root);
    let c5 = c5.expect("installed");
    assert_eq!(text, "updated to version 15.");
    assert_eq!(c5.setting("curve_optimizer").unwrap().name, "Curve Optimizer (v5)");
    assert_eq!(
        host.take_log(),
        ["index.json".to_string(), "index.sig".into(), shard_path(&v5, "settings.json")],
        "only the changed shard, from its content address"
    );
    assert_eq!(installed_version(&root, &key), Some(15));

    // Version 6 changes one more shard: only that one is downloaded.
    let msi = ("menus-msi.json", "\"vendor\": \"msi\"", "\"vendor\":  \"msi\"");
    let v6 = shards_with(&[CO, msi]);
    host.publish(&key, 16, &v6);
    let (c6, _) = host.check(&key, &c5, &root);
    assert_eq!(c6.unwrap().version, 16);
    assert_eq!(host.take_log(), ["index.json".to_string(), "index.sig".into(), shard_path(&v6, "menus-msi.json")]);
    assert_eq!(installed_version(&root, &key), Some(16));
    let saved: State = serde_json::from_slice(&std::fs::read(root.join("state.json")).unwrap()).unwrap();
    assert_eq!(saved.result.as_deref(), Some("updated to version 16."));
}

#[test]
fn stale_cdn_copies_are_rejected_without_breaking_the_cache() {
    let _dir = crate::util::scratch_data_dir("r2-stale");
    let root = cache_root();
    let key = TestKey::generate();
    let host = Hosting::start();
    let v5 = shards_with(&[CO]);
    let (index5, sig5) = host.publish(&key, 15, &v5);
    let c5 = host.check(&key, &built_in().unwrap(), &root).0.unwrap();

    let v6 = shards_with(&[("settings.json", "\"name\": \"Curve Optimizer\"", "\"name\": \"Curve Optimizer (v6)\"")]);
    let (index6, sig6) = host.publish(&key, 16, &v6);

    // A CDN serving old bytes where the new index points (or a half-finished
    // upload): rejected, nothing installed, version 5 stays.
    let new_path = shard_path(&v6, "settings.json");
    let good = host.get(&new_path);
    host.put(&new_path, v5["settings.json"].clone());
    let (none, text) = host.check(&key, &c5, &root);
    assert!(none.is_none());
    assert!(text.contains("doesn't match the signed index") && text.contains("keeps using"), "{text}");
    assert_eq!(installed_version(&root, &key), Some(15));
    host.put(&new_path, good);

    // The same with an index in the layout by name (no paths).
    let legacy = String::from_utf8(index6.clone()).unwrap().replace(&format!(r#", "path": "{new_path}""#), "");
    assert_ne!(legacy.as_bytes(), index6.as_slice());
    host.put("index.json", legacy.clone().into_bytes());
    host.put("index.sig", key.sign(legacy.as_bytes()));
    host.put("shards/settings.json", v5["settings.json"].clone());
    let (none, _) = host.check(&key, &c5, &root);
    assert!(none.is_none());
    assert_eq!(installed_version(&root, &key), Some(15));

    // New index with the old signature file: rejected.
    host.put("index.json", index6.clone());
    host.put("index.sig", sig5.clone());
    let (none, text) = host.check(&key, &c5, &root);
    assert!(none.is_none() && text.contains("signature"), "{text}");
    // Old index with the new (two-signature) file: verifies, and is simply
    // not newer.
    host.put("index.json", index5.clone());
    host.put("index.sig", [sig6.clone(), sig5.clone()].concat());
    let (none, text) = host.check(&key, &c5, &root);
    assert!(none.is_none());
    assert_eq!(text, "no newer catalogue (the published one is version 15).");
    assert_eq!(installed_version(&root, &key), Some(15));

    // Once the CDN catches up, version 6 installs.
    host.put("index.json", index6);
    assert_eq!(host.check(&key, &c5, &root).0.unwrap().version, 16);
}

#[test]
fn an_older_or_the_same_version_is_ignored() {
    let _dir = crate::util::scratch_data_dir("r2-older");
    let root = cache_root();
    let key = TestKey::generate();
    let host = Hosting::start();
    let v5 = shards_with(&[CO]);
    let (index5, sig5) = host.publish(&key, 15, &v5);
    let c5 = host.check(&key, &built_in().unwrap(), &root).0.unwrap();
    host.publish(&key, 16, &shards_with(&[CO]));
    let c6 = host.check(&key, &c5, &root).0.unwrap();
    host.take_log();

    // The same version: up to date, no shard requested.
    let (none, text) = host.check(&key, &c6, &root);
    assert!(none.is_none());
    assert_eq!(text, "no newer catalogue (the published one is version 16).");
    assert_eq!(host.take_log(), ["index.json", "index.sig"]);
    // An older, validly signed release (a rollback): ignored.
    host.put("index.json", index5);
    host.put("index.sig", sig5);
    let (none, text) = host.check(&key, &c6, &root);
    assert!(none.is_none());
    assert_eq!(text, "no newer catalogue (the published one is version 15).");
    assert_eq!(installed_version(&root, &key), Some(16));
}

#[test]
fn bad_signatures_malformed_and_incompatible_catalogues_are_rejected() {
    let _dir = crate::util::scratch_data_dir("r2-bad");
    let root = cache_root();
    let key = TestKey::generate();
    let host = Hosting::start();
    let active = built_in().unwrap();
    let v7 = shards_with(&[CO]);
    host.publish(&key, 17, &v7);
    let index7 = String::from_utf8(host.get("index.json")).unwrap();

    let signed = |index: String| {
        host.put("index.sig", key.sign(index.as_bytes()));
        host.put("index.json", index.into_bytes());
    };
    let expect = |what: &str| {
        let (none, text) = host.check(&key, &active, &root);
        assert!(none.is_none(), "{what}");
        assert!(text.starts_with("couldn't update") && text.contains("keeps using"), "{what}: {text}");
        assert!(!root.join("active.json").exists(), "{what}: nothing installed");
        text
    };

    // Signed by another key.
    let other = TestKey::generate();
    host.put("index.sig", other.sign(index7.as_bytes()));
    host.put("index.json", index7.clone().into_bytes());
    assert!(expect("other key").contains("signature"));
    // A signature file that isn't one.
    host.put("index.sig", b"not a signature".to_vec());
    assert!(expect("garbage signature").contains("signature"));
    // Validly signed, but malformed JSON.
    signed(index7[..index7.len() / 2].to_string());
    assert!(expect("truncated index").contains("index unreadable"));
    // Validly signed, but a schema this Warden doesn't read.
    signed(index7.replace("\"schema\": 1", "\"schema\": 2"));
    assert!(expect("schema 2").contains("schema 2"));
    // Validly signed, but a shard path that isn't its content address.
    let p = shard_path(&v7, "settings.json");
    signed(index7.replace(&p, "shards/../index.json"));
    assert!(expect("bad path").contains("bad path"));
    // Validly signed with the right hash, but the shard isn't a JSON object.
    let mut broken = v7.clone();
    broken.insert("settings.json".into(), b"[1, 2, 3]".to_vec());
    host.publish(&key, 18, &broken);
    assert!(expect("shard not an object").contains("isn't an object"));
    // A catalogue without settings.
    let mut empty = v7.clone();
    empty.insert("settings.json".into(), b"{\"settings\": []}".to_vec());
    host.publish(&key, 19, &empty);
    assert!(expect("no settings").contains("no settings"));
}

#[test]
fn unavailable_hosting_falls_back_silently_with_a_status() {
    let _dir = crate::util::scratch_data_dir("r2-down");
    let root = cache_root();
    let key = TestKey::generate();
    let host = Hosting::start();
    let v5 = shards_with(&[CO]);
    host.publish(&key, 15, &v5);
    let c5 = host.check(&key, &built_in().unwrap(), &root).0.unwrap();
    let v6 = shards_with(&[("settings.json", "\"name\": \"Curve Optimizer\"", "\"name\": \"Curve Optimizer (v6)\"")]);
    host.publish(&key, 16, &v6);

    let mut cases = Vec::new();
    // Offline: nothing listens on the port.
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let offline = check_and_record(
        &WinHttp::new(true),
        &format!("http://127.0.0.1:{closed}/"),
        &key.public_b64(),
        &c5,
        &root,
        1_797_206_400,
    );
    cases.push(("offline", offline));
    // The origin answers errors.
    let index = host.get("index.json");
    for (file, code) in [("index.json", 404), ("index.json", 500), ("index.sig", 503)] {
        host.fail(file, code);
        let r = host.check(&key, &c5, &root);
        assert!(r.1.contains(&code.to_string()), "{file} {code}: {}", r.1);
        cases.push((file, r));
        host.publish(&key, 16, &v6);
    }
    // The index is there, a shard isn't (yet).
    host.fail(&shard_path(&v6, "settings.json"), 404);
    cases.push(("shard 404", host.check(&key, &c5, &root)));

    for (what, (none, text)) in cases {
        assert!(none.is_none(), "{what}");
        assert!(
            text.starts_with("couldn't update (") && text.ends_with("Warden keeps using the catalogue it has."),
            "{what}: {text}"
        );
        let saved: State = serde_json::from_slice(&std::fs::read(root.join("state.json")).unwrap()).unwrap();
        assert_eq!(saved.last_check, Some(1_797_206_400), "{what}");
        assert_eq!(installed_version(&root, &key), Some(15), "{what}: the cache still works");
    }
    assert_eq!(host.get("index.json"), index);
}
