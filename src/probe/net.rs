//! Network links (v0.6, phase 3): negotiated speed, error counters and Wi-Fi
//! signal of physical adapters. Read-only, no admin, no traffic sent.
//!
//! - GetIfTable2: speed, connection state and error counters since the
//!   adapter came up.
//! - GetBestInterfaceEx: which adapter carries traffic to the internet (a
//!   routing-table lookup; nothing is sent).
//! - WlanQueryInterface: signal strength (RSSI) and channel of the connected
//!   Wi-Fi adapter, nothing else. The network name (SSID) and access point
//!   (BSSID) are never read or kept: Windows treats them as location data.
//!
//! Warden never asks for the connection attributes
//! (`wlan_intf_opcode_current_connection`). Since Windows 11 24H2 that query
//! counts as location access: with location off for desktop apps it is
//! refused and the first refusal shows a "let this app access your location?"
//! prompt (seen on the dev PC, 25H2), even though Warden would read none of
//! the location fields. The RSSI and channel queries aren't location-gated and
//! are answered either way, so the Wi-Fi standard and link rates, which only
//! that query gives, aren't shown.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wifi {
    /// 0–100, worked out from the RSSI the way Windows does (None if Windows
    /// gave no reading).
    pub signal: Option<u32>,
    pub channel: Option<u32>,
}

/// Windows' signal quality from RSSI: 0 at -100 dBm, 100 at -50 dBm, linear
/// between (the mapping WLAN_ASSOCIATION_ATTRIBUTES documents).
pub fn signal_from_rssi(rssi_dbm: i32) -> u32 {
    ((rssi_dbm + 100) * 2).clamp(0, 100) as u32
}

