//! Build-time steps for the setup window (build machine only):
//! - reads Warden's version from ../Cargo.toml,
//! - scales the supplied logo artwork down (aspect ratio kept exactly; no
//!   other change) so it fits GPU texture limits, after trimming the transparent
//!   margin around it as Warden's own build.rs does (never scaled up),
//! - embeds the app icon and the Inno Setup payload (WARDEN_SETUP_PAYLOAD;
//!   empty in development builds).
//!
//! Manifest: the MinGW toolchain links its default manifest (asInvoker,
//! longPathAware) into every exe, as it does for Warden itself. asInvoker keeps
//! this window non-elevated and turns off Windows' "Setup in the file name"
//! installer detection; installer\build-setup.ps1 checks the built exe has
//! exactly that one manifest. DPI awareness is set in code (main.rs).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::imageops::FilterType;
use image::ImageFormat;

/// The same artwork Warden itself uses (assets/, 2026-12 brand refresh), so the
/// setup window can never show an older logo than the app it installs.
const LOCKUP: &str = "../assets/logo-lockup.png";
const EMBLEM: &str = "../assets/logo-mark.png";
const APP_ICO: &str = "../installer/warden.ico";
/// Lockup width after scaling: within the common 2048 px GPU texture limit and
/// about 8x its on-screen width at 100 %.
const LOCKUP_WIDTH: u32 = 2048;
/// Emblem size after scaling (title bar and completion page).
const EMBLEM_SIZE: u32 = 1024;

fn main() {
    for f in [LOCKUP, EMBLEM, APP_ICO, "../src/ui/theme.rs", "../src/ui/surface.rs", "../Cargo.toml", "build.rs"] {
        println!("cargo:rerun-if-changed={f}");
    }
    println!("cargo:rerun-if-env-changed=WARDEN_SETUP_PAYLOAD");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));

    // Warden's version, shown in the window and checked against the payload.
    let cargo = fs::read_to_string("../Cargo.toml").expect("read ../Cargo.toml");
    let version = cargo
        .lines()
        .find_map(|l| l.strip_prefix("version = \"").and_then(|r| r.strip_suffix('"')))
        .expect("version in ../Cargo.toml");
    println!("cargo:rustc-env=WARDEN_VERSION={version}");

    // Logos: transparent margin trimmed, then proportional downscale only (Lanczos3).
    let lockup = trim(&image::open(LOCKUP).expect("read logo-lockup.png").to_rgba8());
    let lw = LOCKUP_WIDTH.min(lockup.width());
    let h = (lockup.height() as f64 * lw as f64 / lockup.width() as f64).round() as u32;
    image::imageops::resize(&lockup, lw, h, FilterType::Lanczos3)
        .save_with_format(out.join("lockup.png"), ImageFormat::Png)
        .unwrap();
    let emblem = trim(&image::open(EMBLEM).expect("read logo-mark.png").to_rgba8());
    let ew = EMBLEM_SIZE.min(emblem.width());
    let eh = (emblem.height() as f64 * ew as f64 / emblem.width() as f64).round() as u32;
    image::imageops::resize(&emblem, ew, eh, FilterType::Lanczos3)
        .save_with_format(out.join("emblem.png"), ImageFormat::Png)
        .unwrap();

    // Taskbar/window icon: Warden's existing app icon (emblem on a dark tile,
    // readable on light and dark taskbars), largest frame as raw RGBA.
    let ico = image::load_from_memory_with_format(&fs::read(APP_ICO).unwrap(), ImageFormat::Ico)
        .expect("decode warden.ico")
        .to_rgba8();
    fs::write(out.join("icon.rgba"), ico.as_raw()).unwrap();
    fs::write(
        out.join("icon_size.rs"),
        format!("pub const ICON_SIZE: [u32; 2] = [{}, {}];\n", ico.width(), ico.height()),
    )
    .unwrap();

    // The Inno Setup installer that does the real work.
    let payload = out.join("payload.bin");
    match env::var("WARDEN_SETUP_PAYLOAD") {
        Ok(p) if !p.is_empty() => {
            fs::copy(&p, &payload).unwrap_or_else(|e| panic!("WARDEN_SETUP_PAYLOAD {p}: {e}"));
            println!("cargo:rerun-if-changed={p}");
        }
        _ => fs::write(&payload, b"").unwrap(),
    }

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resources(&out, version);
    }
}

/// Crop to the bounding box of visible pixels (the same rule as Warden's build.rs).
fn trim(img: &image::RgbaImage) -> image::RgbaImage {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if p[3] > 6 {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    if x0 > x1 {
        return img.clone();
    }
    image::imageops::crop_imm(img, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image()
}

/// Icon via windres (same approach as Warden's own build.rs).
fn embed_resources(out: &Path, version: &str) {
    let abs = |p: &str| fs::canonicalize(p).unwrap().to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    let rc = out.join("setup.rc");
    let info = version_rc(version, "Warden Setup", "warden-setup", "warden-setup.exe");
    fs::write(&rc, format!("1 ICON \"{}\"\n{info}", abs(APP_ICO))).unwrap();

    let mut candidates = vec![PathBuf::from("windres")];
    if let Ok(flags) = env::var("CARGO_ENCODED_RUSTFLAGS") {
        for f in flags.split('\x1f') {
            if let Some(p) = f.strip_prefix("dlltool=") {
                candidates.insert(0, Path::new(p).with_file_name("windres.exe"));
            }
        }
    }
    let obj = out.join("setup_res.o");
    for windres in candidates {
        let ok = Command::new(&windres)
            .arg("--input")
            .arg(&rc)
            .arg("--output-format=coff")
            .arg("--output")
            .arg(&obj)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            println!("cargo:rustc-link-arg-bins={}", obj.display());
            return;
        }
    }
    println!("cargo:warning=windres not found; the setup exe will have no embedded icon");
}

/// A VERSIONINFO resource (Explorer's Details tab; code signing services also
/// require a product name and version on every signed file).
fn version_rc(version: &str, description: &str, internal: &str, original: &str) -> String {
    let mut n: Vec<u16> = version.split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    n.resize(3, 0);
    let (a, b, c) = (n[0], n[1], n[2]);
    format!(
        "1 VERSIONINFO\n\
         FILEVERSION {a},{b},{c},0\n\
         PRODUCTVERSION {a},{b},{c},0\n\
         FILEOS 0x40004\n\
         FILETYPE 0x1\n\
         BEGIN\n\
         BLOCK \"StringFileInfo\"\n\
         BEGIN\n\
         BLOCK \"040904B0\"\n\
         BEGIN\n\
         VALUE \"CompanyName\", \"Warden\"\n\
         VALUE \"FileDescription\", \"{description}\"\n\
         VALUE \"FileVersion\", \"{version}\"\n\
         VALUE \"InternalName\", \"{internal}\"\n\
         VALUE \"LegalCopyright\", \"Licensed under GPL-3.0-or-later\"\n\
         VALUE \"OriginalFilename\", \"{original}\"\n\
         VALUE \"ProductName\", \"Warden\"\n\
         VALUE \"ProductVersion\", \"{version}\"\n\
         END\n\
         END\n\
         BLOCK \"VarFileInfo\"\n\
         BEGIN\n\
         VALUE \"Translation\", 0x409, 1200\n\
         END\n\
         END\n"
    )
}
