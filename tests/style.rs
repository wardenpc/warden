//! Product-voice checks over the text Warden ships: source, setup, installer and docs.
//! No em dashes anywhere, and none of the filler phrases the style guide rules out.

use std::fs;
use std::path::{Path, PathBuf};

const ROOTS: &[&str] = &["src", "setup/src", "installer", "docs", "data", "tools", "README.md", "CHANGELOG.md"];
const EXTENSIONS: &[&str] = &["rs", "md", "iss", "ps1", "json"];
const BANNED: &[&str] = &[
    "it's important to note",
    "it is important to note",
    "seamless",
    "robust",
    "comprehensive",
    "at its core",
    "cutting-edge",
    "supercharge",
    "game-changer",
];

fn files(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap().flatten() {
            files(&entry.path(), out);
        }
    } else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e)) {
        out.push(path.to_path_buf());
    }
}

#[test]
fn shipped_text_follows_the_style_guide() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut all = Vec::new();
    for r in ROOTS {
        files(&root.join(r), &mut all);
    }
    assert!(all.len() > 20, "style scan found only {} files", all.len());
    // Built at runtime so this file doesn't trip its own check.
    let dash = '\u{2014}'.to_string();
    let mut problems = Vec::new();
    for path in &all {
        let Ok(text) = fs::read_to_string(path) else { continue };
        for (n, line) in text.lines().enumerate() {
            let lower = line.to_lowercase();
            if line.contains(&dash) {
                problems.push(format!("{}:{}: em dash", path.display(), n + 1));
            }
            if path.ends_with("style.rs") {
                continue;
            }
            for b in BANNED {
                if lower.contains(b) {
                    problems.push(format!("{}:{}: \"{b}\"", path.display(), n + 1));
                }
            }
        }
    }
    assert!(problems.is_empty(), "style problems:\n{}", problems.join("\n"));
}
