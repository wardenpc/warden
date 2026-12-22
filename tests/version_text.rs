//! Users see one Warden: the version they run. Text they read never names an old development
//! version ("v0.3", "since 0.5", "Warden 0.6 kept ...") or development wording ("night shift",
//! "TODO", "Restart as admin" from before the helper). Where an older install matters, the text says
//! "an older version of Warden". The current version is shown from `CARGO_PKG_VERSION`.
//!
//! The check reads every string literal in the app and setup sources, outside `#[cfg(test)]` code,
//! plus the user-facing docs. History (CHANGELOG.md), docs/design, docs/decisions, docs/research and
//! code comments are not checked: they describe how Warden got here, which is their job.

use std::fs;
use std::path::{Path, PathBuf};

/// Rust sources whose string literals reach the user: pages, toasts, dialogs, findings,
/// recommendations, History entries, error messages and the setup window.
const SOURCE_ROOTS: &[&str] = &["src", "setup/src"];

/// Docs written for users, or linked from the README for them (not the design or decision records).
/// Not checked: the security and safety reviews, `docs/admin-helper.md` and `docs/security-model.md`
/// (developer and audit records of how a release was built and checked).
const USER_DOCS: &[&str] = &["README.md", "docs/optimizations.md", "docs/benchmark-metrics.md", "docs/THIRD_PARTY.md"];

/// Inno Setup script: its '...' strings are the installer and uninstaller messages.
const INSTALLER: &str = "installer/warden.iss";

/// Explicit exceptions: (path suffix, text inside the literal, reason). Each one is a data format,
/// not prose: renaming it would break reading files older installs wrote.
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "src/priority/mod.rs",
        "backup.v0.3",
        "file name of the kept copy of the old priority backup; existing installs already have files by this name",
    ),
    (
        "setup/src/ui.rs",
        "0.3.0",
        "the WARDEN_SETUP_PREVIEW=update sample of an installed version; debug builds only, compiled out of release",
    ),
];

/// Development wording that has no place in shipped text (lowercase).
const DEV_WORDS: &[&str] = &["night shift", "todo:", "fixme", "restart as admin", "dev build only"];

/// Words that, right before "0.N", make it a version ("since 0.5", "Warden 0.6").
/// Bare "in" and "by" are left out: "in 0.5 s" is a duration.
const VERSION_LEAD: &[&str] = &[
    "warden",
    "version",
    "since",
    "before",
    "after",
    "until",
    "from",
    "new in",
    "added in",
    "changed in",
    "removed in",
    "retired in",
    "fixed in",
    "introduced in",
    "as in",
    "saved by",
    "written by",
    "made by",
];

fn files(path: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap().flatten() {
            files(&entry.path(), ext, out);
        }
    } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
        out.push(path.to_path_buf());
    }
}

