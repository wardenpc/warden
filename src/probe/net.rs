//! Network links (v0.6, phase 3): negotiated speed, error counters and Wi-Fi
//! signal of physical adapters. Read-only, no admin, no traffic sent.
//!
//! - GetIfTable2: speed, connection state and error counters since the
//!   adapter came up.
//! - GetBestInterfaceEx: which adapter carries traffic to the internet (a
//!   routing-table lookup; nothing is sent).
//! - WlanQueryInterface: signal quality, PHY type and link rates of the
//!   connected Wi-Fi adapter. The network name (SSID) and access point
//!   (BSSID) are never read or kept: Windows treats them as location data.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wifi {
    /// 0–100 as Windows reports it.
    pub signal: u32,
    /// "Wi-Fi 6E", "Wi-Fi 5", ...
    pub standard: Option<&'static str>,
    pub rx_mbps: u32,
    pub tx_mbps: u32,
    pub channel: Option<u32>,
}

impl Wifi {
    pub fn band(&self) -> Option<&'static str> {
        match self.channel? {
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
        || d.contains("i219")
        || d.contains("i211")
    {
        Some(1_000)
    } else {
        None
    }
}

fn phy_name(phy: i32) -> Option<&'static str> {
    // DOT11_PHY_TYPE: 7 HT (Wi-Fi 4), 8 VHT (Wi-Fi 5), 10 HE (Wi-Fi 6/6E), 11 EHT (Wi-Fi 7).
    match phy {
        7 => Some("Wi-Fi 4 (802.11n)"),
        8 => Some("Wi-Fi 5 (802.11ac)"),
        10 => Some("Wi-Fi 6 (802.11ax)"),
        11 => Some("Wi-Fi 7 (802.11be)"),
        4..=6 => Some("802.11a/b/g"),
        _ => None,
    }
}

fn wifi_now() -> Option<Wifi> {
    use windows_sys::Win32::NetworkManagement::WiFi::{
        wlan_interface_state_connected, wlan_intf_opcode_channel_number, wlan_intf_opcode_current_connection,
        WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface,
        WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST,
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
            let (mut size, mut data) = (0u32, std::ptr::null_mut());
            // SAFETY: valid handle and GUID; WLAN allocates the result.
            let r = unsafe {
                WlanQueryInterface(
                    h,
                    &info.InterfaceGuid,
                    wlan_intf_opcode_current_connection,
                    std::ptr::null(),
                    &mut size,
                    &mut data,
                    std::ptr::null_mut(),
                )
            };
            if r != 0 || data.is_null() {
                continue;
            }
            // SAFETY: the result is a WLAN_CONNECTION_ATTRIBUTES. Only the
            // signal, PHY and rate fields are read; SSID and BSSID are not.
            let a = unsafe { &*(data as *const WLAN_CONNECTION_ATTRIBUTES) };
            let assoc = &a.wlanAssociationAttributes;
            let mut wifi = Wifi {
                signal: assoc.wlanSignalQuality,
                standard: phy_name(assoc.dot11PhyType),
                rx_mbps: assoc.ulRxRate / 1000,
                tx_mbps: assoc.ulTxRate / 1000,
                channel: None,
            };
            // SAFETY: WLAN allocated it.
            unsafe { WlanFreeMemory(data) };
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
            {
                // SAFETY: a u32 channel number.
                wifi.channel = Some(unsafe { *(ch as *const u32) });
                unsafe { WlanFreeMemory(ch) };
            }
            out = Some(wifi);
            break;
        }
        // SAFETY: WLAN allocated it.
        unsafe { WlanFreeMemory(list as *const _) };
    }
    // SAFETY: handle from WlanOpenHandle.
    unsafe { WlanCloseHandle(h, std::ptr::null()) };
    out
}

/// Interface index that routes to the internet (1.1.1.1), from the routing table.
fn primary_index() -> Option<u32> {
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
            let g = row.InterfaceGuid;
            out.push(format!(
                "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
                g.data1,
                g.data2,
                g.data3,
                g.data4[0],
                g.data4[1],
                g.data4[2],
                g.data4[3],
                g.data4[4],
                g.data4[5],
                g.data4[6],
                g.data4[7]
            ));
        }
    }
    // SAFETY: table from GetIfTable2.
    unsafe { FreeMibTable(table as *const _) };
    Ok(out)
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
        out.push(NetLink {
            description,
            wireless,
            connected,
            primary: Some(row.InterfaceIndex) == primary,
            speed_bps: row.ReceiveLinkSpeed.max(row.TransmitLinkSpeed),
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
        assert_eq!(rated_mbps("Marvell AQtion 10Gbit Network Adapter"), Some(10_000));
        assert_eq!(rated_mbps("Some Network Adapter"), None, "not stated");
        assert_eq!(rated_mbps("Killer E3100G 2.5 Gigabit Ethernet Controller"), Some(2500));
        assert_eq!(rated_mbps("Realtek USB FE Family Controller"), None);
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