impl Wifi {
    /// The band the channel number belongs to. 6 GHz counts its channels from 1
    /// again (1, 5, 9, 13, ...), so those numbers don't tell the two apart.
    pub fn band(&self) -> Option<&'static str> {
        match self.channel? {
            1 | 5 | 9 | 13 => Some("2.4 GHz, or 6 GHz on a Wi-Fi 6E/7 router"),
            1..=14 => Some("2.4 GHz"),
            32..=177 => Some("5 GHz or 6 GHz"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetLink {
    pub description: String,
    pub wireless: bool,
    pub connected: bool,
    /// Carries traffic to the internet.
    pub primary: bool,
    pub speed_bps: u64,
    pub packets: u64,
    pub errors: u64,
    pub wifi: Option<Wifi>,
    /// The wired link is slower than before Warden changed this adapter: the
    /// speed it had, and when that was (Unix seconds).
    pub slower_since: Option<(u64, u64)>,
}

/// The fastest Ethernet speed an adapter supports, from its name. Only names
/// that state it are classified; None otherwise.
pub fn rated_mbps(description: &str) -> Option<u64> {
    let d = description.to_ascii_lowercase().replace(['-', ' '], "");
    if d.contains("10gbe")
        || d.contains("10gigabit")
        || d.contains("10gbit")
        || d.contains("x550")
        || d.contains("aqc113")
    {
        Some(10_000)
    } else if d.contains("5gbe") && !d.contains("2.5gbe") {
        Some(5_000)
    } else if d.contains("2.5gbe") || d.contains("2.5g") || d.contains("i225") || d.contains("i226") {
        Some(2_500)
    } else if d.contains("gigabit")
        || d.contains("gbe")
        || d.contains("1gbe")
        || ["i210", "i211", "i217", "i218", "i219"].iter().any(|n| d.contains(n))
    {
        Some(1_000)
    } else {
        None
    }
}

fn wifi_now() -> Option<Wifi> {
    use windows_sys::Win32::NetworkManagement::WiFi::{
        wlan_interface_state_connected, wlan_intf_opcode_channel_number, wlan_intf_opcode_rssi, WlanCloseHandle,
        WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface, WLAN_INTERFACE_INFO_LIST,
    };
    let mut version = 0u32;
    let mut h = std::ptr::null_mut();
    // SAFETY: client version 2, out pointers.
    if unsafe { WlanOpenHandle(2, std::ptr::null(), &mut version, &mut h) } != 0 {
        return None;
    }
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
    let mut out = None;
    // SAFETY: valid handle; WLAN allocates the list.
    if unsafe { WlanEnumInterfaces(h, std::ptr::null(), &mut list) } == 0 && !list.is_null() {
        // SAFETY: the list holds dwNumberOfItems entries starting at InterfaceInfo.
        let n = unsafe { (*list).dwNumberOfItems } as usize;
        let first = unsafe { (*list).InterfaceInfo.as_ptr() };
        for i in 0..n {
            // SAFETY: i < n.
            let info = unsafe { &*first.add(i) };
            if info.isState != wlan_interface_state_connected {
                continue;
            }
            // Signal strength only: never wlan_intf_opcode_current_connection,
            // which Windows 24H2+ treats as location access (see the top of
            // this file). The RSSI query carries no location data.
            let (mut size, mut rs) = (0u32, std::ptr::null_mut());
            // SAFETY: valid handle and GUID; WLAN allocates the result, an i32 in dBm.
            let ok = unsafe {
                WlanQueryInterface(
                    h,
                    &info.InterfaceGuid,
                    wlan_intf_opcode_rssi,
                    std::ptr::null(),
                    &mut size,
                    &mut rs,
                    std::ptr::null_mut(),
                )
            } == 0;
            let rssi = if ok && !rs.is_null() && size as usize >= std::mem::size_of::<i32>() {
                // SAFETY: an i32 RSSI value WLAN allocated.
                let v = unsafe { *(rs as *const i32) };
                // Windows reports 0 when it has no reading; real values are negative.
                (v < 0).then_some(v)
            } else {
                None
            };
            if !rs.is_null() {
                // SAFETY: WLAN allocated it; freed once, on every path.
                unsafe { WlanFreeMemory(rs) };
            }
            let mut wifi = Wifi { signal: rssi.map(signal_from_rssi), ..Default::default() };
            let (mut size, mut ch) = (0u32, std::ptr::null_mut());
            // SAFETY: as above; the result is a u32.
            if unsafe {
                WlanQueryInterface(
                    h,
                    &info.InterfaceGuid,
                    wlan_intf_opcode_channel_number,
                    std::ptr::null(),
                    &mut size,
                    &mut ch,
                    std::ptr::null_mut(),
                )
            } == 0
                && !ch.is_null()
                && size as usize >= std::mem::size_of::<u32>()
            {
                // SAFETY: a u32 channel number.
                wifi.channel = Some(unsafe { *(ch as *const u32) });
            }
            if !ch.is_null() {
                // SAFETY: WLAN allocated it; freed once, on every path.
                unsafe { WlanFreeMemory(ch) };
            }
            // The first connected adapter with a reading wins; one without a
            // reading is kept only in case no other adapter has one.
            if wifi.signal.is_some() {
                out = Some(wifi);
                break;
            }
            if out.is_none() {
                out = Some(wifi);
            }
        }
        // SAFETY: WLAN allocated it.
        unsafe { WlanFreeMemory(list as *const _) };
    }
    // SAFETY: handle from WlanOpenHandle.
    unsafe { WlanCloseHandle(h, std::ptr::null()) };
    out
}

/// Interface index that routes to the internet (1.1.1.1), from the routing table.
pub(crate) fn primary_index() -> Option<u32> {
    use windows_sys::Win32::NetworkManagement::IpHelper::GetBestInterfaceEx;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR, SOCKADDR_IN};
    let mut sa: SOCKADDR_IN = unsafe { std::mem::zeroed() };
    sa.sin_family = AF_INET;
    sa.sin_addr.S_un.S_addr = u32::from_ne_bytes([1, 1, 1, 1]);
    let mut idx = 0u32;
    // SAFETY: a valid IPv4 sockaddr and out pointer.
    (unsafe { GetBestInterfaceEx(&sa as *const SOCKADDR_IN as *const SOCKADDR, &mut idx) } == 0).then_some(idx)
}

/// GUIDs ("{XXXXXXXX-...}", upper case) of the network interfaces that are
/// operationally up (connected) now, of any type. A disconnected adapter is
/// down even when its last DHCP lease is still in the registry.
pub fn connected_interface_guids() -> Result<Vec<String>, String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    const IF_OPER_STATUS_UP: i32 = 1;
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: out pointer; freed with FreeMibTable.
    let r = unsafe { GetIfTable2(&mut table) };
    if r != 0 || table.is_null() {
        return Err(format!("Couldn't read the network adapters (error {r})"));
    }
    let mut out = Vec::new();
    // SAFETY: the table holds NumEntries rows.
    let n = unsafe { (*table).NumEntries } as usize;
    let rows = unsafe { (*table).Table.as_ptr() };
    for i in 0..n {
        // SAFETY: i < n.
        let row = unsafe { &*rows.add(i) };
        if row.OperStatus == IF_OPER_STATUS_UP {
            out.push(guid_text(&row.InterfaceGuid));
        }
    }
    // SAFETY: table from GetIfTable2.
    unsafe { FreeMibTable(table as *const _) };
    Ok(out)
}

pub fn speed_text(bps: u64) -> String {
    match bps {
        b if b >= 1_000_000_000 => format!("{} Gbps", (b as f64 / 1e9 * 10.0).round() / 10.0),
        b => format!("{} Mbps", b / 1_000_000),
    }
}

fn guid_text(g: &windows_sys::core::GUID) -> String {
    let d = g.data4;
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1, g.data2, g.data3, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]
    )
}

