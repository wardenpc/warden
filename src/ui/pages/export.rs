//! Export to a file the user picks: the Save dialog and the write run on a
//! worker thread, because the dialog blocks. Only the chosen file is written.

use std::panic::UnwindSafe;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::util::lock;

#[derive(Default)]
pub(super) struct ExportSlot {
    pub(super) running: bool,
    /// Outcome waiting to be shown (None after a cancelled dialog).
    pub(super) done: Option<Result<PathBuf, String>>,
}

/// Ask with `pick`, then write `bytes`; the outcome goes to `slot`. Does
/// nothing while an export is running. `what` names the file in an error. Err
/// when the worker couldn't be started (the caller says so).
pub(super) fn start(
    slot: &Arc<Mutex<ExportSlot>>,
    ctx: &egui::Context,
    thread: &str,
    what: &'static str,
    bytes: Vec<u8>,
    pick: impl FnOnce() -> Option<PathBuf> + Send + UnwindSafe + 'static,
) -> std::io::Result<()> {
    {
        let mut s = lock(slot);
        if s.running {
            return Ok(());
        }
        s.running = true;
        s.done = None;
    }
    let ctx = ctx.clone();
    let worker_slot = Arc::clone(slot);
    let started = std::thread::Builder::new().name(thread.into()).spawn(move || {
        let r = std::panic::catch_unwind(move || {
            let path = pick()?;
            let saved = crate::util::write_export(&path, &bytes);
            Some(saved.map(|_| path).map_err(|e| format!("Could not save the {what}: {e}")))
        })
        .unwrap_or_else(|_| Some(Err("The export failed unexpectedly".into())));
        {
            let mut s = lock(&worker_slot);
            s.running = false;
            s.done = r;
        }
        ctx.request_repaint();
    });
    if started.is_err() {
        lock(slot).running = false;
    }
    started.map(|_| ())
}
