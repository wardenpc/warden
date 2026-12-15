//! On-screen test tooling. Compiled only with `--features test-instance` and
//! active only in a test instance (`util::test_instance()`: the
//! `WARDEN_TEST_INSTANCE` variable, never elevated, and a data folder that is
//! not the account's real one, so every write below lands in scratch data).
//! Release and installer builds contain none of this.
//!
//! Environment variables (all optional):
//!
//! * `WARDEN_DEV_PAGE=<page>`: open this page after the splash (title, sidebar
//!   label or enum name, case and spaces ignored).
//! * `WARDEN_DEV_SIZE=<w>x<h>`: window inner size in points.
//! * `WARDEN_DEV_POS=<x>,<y>`: window position in points (e.g. off-screen).
//! * `WARDEN_DEV_SHOTS=<folder>`: screenshot tour. Visits every page in
//!   `WARDEN_DEV_SHOT_PAGES` (comma list, default every page), waits
//!   `WARDEN_DEV_SHOT_WAIT` seconds (default 2.0) for its reads, saves
//!   `<folder>/<WARDEN_DEV_SHOT_PREFIX><page>.png`, then exits.
//! * `WARDEN_DEV_CYCLE=<seconds>`: switch to the next page every N seconds
//!   (page-switch cost measurements).
//! * `WARDEN_DEV_STATS=<file>`: once a second, append "<elapsed s> <frames>"
//!   (frames painted in that second) so repaint rates can be measured.
//! * `WARDEN_DEV_SCROLL=<points>`: hold every page's scroll position there
//!   (a large number shows the end of the page).
//! * `WARDEN_DEV_TOOLTIPS_NOW=1`: tooltips appear at once, even while the
//!   pointer moves, and a posted pointer stays in the window until the next
//!   one (posted input never rests long enough for tooltips otherwise).
//! * `WARDEN_DEV_DEMO=<list>`: show states a scratch data folder can't reach,
//!   for screenshots (comma list). `bench` writes two sessions, and `welcome`
//!   and `whatsnew` save `settings.json` (onboarding and tour seen), all in the
//!   scratch data folder. The others only change what is shown:
//!   `hwchange` (Overview's hardware-changed notice and the BIOS guide's change
//!   notes), `migration` (the older-version migration notice, and one waiting older
//!   record held in memory for Review), `bios` (a known
//!   board in the BIOS guide), `welcome` (the welcome screen), `whatsnew` (the
//!   "What's new" screen people who saw an older tour get), `tour` or `tourN`
//!   (the tour's first or Nth step), `bench` (imports two of the repository's synthetic
//!   captures into the scratch data folder and opens one).
//!
//! This is the one test-page mechanism: nothing else reads page or state
//! variables.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::Instant;

use eframe::egui;

use super::pages::{Group, Page};
use super::WardenApp;

#[derive(Default)]
pub struct DevTools {
    active: bool,
    started: Option<Instant>,
    initial_page: Option<Page>,
    initial_done: bool,
    size: Option<egui::Vec2>,
    pos: Option<egui::Pos2>,
    geometry_sent: bool,
    shots: Option<PathBuf>,
    shot_prefix: String,
    shot_pages: Vec<Page>,
    shot_wait: f32,
    shot_index: usize,
    shot_entered: Option<Instant>,
    shot_requested: bool,
    cycle: Option<f32>,
    cycle_at: Option<Instant>,
    stats: Option<PathBuf>,
    stats_second: u64,
    stats_frames: u32,
    scroll: Option<f32>,
    scroll_max: f32,
    demo_done: bool,
    tooltips_now: bool,
}

fn every_page() -> Vec<Page> {
    let mut v: Vec<Page> = Group::ALL.iter().flat_map(|g| g.pages().iter().copied()).collect();
    v.extend(Page::GLOBAL);
    v
}

fn key(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase()
}

fn find_page(name: &str) -> Option<Page> {
    let k = key(name);
    every_page().into_iter().find(|p| key(p.title()) == k || key(p.nav_label()) == k || key(&format!("{p:?}")) == k)
}

fn file_name(p: Page) -> String {
    format!("{p:?}").to_ascii_lowercase()
}

