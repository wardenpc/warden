//! Readings from the system (v0.6). Every source Warden reads reports one of
//! three things: a value, still being read, or unavailable with the reason.
//! Nothing is guessed to fill a gap.

#[derive(Clone, Debug, PartialEq)]
pub enum Reading<T> {
    /// The read has not finished yet.
    Pending,
    Ok(T),
    /// The read was attempted and failed; the text says why.
    Unavailable(String),
}

pub mod cpu;
pub mod diskbench;
pub mod edid;
pub mod events;
pub mod folder;
pub mod gaming;
pub mod membw;
pub mod net;
pub mod pagefile;
pub mod pcie;
pub mod power;
pub mod storage;
pub mod winhealth;
