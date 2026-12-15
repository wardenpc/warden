//! Build-time asset pipeline (runs on the build machine only, not in the app):
//! - trims the logos, renders the app icon (mark on its background),
//! - writes raw RGBA for the window icon and the sidebar lockup,
//! - builds a multi-size .ico and embeds it in the .exe via windres.

use std::env;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::imageops::{self, FilterType};
use image::{ImageFormat, Rgba, RgbaImage};

const MARK: &str = "assets/logo-mark.png";
const LOCKUP: &str = "assets/logo-lockup.png";
/// The app icon follows assets/app-icon-reference.png (2026-12 brand refresh): the mark on
/// solid black, square corners, about 85% fill. Rendered per size so thin strokes survive.
const ICON_BG: [u8; 3] = [0x00, 0x00, 0x00];
const ICON_RADIUS: f32 = 0.0;
const ICON_FILL: f32 = 0.85;

fn main() {
    println!("cargo:rerun-if-changed={MARK}");
    println!("cargo:rerun-if-changed={LOCKUP}");
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    write_shard_list(&out);

    let mark = trim(&image::open(MARK).expect("read logo-mark.png").to_rgba8());
    let lockup = trim(&image::open(LOCKUP).expect("read logo-lockup.png").to_rgba8());

    // Window icon (256 px) and sidebar lockup (2x the on-screen height for crispness).
    let icon256 = make_icon(&mark, 256);
    let lh = 88u32;
    let lw = (lockup.width() as f32 * lh as f32 / lockup.height() as f32).round() as u32;
    let lockup_small = imageops::resize(&lockup, lw, lh, FilterType::Lanczos3);
    fs::write(out.join("icon.rgba"), icon256.as_raw()).unwrap();
    fs::write(out.join("lockup.rgba"), lockup_small.as_raw()).unwrap();
    icon256.save(out.join("icon_preview.png")).unwrap();
    fs::write(
        out.join("assets.rs"),
        format!(
            "pub const ICON_SIZE: [u32; 2] = [{}, {}];\n\
             pub static ICON_RGBA: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/icon.rgba\"));\n\
             pub const LOCKUP_SIZE: [u32; 2] = [{}, {}];\n\
             pub static LOCKUP_RGBA: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/lockup.rgba\"));\n",
            icon256.width(),
            icon256.height(),
            lockup_small.width(),
            lockup_small.height()
        ),
    )
    .unwrap();

    // Multi-size .ico, each size rendered from the source for sharpness.
    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let frames: Vec<RgbaImage> = sizes.iter().map(|&s| make_icon(&mark, s)).collect();
    let ico_path = out.join("warden.ico");
    fs::write(&ico_path, build_ico(&frames)).unwrap();

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_icon(&out, &ico_path);
    }
}

/// The file names in data/knowledge/shards, sorted, as a `&[&str]` expression
/// (OUT_DIR/shard_files.rs): the catalogue test checks the folder holds only
/// bundled shards without the repository at run time (the Windows Sandbox
/// runs the test exe on its own).
fn write_shard_list(out: &Path) {
    const SHARDS: &str = "data/knowledge/shards";
    println!("cargo:rerun-if-changed={SHARDS}");
    let mut names: Vec<String> = fs::read_dir(SHARDS)
        .expect("read data/knowledge/shards")
        .map(|e| e.expect("shard folder entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let list: String = names.iter().map(|n| format!("{n:?}, ")).collect();
    fs::write(out.join("shard_files.rs"), format!("&[{list}]\n")).unwrap();
}

/// Crop to the bounding box of visible pixels.
fn trim(img: &RgbaImage) -> RgbaImage {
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
    imageops::crop_imm(img, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image()
}

/// The icon background (square, or rounded by ICON_RADIUS) with the mark centred on it.
fn make_icon(mark: &RgbaImage, size: u32) -> RgbaImage {
    let s = size as f32;
    let r = (s * ICON_RADIUS).max(0.01);
    let mut canvas = RgbaImage::from_pixel(size, size, Rgba([0, 0, 0, 0]));
    for (x, y, p) in canvas.enumerate_pixels_mut() {
        // Signed distance to a rounded rectangle covering the whole canvas.
        let (px, py) = (x as f32 + 0.5 - s / 2.0, y as f32 + 0.5 - s / 2.0);
        let (qx, qy) = (px.abs() - (s / 2.0 - r), py.abs() - (s / 2.0 - r));
        let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
        let cov = (0.5 - outside).clamp(0.0, 1.0);
        *p = Rgba([ICON_BG[0], ICON_BG[1], ICON_BG[2], (cov * 255.0) as u8]);
    }
    // Small icons get a little more mark area and opacity so the thin strokes survive.
    let fill = if size <= 32 { (ICON_FILL + 0.05).min(0.92) } else { ICON_FILL };
    let boost = if size <= 48 { 1.6 } else { 1.15 };
    let box_ = (s * fill) as u32;
    let scale = (box_ as f32 / mark.width() as f32).min(box_ as f32 / mark.height() as f32);
    let (mw, mh) =
        (((mark.width() as f32 * scale).round() as u32).max(1), ((mark.height() as f32 * scale).round() as u32).max(1));
    let mut m = imageops::resize(mark, mw, mh, FilterType::Lanczos3);
    for p in m.pixels_mut() {
        p[3] = ((p[3] as f32) * boost).min(255.0) as u8;
    }
    imageops::overlay(&mut canvas, &m, ((size - mw) / 2) as i64, ((size - mh) / 2) as i64);
    canvas
}

/// ICO container with PNG-compressed frames (supported since Windows Vista).
fn build_ico(frames: &[RgbaImage]) -> Vec<u8> {
    let pngs: Vec<Vec<u8>> = frames
        .iter()
        .map(|f| {
            let mut buf = Cursor::new(Vec::new());
            f.write_to(&mut buf, ImageFormat::Png).unwrap();
            buf.into_inner()
        })
        .collect();
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(frames.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * frames.len() as u32;
    for (f, png) in frames.iter().zip(&pngs) {
        let dim = |v: u32| if v >= 256 { 0u8 } else { v as u8 };
        out.extend_from_slice(&[dim(f.width()), dim(f.height()), 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in pngs {
        out.extend_from_slice(&png);
    }
    out
}

/// Compile a one-line .rc with windres and link the object into the exe.
/// windres is found next to the dlltool configured in .cargo/config.toml, or on PATH.
/// Failure only costs the Explorer icon and version info, never the build
/// (the release workflow checks the version info is there).
fn embed_icon(out: &Path, ico: &Path) {
    let rc = out.join("warden.rc");
    let ico_str = ico.to_string_lossy().replace('\\', "/");
    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let info = version_rc(&version, "Warden", "warden", "warden.exe");
    fs::write(&rc, format!("1 ICON \"{ico_str}\"\n{info}")).unwrap();

    let mut candidates = vec![PathBuf::from("windres")];
    if let Ok(flags) = env::var("CARGO_ENCODED_RUSTFLAGS") {
        for f in flags.split('\x1f') {
            if let Some(p) = f.strip_prefix("dlltool=") {
                candidates.insert(0, Path::new(p).with_file_name("windres.exe"));
            }
        }
    }
    let obj = out.join("warden_res.o");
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
    println!("cargo:warning=windres not found; the .exe will have no embedded icon");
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
