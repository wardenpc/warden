//! Shader warm-up tag (0.8; research C11.2). Pure.
//!
//! The first run after the graphics driver changed rebuilds the driver's
//! shader cache, so it can stutter in ways later runs don't (DirectX-Specs:
//! shader caches are rebuilt after they are cleared; a driver update resets
//! the driver's cache). Warden tags a run as a possible warm-up run when:
//! - it is the first run of its game in Warden's library, or
//! - the graphics driver recorded at import differs from the one recorded
//!   for the previous run of the same game.
//!
//! A tag is a caution for comparisons, never a judgement of the run. When the
//! driver of either run is unknown, or a snapshot was taken long after its
//! capture (`RunContext::stale_for`), nothing is said about the driver.

use super::model::SessionMeta;
use crate::ident::Uuid;

#[derive(Clone, Debug, PartialEq)]
pub enum WarmupReason {
    /// No earlier run of this game in the library.
    FirstOfGame,
    /// The graphics driver differs from the previous run of the same game.
    DriverChanged { from: String, to: String },
}

impl WarmupReason {
    pub fn text(&self) -> String {
        match self {
            WarmupReason::FirstOfGame => "it is the first run of this game in Warden, so shaders may not have been \
                                          compiled and cached yet"
                .into(),
            WarmupReason::DriverChanged { from, to } => format!(
                "the graphics driver changed since the previous run of this game ({from} before, {to} now), and a \
                 driver update resets the driver's shader cache"
            ),
        }
    }
}

/// The game a run belongs to: the game name the user gave, else the
/// application. None when neither is known (never tagged).
fn game_key(m: &SessionMeta) -> Option<String> {
    let g = m.game.trim();
    if !g.is_empty() {
        return Some(format!("game:{}", g.to_lowercase()));
    }
    m.application.as_deref().map(str::trim).filter(|a| !a.is_empty()).map(|a| format!("app:{}", a.to_lowercase()))
}

fn drivers(m: &SessionMeta) -> Option<String> {
    let c = m.context.as_ref()?;
    if c.graphics_drivers.is_empty() || c.stale_for(m.captured_at) {
        return None;
    }
    let mut d = c.graphics_drivers.clone();
    d.sort();
    Some(d.join("; "))
}

/// Pure: possible warm-up runs among all sessions of the library.
pub fn tags(library: &[SessionMeta]) -> Vec<(Uuid, WarmupReason)> {
    let mut order: Vec<&SessionMeta> = library.iter().filter(|m| game_key(m).is_some()).collect();
    order.sort_by_key(|m| (m.captured_at.unwrap_or(m.imported_at), m.imported_at));
    let mut out = Vec::new();
    let mut last: Vec<(String, &SessionMeta)> = Vec::new();
    for m in order {
        let key = game_key(m).unwrap_or_default();
        match last.iter_mut().find(|(k, _)| *k == key) {
            None => {
                out.push((m.id, WarmupReason::FirstOfGame));
                last.push((key, m));
            }
            Some((_, prev)) => {
                if let (Some(from), Some(to)) = (drivers(prev), drivers(m)) {
                    if from != to {
                        out.push((m.id, WarmupReason::DriverChanged { from, to }));
                    }
                }
                *prev = m;
            }
        }
    }
    out
}

/// The tag of one run, if any.
pub fn tag_of(library: &[SessionMeta], id: &Uuid) -> Option<WarmupReason> {
    tags(library).into_iter().find(|(i, _)| i == id).map(|(_, r)| r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::context::RunContext;

    fn meta(n: u8, game: &str, at: u64, driver: Option<&str>) -> SessionMeta {
        let mut id = [0u8; 16];
        id[0] = n;
        SessionMeta {
            version: 1,
            id: Uuid::from_random_bytes(id),
            title: format!("run {n}"),
            game: game.into(),
            notes: String::new(),
            application: Some("game.exe".into()),
            format: crate::bench::model::SourceFormat::PresentMon2,
            tool_version: None,
            file_name: String::new(),
            file_size: 0,
            file_sha256: String::new(),
            imported_at: at + 60,
            captured_at: Some(at),
            dropped: Default::default(),
            series: vec![],
            context: driver.map(|d| RunContext {
                recorded_at: at + 60,
                graphics_drivers: vec![d.into()],
                ..Default::default()
            }),
        }
    }

    fn id(n: u8) -> Uuid {
        let mut b = [0u8; 16];
        b[0] = n;
        Uuid::from_random_bytes(b)
    }

    #[test]
    fn first_run_of_each_game_and_driver_changes() {
        let lib = vec![
            meta(3, "Genshin", 3_000, Some("GPU: 32.0.2")),
            meta(1, "Genshin", 1_000, Some("GPU: 32.0.1")),
            meta(2, "genshin ", 2_000, Some("GPU: 32.0.1")),
            meta(4, "Other", 1_500, None),
            meta(5, "Genshin", 4_000, Some("GPU: 32.0.2")),
        ];
        let t = tags(&lib);
        assert_eq!(t.len(), 3, "{t:?}");
        assert_eq!(tag_of(&lib, &id(1)), Some(WarmupReason::FirstOfGame));
        assert_eq!(tag_of(&lib, &id(2)), None, "same driver, same game (case-insensitive)");
        assert_eq!(
            tag_of(&lib, &id(3)),
            Some(WarmupReason::DriverChanged { from: "GPU: 32.0.1".into(), to: "GPU: 32.0.2".into() })
        );
        assert_eq!(tag_of(&lib, &id(4)), Some(WarmupReason::FirstOfGame));
        assert_eq!(tag_of(&lib, &id(5)), None);
    }

    #[test]
    fn unknown_or_stale_drivers_say_nothing() {
        let mut stale = meta(2, "G", 2_000, Some("GPU: 2"));
        stale.context.as_mut().unwrap().recorded_at = 2_000 + 3 * 3600;
        let lib = vec![meta(1, "G", 1_000, Some("GPU: 1")), stale, meta(3, "G", 3_000, None)];
        assert_eq!(tags(&lib).len(), 1, "only the first run is tagged");
        // Untitled runs without an application are never tagged.
        let mut anon = meta(9, "", 1_000, None);
        anon.application = None;
        assert!(tags(&[anon]).is_empty());
    }

    #[test]
    fn wording() {
        assert!(WarmupReason::FirstOfGame.text().contains("first run"));
        let d = WarmupReason::DriverChanged { from: "a".into(), to: "b".into() };
        assert!(d.text().contains("a before, b now"));
    }
}
