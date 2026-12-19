//! Wi-Fi scan reports for the scan-spike detector (`net_scanspike`).
//!
//! Listens, read-only and without admin, for the scans Windows' own WLAN
//! service reports on the adapter that carries the internet connection:
//! `WlanRegisterNotification` for the auto-configuration (ACM) events
//! `scan_complete` and `scan_fail`. Warden never asks for a scan (no
//! `WlanScan`) and changes no Wi-Fi setting; it only hears about the scans
//! Windows runs anyway. The events carry no network name or location data,
//! and Windows doesn't gate ACM notifications behind location access (MSM
//! ones are).
//!
//! The listener belongs to one latency-monitor run: the ping worker starts it
//! and dropping it unregisters and closes the handle.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::NetworkManagement::WiFi::{
    wlan_notification_acm_scan_complete, wlan_notification_acm_scan_fail, WlanCloseHandle, WlanOpenHandle,
    WlanRegisterNotification, L2_NOTIFICATION_DATA, WLAN_NOTIFICATION_SOURCE_ACM, WLAN_NOTIFICATION_SOURCE_NONE,
};

/// Reports kept between two drains (a few per minute is normal).
const MAX_PENDING: usize = 1_000;

/// Outcome of trying to listen for scans on the primary link.
pub enum WatchStart {
    /// The internet connection doesn't run over Wi-Fi: nothing to watch.
    NotWifi,
    Watching(ScanWatch),
    /// Windows refused (no WLAN service, registration denied). The detector
    /// stays silent.
    Unavailable,
}

struct Sink {
    /// Only this interface's reports count; None = any (live test only).
    guid: Option<GUID>,
    /// Every ACM code, not just scans (live test only).
    all_codes: bool,
    events: Mutex<Vec<(Instant, u32)>>,
}

/// Registered listener. Dropping it stops the reports.
pub struct ScanWatch {
    handle: HANDLE,
    /// From `Arc::into_raw`; WLAN calls back with it until the handle closes.
    sink: *const Sink,
}

// SAFETY: the WLAN client handle may be used and closed from any thread, and
// the sink is only reached through `&Sink` (its contents behind a Mutex).
unsafe impl Send for ScanWatch {}

impl ScanWatch {
    /// Listen for scans on the adapter that carries traffic to the internet,
    /// if that adapter is Wi-Fi.
    pub fn start() -> WatchStart {
        match primary_wifi_guid() {
            None => WatchStart::NotWifi,
            Some(g) => match Self::register(Some(g), false) {
                Some(w) => WatchStart::Watching(w),
                None => WatchStart::Unavailable,
            },
        }
    }

    fn register(guid: Option<GUID>, all_codes: bool) -> Option<ScanWatch> {
        let mut version = 0u32;
        let mut h: HANDLE = std::ptr::null_mut();
        // SAFETY: client version 2, out pointers.
        if unsafe { WlanOpenHandle(2, std::ptr::null(), &mut version, &mut h) } != 0 || h.is_null() {
            return None;
        }
        let sink = Arc::into_raw(Arc::new(Sink { guid, all_codes, events: Mutex::new(Vec::new()) }));
        // SAFETY: valid handle; `sink` stays alive until after WlanCloseHandle
        // (Drop), which waits for callbacks in progress.
        let r = unsafe {
            WlanRegisterNotification(
                h,
                WLAN_NOTIFICATION_SOURCE_ACM,
                1,
                Some(on_notification),
                sink as *const _,
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        let w = ScanWatch { handle: h, sink };
        (r == 0).then_some(w) // on failure Drop closes the handle and frees the sink
    }

    /// Scan reports since the last call, oldest first.
    pub fn drain(&self) -> Vec<Instant> {
        self.drain_codes().into_iter().map(|(t, _)| t).collect()
    }

    fn drain_codes(&self) -> Vec<(Instant, u32)> {
        // SAFETY: the sink lives as long as self.
        let sink = unsafe { &*self.sink };
        let mut ev = sink.events.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut *ev)
    }
}

impl Drop for ScanWatch {
    fn drop(&mut self) {
        // SAFETY: our handle. Unregister, then close: WlanCloseHandle returns
        // only after callbacks in progress have finished, so the sink can be
        // freed afterwards.
        unsafe {
            WlanRegisterNotification(
                self.handle,
                WLAN_NOTIFICATION_SOURCE_NONE,
                1,
                None,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
            );
            WlanCloseHandle(self.handle, std::ptr::null());
            drop(Arc::from_raw(self.sink));
        }
    }
}

/// Called by the WLAN service on its own thread. Must never panic.
unsafe extern "system" fn on_notification(data: *mut L2_NOTIFICATION_DATA, ctx: *mut core::ffi::c_void) {
    if data.is_null() || ctx.is_null() {
        return;
    }
    // SAFETY: WLAN passes a valid notification and our context pointer.
    let (d, sink) = unsafe { (&*data, &*(ctx as *const Sink)) };
    if d.NotificationSource != WLAN_NOTIFICATION_SOURCE_ACM {
        return;
    }
    let code = d.NotificationCode;
    let scan = code == wlan_notification_acm_scan_complete as u32 || code == wlan_notification_acm_scan_fail as u32;
    if !(scan || sink.all_codes) {
        return;
    }
    if let Some(g) = &sink.guid {
        if !same_guid(g, &d.InterfaceGuid) {
            return;
        }
    }
    let mut ev = match sink.events.lock() {
        Ok(e) => e,
        Err(p) => p.into_inner(),
    };
    if ev.len() < MAX_PENDING {
        ev.push((Instant::now(), code));
    }
}

fn same_guid(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

/// GUID of the adapter that routes to the internet, if it is Wi-Fi.
fn primary_wifi_guid() -> Option<GUID> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetIfEntry2, MIB_IF_ROW2};
    const IF_TYPE_IEEE80211: u32 = 71;
    let idx = crate::probe::net::primary_index()?;
    // SAFETY: a zeroed row with the index set, as GetIfEntry2 expects.
    let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
    row.InterfaceIndex = idx;
    if unsafe { GetIfEntry2(&mut row) } != 0 {
        return None;
    }
    (row.Type == IF_TYPE_IEEE80211).then_some(row.InterfaceGuid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_compare() {
        let a = GUID { data1: 1, data2: 2, data3: 3, data4: [4; 8] };
        let mut b = a;
        assert!(same_guid(&a, &b));
        b.data4[7] = 5;
        assert!(!same_guid(&a, &b));
    }

    /// Harmless live check: listens (never scans) on every Wi-Fi adapter and
    /// prints each auto-configuration event. Run with
    /// `cargo test live_scan_watch -- --ignored --nocapture`; set
    /// WARDEN_SCANWATCH_SECS for a longer listen (default 150).
    #[test]
    #[ignore]
    fn live_scan_watch() {
        let secs: u64 = std::env::var("WARDEN_SCANWATCH_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(150);
        println!("primary is Wi-Fi: {}", primary_wifi_guid().is_some());
        let w = ScanWatch::register(None, true).expect("WlanOpenHandle / WlanRegisterNotification refused");
        println!("registered; listening {secs} s");
        let t0 = Instant::now();
        for _ in 0..secs {
            std::thread::sleep(std::time::Duration::from_secs(1));
            for (t, code) in w.drain_codes() {
                println!("{:>7.1} s  ACM code {code}", (t - t0).as_secs_f64());
            }
        }
        drop(w);
    }
}
