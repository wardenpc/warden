//! Hardware knowledge (docs/design/v0.7-hardware-intelligence.md, section 4,
//! and docs/design/v0.8-knowledge-catalogue.md). Rules: every entry cites its
//! source; unknown hardware gives `None`, never a guess; what Windows reports
//! always wins over a table.
//!
//! The identification tables (`board`, `chipset`, `gpu`) change only with
//! Warden releases. The catalogue (`catalogue`: BIOS settings, menu paths,
//! vendor keys, board facts) is built in too, and can be replaced at runtime
//! by a newer signed download (`update`).

pub mod board;
pub mod catalogue;
pub mod chipset;
pub mod gpu;
pub mod gpu_support;
pub mod handheld;
pub mod http;
pub mod rules;
pub mod sig;
pub mod update;