/// The first hardware Ethernet adapter `f` gives an answer for.
fn find_wired<T>(
    f: impl Fn(&windows_sys::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2) -> Option<T>,
) -> Result<Option<T>, String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    const ETHERNET: u32 = 6;
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: out pointer; freed with FreeMibTable.
    let r = unsafe { GetIfTable2(&mut table) };
    if r != 0 || table.is_null() {
        return Err(format!("Couldn't read the network adapters (error {r})"));
    }
    let mut out = None;
    // SAFETY: the table holds NumEntries rows.
    let n = unsafe { (*table).NumEntries } as usize;
    let rows = unsafe { (*table).Table.as_ptr() };
    for i in 0..n {
        // SAFETY: i < n.
        let row = unsafe { &*rows.add(i) };
        let hardware = row.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
        if hardware && row.Type == ETHERNET {
            out = f(row);
            if out.is_some() {
                break;
            }
        }
    }
    // SAFETY: table from GetIfTable2.
    unsafe { FreeMibTable(table as *const _) };
    Ok(out)
}

/// The link speed (bits per second) of the hardware Ethernet adapter with this
/// id. None when it has no link now, or Windows doesn't list it (turned off or
/// restarting).
pub fn wired_link_speed(guid: &str) -> Result<Option<u64>, String> {
    use windows_sys::Win32::NetworkManagement::Ndis::MediaConnectStateConnected;
    find_wired(|row| {
        let speed = row.ReceiveLinkSpeed.max(row.TransmitLinkSpeed);
        // Windows reports all ones when the driver doesn't know the speed.
        let known = row.MediaConnectState == MediaConnectStateConnected && speed > 0 && speed != u64::MAX;
        (known && guid_text(&row.InterfaceGuid).eq_ignore_ascii_case(guid)).then_some(speed)
    })
}

/// The id ("{GUID}", upper case) of the wired adapter that carries the
/// internet connection: the same link `read` marks primary, a hardware
/// Ethernet interface. None when the internet goes over anything else (Wi-Fi,
/// a VPN or virtual switch) or there is no route.
pub fn internet_wired_guid() -> Result<Option<String>, String> {
    let Some(primary) = primary_index() else { return Ok(None) };
    find_wired(|row| (row.InterfaceIndex == primary).then(|| guid_text(&row.InterfaceGuid)))
}