fn pair(s: &str, sep: char) -> Option<(f32, f32)> {
    let (a, b) = s.split_once(sep)?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// Window geometry for a test instance: the requested size and position, and
/// opened without taking focus from whatever the user is doing.
pub fn dev_viewport(v: egui::ViewportBuilder) -> egui::ViewportBuilder {
    let var = |n: &str| std::env::var(n).ok();
    let mut v = v.with_active(false);
    if let Some((w, h)) = var("WARDEN_DEV_SIZE").and_then(|s| pair(&s, 'x')) {
        v = v.with_inner_size([w, h]);
    }
    if let Some((x, y)) = var("WARDEN_DEV_POS").and_then(|s| pair(&s, ',')) {
        v = v.with_position([x, y]);
    }
    v
}

impl DevTools {
    pub fn from_env() -> DevTools {
        if !crate::util::test_instance() {
            return DevTools::default();
        }
        let var = |n: &str| std::env::var(n).ok().filter(|v| !v.trim().is_empty());
        let shot_pages = match var("WARDEN_DEV_SHOT_PAGES") {
            Some(list) => list.split(',').filter_map(find_page).collect(),
            None => every_page(),
        };
        DevTools {
            active: true,
            started: Some(Instant::now()),
            initial_page: var("WARDEN_DEV_PAGE").and_then(|p| find_page(&p)),
            size: var("WARDEN_DEV_SIZE").and_then(|s| pair(&s, 'x')).map(|(w, h)| egui::vec2(w, h)),
            pos: var("WARDEN_DEV_POS").and_then(|s| pair(&s, ',')).map(|(x, y)| egui::pos2(x, y)),
            shots: var("WARDEN_DEV_SHOTS").map(PathBuf::from),
            shot_prefix: var("WARDEN_DEV_SHOT_PREFIX").unwrap_or_default(),
            shot_pages,
            shot_wait: var("WARDEN_DEV_SHOT_WAIT").and_then(|s| s.parse().ok()).unwrap_or(2.0),
            cycle: var("WARDEN_DEV_CYCLE").and_then(|s| s.parse().ok()),
            stats: var("WARDEN_DEV_STATS").map(PathBuf::from),
            scroll: var("WARDEN_DEV_SCROLL").and_then(|s| s.trim().parse().ok()),
            tooltips_now: var("WARDEN_DEV_TOOLTIPS_NOW").is_some(),
            ..DevTools::default()
        }
    }

    /// With `WARDEN_DEV_TOOLTIPS_NOW`, keep a posted pointer in the window:
    /// Windows reports it gone at once, as the real cursor is elsewhere.
    pub fn raw_input(&self, raw: &mut egui::RawInput) {
        if self.active && self.tooltips_now {
            raw.events.retain(|e| !matches!(e, egui::Event::PointerGone));
        }
    }
}

/// Whether `WARDEN_DEV_DEMO` lists `name` (test instances only).
pub fn demo(name: &str) -> bool {
    static LIST: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let list = LIST.get_or_init(|| {
        if !crate::util::test_instance() {
            return Vec::new();
        }
        std::env::var("WARDEN_DEV_DEMO")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    });
    list.iter().any(|d| d == name)
}

/// The page scroll offset `WARDEN_DEV_SCROLL` holds, if any, kept within the
/// page (a large number is the end of the page).
pub fn scroll(app: &WardenApp) -> Option<f32> {
    app.dev.scroll.map(|y| y.min(app.dev.scroll_max.max(0.0)))
}

/// After a page is drawn: how far it can scroll.
pub fn scroll_seen(app: &mut WardenApp, max: f32) {
    app.dev.scroll_max = max;
}

/// `hwchange`: a hardware snapshot as if the BIOS, memory and processor had
/// changed since the last start (display only; the saved profile is untouched).
pub fn demo_snapshot(s: &mut crate::snapshot::SystemSnapshot) {
    use crate::hw_profile::{Category, Change, ChangeKind};
    if !demo("hwchange") {
        return;
    }
    s.hardware.changes.changes = vec![
        Change {
            category: Category::Bios,
            kind: ChangeKind::Updated,
            summary: "BIOS updated: 1.Q0 (2025-11-02) to 1.R0 (2026-04-23).".into(),
            meaning: "A BIOS update can reset settings to their defaults; the BIOS guide shows what to check.",
        },
        Change {
            category: Category::Cpu,
            kind: ChangeKind::Changed,
            summary: "Processor changed: AMD Ryzen 7 7800X3D to AMD Ryzen 7 9800X3D.".into(),
            meaning: "Advice that depends on the processor was worked out again.",
        },
    ];
}

impl WardenApp {
    /// Once per frame, after the pages are drawn. `ready`: the splash is gone.
    pub(in crate::ui) fn devtools_frame(&mut self, ctx: &egui::Context, ready: bool) {
        let d = &mut self.dev;
        if !d.active {
            return;
        }
        if d.tooltips_now && ctx.style().interaction.tooltip_delay != 0.0 {
            ctx.style_mut(|s| {
                s.interaction.tooltip_delay = 0.0;
                s.interaction.show_tooltips_only_when_still = false;
            });
        }
        if !d.geometry_sent {
            d.geometry_sent = true;
            if let Some(s) = d.size {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(s));
            }
            if let Some(p) = d.pos {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(p));
            }
        }
        if let Some(path) = d.stats.clone() {
            d.stats_frames += 1;
            let second = d.started.map(|s| s.elapsed().as_secs()).unwrap_or(0);
            if second != d.stats_second {
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                    let _ = writeln!(f, "{} {}", d.stats_second, d.stats_frames);
                }
                d.stats_second = second;
                d.stats_frames = 0;
            }
            // Wake once a second so idle seconds are recorded (as 1 frame).
            ctx.request_repaint_after(std::time::Duration::from_millis(1000));
        }
        if !ready {
            return;
        }
        if !d.initial_done {
            d.initial_done = true;
            if let Some(p) = d.initial_page {
                self.go_to(p);
            }
        }
        if !self.dev.demo_done {
            self.dev.demo_done = true;
            if demo("migration") {
                let mut n = crate::legacy::Notice::default();
                n.undone = vec![
                    "Game Mode: turned back to the value it had before Warden".into(),
                    "Network throttling: turned back to the value it had before Warden".into(),
                ];
                n.left = vec!["Power plan: changed since Warden set it, so your choice was kept".into()];
                n.needs_you = vec!["DNS servers: Warden can't confirm this older record, so check them".into()];
                n.waiting = vec!["Timer resolution: set for the whole PC by an older version of Warden".into()];
                n.retry = true;
                self.older_notice = Some(n);
                // Review lists a real waiting record, held in memory only:
                // nothing is written, and choosing it only drops it from the demo.
                self.older.demo = Some(vec![crate::legacy::Choice {
                    key: "demo.timer_resolution".into(),
                    name: "Timer resolution".into(),
                    now: "Windows default".into(),
                    would_write: "0.5 ms for the whole PC".into(),
                    note: "Set by an older version of Warden (demo record).".into(),
                    can_restore: true,
                }]);
                self.older.waiting = 1;
            }
            if demo("bench") {
                self.bench_demo_import();
            }
            if demo("welcome") {
                self.open_welcome();
            } else if demo("whatsnew") {
                self.open_whats_new();
            } else if demo("tour") {
                self.start_tour();
            } else if let Some(n) = (1..=super::onboarding::STEPS.len()).find(|n| demo(&format!("tour{n}"))) {
                self.start_tour_at(n - 1);
            }
        }
        let d = &mut self.dev;
        if let Some(secs) = d.cycle {
            let due = d.cycle_at.is_none_or(|t| t.elapsed().as_secs_f32() >= secs);
            if due {
                d.cycle_at = Some(Instant::now());
                let all = every_page();
                let i = all.iter().position(|p| *p == self.page).unwrap_or(0);
                let next = all[(i + 1) % all.len()];
                self.go_to(next);
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f32(secs.max(0.05)));
        }
        self.devtools_shots(ctx);
    }

    fn devtools_shots(&mut self, ctx: &egui::Context) {
        let Some(dir) = self.dev.shots.clone() else { return };
        // A finished screenshot arrives as an event.
        let image = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some((image, &page)) = image.zip(self.dev.shot_pages.get(self.dev.shot_index)) {
            let path = dir.join(format!("{}{}.png", self.dev.shot_prefix, file_name(page)));
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(&path, png(&image));
            self.dev.shot_index += 1;
            self.dev.shot_entered = None;
            self.dev.shot_requested = false;
        }
        let d = &mut self.dev;
        if d.shot_pages.is_empty() {
            // Nothing in WARDEN_DEV_SHOT_PAGES named a page: say so, and fail
            // the run instead of passing with no screenshots.
            eprintln!("WARDEN_DEV_SHOT_PAGES names no known page");
            std::process::exit(2);
        }
        if d.shot_index >= d.shot_pages.len() {
            std::process::exit(0);
        }
        let page = d.shot_pages[d.shot_index];
        if d.shot_entered.is_none() {
            d.shot_entered = Some(Instant::now());
            self.go_to(page);
        }
        let d = &mut self.dev;
        let waited = d.shot_entered.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
        if waited >= d.shot_wait && !d.shot_requested {
            d.shot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// Minimal PNG (RGB, 8 bit, stored deflate blocks). Large files, no dependency.
fn png(img: &egui::ColorImage) -> Vec<u8> {
    let (w, h) = (img.size[0], img.size[1]);
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        raw.push(0u8);
        for x in 0..w {
            let c = img.pixels[y * w + x];
            // Opaque look: un-premultiply is unnecessary because the window
            // clears to the opaque base colour in screenshot runs.
            raw.extend_from_slice(&[c.r(), c.g(), c.b()]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push(u8::from(i + 1 == chunks.len()));
        let n = c.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_found_by_any_name() {
        assert_eq!(find_page("monitoring"), Some(Page::Monitoring));
        assert_eq!(find_page("System monitoring"), Some(Page::Monitoring));
        assert_eq!(find_page("BiosGuide"), Some(Page::BiosGuide));
        assert_eq!(find_page("nope"), None);
    }

    #[test]
    fn crc_matches_the_png_reference() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }
}