/// String literals in Rust source outside test code, with the line each starts on.
/// Skips comments and char literals; handles escapes and raw strings. Stops at `#[cfg(test)]`
/// (tests sit at the end of a file here) and skips whole test files.
fn literals(src: &str) -> Vec<(usize, String)> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let (mut i, mut line) = (0, 1);
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line += 1;
            i += 1;
        } else if src[i..].starts_with("#[cfg(test)]") && src[i + 12..].trim_start().starts_with("mod ") {
            break;
        } else if src[i..].starts_with("//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if src[i..].starts_with("/*") {
            let end = src[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2);
            line += src[i..end].matches('\n').count();
            i = end;
        } else if c == b'r' && (b.get(i + 1) == Some(&b'"') || b.get(i + 1) == Some(&b'#')) && !ident_before(b, i) {
            let mut j = i + 1;
            while b.get(j) == Some(&b'#') {
                j += 1;
            }
            if b.get(j) != Some(&b'"') {
                i += 1;
                continue;
            }
            let close = format!("\"{}", "#".repeat(j - i - 1));
            let end = src[j + 1..].find(&close).map_or(b.len(), |e| j + 1 + e);
            out.push((line, src[j + 1..end].to_string()));
            line += src[i..end].matches('\n').count();
            i = (end + close.len()).min(b.len());
        } else if c == b'"' {
            let start = line;
            let mut s = String::new();
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    // A `\` at a line end swallows the newline and the next line's indent.
                    if b.get(i + 1) == Some(&b'\n') || b.get(i + 1) == Some(&b'\r') {
                        i += 1;
                        while i < b.len() && b[i].is_ascii_whitespace() {
                            if b[i] == b'\n' {
                                line += 1;
                            }
                            i += 1;
                        }
                        continue;
                    }
                    i += 2;
                    continue;
                }
                if b[i] == b'\n' {
                    line += 1;
                }
                let ch = src[i..].chars().next().unwrap();
                s.push(ch);
                i += ch.len_utf8();
            }
            out.push((start, s));
            i += 1;
        } else if c == b'\'' {
            // Char literal ('x', '\n', '"') or a lifetime ('a): skip a char literal whole.
            if b.get(i + 1) == Some(&b'\\') {
                i += src[i + 2..].find('\'').map_or(b.len(), |e| e + 3);
            } else if let Some(ch) = src[i + 1..].chars().next() {
                let after = i + 1 + ch.len_utf8();
                i = if b.get(after) == Some(&b'\'') { after + 1 } else { i + 1 };
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

fn ident_before(b: &[u8], i: usize) -> bool {
    i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')
}

/// Old-version mentions in `text`: "v0.N" anywhere, and "0.N" when a version word comes right
/// before it or "'s" right after it. Numbers like "0.1% avg FPS" or "1.0.0.1" don't count.
fn old_versions(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let b = lower.as_bytes();
    let mut hits = Vec::new();
    for (i, _) in lower.match_indices("0.") {
        let digits = b[i + 2..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            continue;
        }
        let before = if i > 0 { b[i - 1] } else { b' ' };
        if before.is_ascii_digit() || before == b'.' {
            continue; // part of a longer number or an address
        }
        let mut end = i + 2 + digits;
        while b.get(end) == Some(&b'.') && b.get(end + 1).is_some_and(|c| c.is_ascii_digit() || *c == b'x') {
            end += 2;
            while b.get(end).is_some_and(|c| c.is_ascii_digit()) {
                end += 1;
            }
        }
        if b.get(end).is_some_and(|c| c.is_ascii_digit() || *c == b'%') {
            continue;
        }
        let word = lower[..i].trim_end_matches(' ');
        // "v0.N" counts unless it is part of a word or a path ("docs/design/v0.4-features.md").
        let v_prefixed = before == b'v' && (i < 2 || !(b[i - 2].is_ascii_alphanumeric() || b"/\\".contains(&b[i - 2])));
        let led = VERSION_LEAD.iter().any(|w| {
            word.ends_with(w) && word.len() < i && {
                let k = word.len() - w.len();
                k == 0 || !b[k - 1].is_ascii_alphanumeric()
            }
        });
        let possessive = lower[end..].starts_with("'s");
        // A literal that is nothing but a version ("0.3.0") is version data shown somewhere. Four
        // parts or a "0.0" start is an address ("0.0.0.0"), not a Warden version.
        let whole = i == 0 && end == b.len() && end > 3 && lower.matches('.').count() <= 2 && !lower.starts_with("0.0");
        if v_prefixed || led || possessive || whole {
            hits.push(text[i.saturating_sub(usize::from(v_prefixed))..end].to_string());
        }
    }
    hits
}

fn allowed(path: &Path, text: &str) -> bool {
    let p = path.to_string_lossy().replace('\\', "/");
    // The version "What's new" was written for: a test keeps it equal to this one.
    if p.ends_with("src/ui/onboarding.rs") && text == env!("CARGO_PKG_VERSION") {
        return true;
    }
    ALLOWED.iter().any(|(file, needle, _)| p.ends_with(file) && text.contains(needle))
}

fn check(path: &Path, line: usize, text: &str, problems: &mut Vec<String>) {
    if allowed(path, text) {
        return;
    }
    for v in old_versions(text) {
        problems.push(format!("{}:{line}: old version \"{v}\" in \"{text}\"", path.display()));
    }
    let lower = text.to_lowercase();
    for w in DEV_WORDS {
        if lower.contains(w) {
            problems.push(format!("{}:{line}: development wording \"{w}\" in \"{text}\"", path.display()));
        }
    }
}

#[test]
fn user_visible_text_names_no_old_version() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut sources = Vec::new();
    for r in SOURCE_ROOTS {
        files(&root.join(r), "rs", &mut sources);
    }
    assert!(sources.len() > 50, "found only {} source files", sources.len());
    let mut problems = Vec::new();
    for path in &sources {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "tests.rs" || name.ends_with("_tests.rs") {
            continue;
        }
        let text = fs::read_to_string(path).unwrap();
        for (line, lit) in literals(&text) {
            check(path, line, &lit, &mut problems);
        }
    }
    for doc in USER_DOCS {
        let path = root.join(doc);
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{doc}: {e}"));
        for (n, line) in text.lines().enumerate() {
            check(&path, n + 1, line, &mut problems);
        }
    }
    let iss = root.join(INSTALLER);
    let text = fs::read_to_string(&iss).unwrap_or_else(|e| panic!("{INSTALLER}: {e}"));
    for (n, line) in text.lines().enumerate() {
        let code = line.trim_start();
        if code.starts_with("//") || code.starts_with(';') {
            continue;
        }
        // Pascal strings: '...', with '' for a quote inside. Odd pieces are inside quotes.
        for piece in code.split('\'').skip(1).step_by(2) {
            check(&iss, n + 1, piece, &mut problems);
        }
    }
    for (file, needle, why) in ALLOWED {
        let text = fs::read_to_string(root.join(file)).unwrap_or_default();
        assert!(text.contains(needle), "stale exception {file}: \"{needle}\" ({why}) is gone; remove it from ALLOWED");
    }
    assert!(problems.is_empty(), "old versions or development wording in user-visible text:\n{}", problems.join("\n"));
}

#[test]
fn the_scanner_finds_what_it_should() {
    for bad in [
        "new in v0.6",
        "Since 0.5, Warden",
        "Warden 0.6 kept it",
        "Warden 0.3's record",
        "from 0.4.2",
        "v0.7.x",
        "0.3.0",
    ] {
        assert!(!old_versions(bad).is_empty(), "{bad}");
    }
    for fine in [
        "Slowest 0.1% avg FPS",
        "1.0.0.1",
        "0.0 / n/a KB/s",
        "in 0.5 s",
        "32.0.1",
        "an older version of Warden",
        "docs/design/v0.4-features.md",
    ] {
        assert!(old_versions(fine).is_empty(), "{fine}: {:?}", old_versions(fine));
    }
    let src = "let a = \"x\"; // \"v0.3\"\nlet b = r#\"v0.4 \"q\"\"#; let c = '\"'; let d = \"one \\\n    two\";\n#[cfg(test)]\nmod t { const E: &str = \"v0.5\"; }";
    let lits: Vec<String> = literals(src).into_iter().map(|(_, s)| s).collect();
    assert_eq!(lits, ["x", "v0.4 \"q\"", "one two"]);
}