/// Physical Ethernet and Wi-Fi adapters.
pub fn read() -> Result<Vec<NetLink>, String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    use windows_sys::Win32::NetworkManagement::Ndis::MediaConnectStateConnected;
    const ETHERNET: u32 = 6;
    const WIFI: u32 = 71;
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: out pointer; freed with FreeMibTable.
    let r = unsafe { GetIfTable2(&mut table) };
    if r != 0 || table.is_null() {
        return Err(format!("Couldn't read the network adapters (error {r})"));
    }
    let primary = primary_index();
    let mut out = Vec::new();
    // SAFETY: the table holds NumEntries rows.
    let n = unsafe { (*table).NumEntries } as usize;
    let rows = unsafe { (*table).Table.as_ptr() };
    for i in 0..n {
        // SAFETY: i < n.
        let row = unsafe { &*rows.add(i) };
        // Hardware interfaces only (bit 0 of the flags), not filter or virtual layers.
        let hardware = row.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
        if !hardware || !(row.Type == ETHERNET || row.Type == WIFI) {
            continue;
        }
        let description = String::from_utf16_lossy(&row.Description).trim_end_matches('\0').trim().to_string();
        let wireless = row.Type == WIFI;
        let connected = row.MediaConnectState == MediaConnectStateConnected;
        let speed_bps = row.ReceiveLinkSpeed.max(row.TransmitLinkSpeed);
        out.push(NetLink {
            description,
            wireless,
            connected,
            primary: Some(row.InterfaceIndex) == primary,
            speed_bps,
            slower_since: (connected && !wireless)
                .then(|| crate::link_speed::slower_since(&guid_text(&row.InterfaceGuid), speed_bps))
                .flatten(),
            packets: row.InUcastPkts + row.InNUcastPkts + row.OutUcastPkts + row.OutNUcastPkts,
            errors: row.InErrors + row.OutErrors,
            wifi: None,
        });
    }
    // SAFETY: table from GetIfTable2.
    unsafe { FreeMibTable(table as *const _) };
    if out.iter().any(|l| l.wireless && l.connected) {
        if let Some(l) = out.iter_mut().find(|l| l.wireless && l.connected) {
            l.wifi = wifi_now();
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratings_only_from_explicit_names() {
        assert_eq!(rated_mbps("Realtek Gaming 2.5GbE Family Controller"), Some(2500));
        assert_eq!(rated_mbps("Intel(R) Ethernet Controller I226-V"), Some(2500));
        assert_eq!(rated_mbps("Intel(R) Ethernet Connection (17) I219-V"), Some(1000));
        assert_eq!(rated_mbps("Realtek PCIe GbE Family Controller"), Some(1000));
        assert_eq!(rated_mbps("Intel(R) Ethernet Connection I217-LM"), Some(1000));
        assert_eq!(rated_mbps("Marvell AQtion 10Gbit Network Adapter"), Some(10_000));
        assert_eq!(rated_mbps("Some Network Adapter"), None, "not stated");
        assert_eq!(rated_mbps("Killer E3100G 2.5 Gigabit Ethernet Controller"), Some(2500));
        assert_eq!(rated_mbps("Realtek USB FE Family Controller"), None);
    }

    #[test]
    fn signal_from_rssi_matches_windows() {
        // The dev PC: -58 dBm, which Windows shows as 84%.
        assert_eq!(signal_from_rssi(-58), 84);
        assert_eq!(signal_from_rssi(-50), 100);
        assert_eq!(signal_from_rssi(-30), 100);
        assert_eq!(signal_from_rssi(-100), 0);
        assert_eq!(signal_from_rssi(-120), 0);
    }

    #[test]
    fn wifi_band_from_channel() {
        let w = |c| Wifi { channel: Some(c), ..Default::default() };
        assert_eq!(w(6).band(), Some("2.4 GHz"));
        assert_eq!(w(149).band(), Some("5 GHz or 6 GHz"));
    }

    #[test]
    fn reads_this_pc() {
        let l = read().unwrap();
        println!("{l:#?}");
        assert!(l.iter().any(|x| x.primary && x.connected));
    }
}
