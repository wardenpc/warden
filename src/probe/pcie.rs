//! PCI Express links of graphics cards and NVMe drives (v0.6, phase 2).
//!
//! Source: the documented PCI device properties (DEVPKEY_PciDevice_Current/
//! MaxLinkSpeed and Width, pciprop.h) through cfgmgr32. Read-only, no admin.
//!
//! What a reading means depends on where the device sits:
//! - Directly under a root port, the device's link IS the slot link.
//! - Behind a switch (most current AMD graphics cards have one built in), the
//!   device reports its link to the switch inside the card. The slot link
//!   belongs to the switch's upstream port, whose link Windows doesn't expose.
//!   Warden then says the slot link isn't readable instead of trusting the
//!   internal one.
//!
//! Link speed drops at idle by design (power saving), so only the width is
//! judged from a reading taken at an unknown load.

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::Properties::DEVPROPKEY;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Graphics,
    Nvme,
}

/// Where the device attaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attach {
    /// Directly under a root port: the reading is the slot link.
    RootPort,
    /// Behind one or more switch ports: the reading is an internal link.
    BehindSwitch,
    /// The parent chain couldn't be read.
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PcieLink {
    pub name: String,
    /// For NVMe: the drive's model, from the disk device under the controller.
    pub drive: Option<String>,
    pub kind: LinkKind,
    pub attach: Attach,
    /// PCIe generation (1 = 2.5 GT/s ... 5 = 32 GT/s).
    pub current_gen: Option<u32>,
    pub current_width: Option<u32>,
    pub max_gen: Option<u32>,
    pub max_width: Option<u32>,
}

impl PcieLink {
    /// "Gen 4 x4" style text for a generation and width.
    pub fn describe(gen: Option<u32>, width: Option<u32>) -> String {
        match (gen, width) {
            (Some(g), Some(w)) => format!("PCIe {}.0 x{w}", g.min(7)),
            (None, Some(w)) => format!("x{w}"),
            (Some(g), None) => format!("PCIe {}.0", g.min(7)),
            (None, None) => "not reported".into(),
        }
    }

    /// Lanes in use are fewer than the device supports. Only meaningful for a
    /// slot link (directly under a root port).
    pub fn narrower_than_capable(&self) -> Option<(u32, u32)> {
        match (self.attach, self.current_width, self.max_width) {
            (Attach::RootPort, Some(c), Some(m)) if c > 0 && c < m => Some((c, m)),
            _ => None,
        }
    }
}

/// Device type from the PCI compatible ID "PCI\CC_xxyyzz&DT_n" (n: 0/1
/// endpoint, 4 root port, 5 upstream switch port, 6 downstream switch port).
pub fn device_type(compatible_ids: &[String]) -> Option<u32> {
    compatible_ids.iter().find_map(|id| {
        let up = id.to_ascii_uppercase();
        let i = up.find("&DT_")?;
        up[i + 4..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
    })
}

/// Class code "xxyy" from "PCI\CC_xxyyzz".
pub fn class_code(compatible_ids: &[String]) -> Option<String> {
    compatible_ids.iter().find_map(|id| {
        let up = id.to_ascii_uppercase();
        let i = up.find("PCI\\CC_")?;
        up.get(i + 7..i + 11).map(str::to_string)
    })
}

/// Which links matter: display (0300, 0302) and NVMe (0108).
pub fn kind_of(class: &str) -> Option<LinkKind> {
    match class {
        "0300" | "0302" => Some(LinkKind::Graphics),
        "0108" => Some(LinkKind::Nvme),
        _ => None,
    }
}

/// Attachment from the device types of the parents, nearest first.
pub fn attach_from(parent_types: &[Option<u32>]) -> Attach {
    match parent_types.first() {
        Some(Some(4)) => Attach::RootPort,
        Some(Some(5 | 6)) => Attach::BehindSwitch,
        _ => Attach::Unknown,
    }
}

// ---------------------------------------------------------------------------
// Reading (cfgmgr32)
// ---------------------------------------------------------------------------

const PCI_LINK: GUID =
    GUID { data1: 0x3ab2_2e31, data2: 0x8264, data3: 0x4b4e, data4: [0x9a, 0xf5, 0xa8, 0xd2, 0xd8, 0xe3, 0x3e, 0x62] };
const DEVICE_BASE: GUID =
    GUID { data1: 0xa45c_254e, data2: 0xdf1c, data3: 0x4efd, data4: [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0] };
const NAME: GUID =
    GUID { data1: 0xb725_f130, data2: 0x47ef, data3: 0x101a, data4: [0xa5, 0xf1, 0x02, 0x60, 0x8c, 0x9e, 0xeb, 0xac] };

const fn key(fmtid: GUID, pid: u32) -> DEVPROPKEY {
    DEVPROPKEY { fmtid, pid }
}

const CUR_SPEED: DEVPROPKEY = key(PCI_LINK, 9);
const CUR_WIDTH: DEVPROPKEY = key(PCI_LINK, 10);
const MAX_SPEED: DEVPROPKEY = key(PCI_LINK, 11);
const MAX_WIDTH: DEVPROPKEY = key(PCI_LINK, 12);
const DESC: DEVPROPKEY = key(DEVICE_BASE, 2);
const COMPATIBLE_IDS: DEVPROPKEY = key(DEVICE_BASE, 4);
const PARENT: DEVPROPKEY = key(
    GUID { data1: 0x4340_a6c5, data2: 0x93fa, data3: 0x4706, data4: [0x97, 0x2c, 0x7b, 0x64, 0x80, 0x08, 0xa5, 0xa7] },
    8,
);
const FRIENDLY_NAME: DEVPROPKEY = key(DEVICE_BASE, 14);
const DEVICE_NAME: DEVPROPKEY = key(NAME, 10);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Raw property bytes, or None.
fn prop(devinst: u32, k: &DEVPROPKEY) -> Option<Vec<u8>> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::CM_Get_DevNode_PropertyW;
    let mut ty = 0u32;
    let mut size = 0u32;
    // SAFETY: a null buffer asks for the size.
    unsafe { CM_Get_DevNode_PropertyW(devinst, k, &mut ty, std::ptr::null_mut(), &mut size, 0) };
    if size == 0 || size > 64 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: the buffer holds `size` bytes.
    let r = unsafe { CM_Get_DevNode_PropertyW(devinst, k, &mut ty, buf.as_mut_ptr(), &mut size, 0) };
    (r == 0).then_some(buf)
}

fn prop_u32(devinst: u32, k: &DEVPROPKEY) -> Option<u32> {
    prop(devinst, k).filter(|b| b.len() >= 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn utf16_strings(b: &[u8]) -> Vec<String> {
    let w: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    w.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

fn prop_strings(devinst: u32, k: &DEVPROPKEY) -> Vec<String> {
    prop(devinst, k).map(|b| utf16_strings(&b)).unwrap_or_default()
}

fn locate(instance_id: &str) -> Option<u32> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::CM_Locate_DevNodeW;
    let id = wide(instance_id);
    let mut dn = 0u32;
    // SAFETY: valid NUL-terminated id; flag 0 = present devices only.
    (unsafe { CM_Locate_DevNodeW(&mut dn, id.as_ptr(), 0) } == 0).then_some(dn)
}

/// Friendly name of the first child device (the disk under an NVMe controller).
fn child_name(dn: u32) -> Option<String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::CM_Get_Child;
    let mut child = 0u32;
    // SAFETY: valid out pointer.
    if unsafe { CM_Get_Child(&mut child, dn, 0) } != 0 {
        return None;
    }
    prop_strings(child, &FRIENDLY_NAME).into_iter().next()
}

/// Present PCI devices' instance ids.
fn pci_instance_ids() -> Result<Vec<String>, String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW, CM_GETIDLIST_FILTER_ENUMERATOR,
        CM_GETIDLIST_FILTER_PRESENT,
    };
    let filter = wide("PCI");
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut len = 0u32;
    // SAFETY: valid filter and out pointer.
    let r = unsafe { CM_Get_Device_ID_List_SizeW(&mut len, filter.as_ptr(), flags) };
    if r != 0 || len == 0 || len > 4 * 1024 * 1024 {
        return Err(format!("Couldn't list PCI devices (error {r})"));
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: the buffer holds `len` characters.
    let r = unsafe { CM_Get_Device_ID_ListW(filter.as_ptr(), buf.as_mut_ptr(), len, flags) };
    if r != 0 {
        return Err(format!("Couldn't list PCI devices (error {r})"));
    }
    Ok(buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect())
}

/// Read the links of present graphics cards and NVMe drives.
pub fn read() -> Result<Vec<PcieLink>, String> {
    let mut out = Vec::new();
    for id in pci_instance_ids()? {
        let Some(dn) = locate(&id) else { continue };
        let compat = prop_strings(dn, &COMPATIBLE_IDS);
        let Some(kind) = class_code(&compat).as_deref().and_then(kind_of) else { continue };
        // Parents, nearest first, while they're PCI devices.
        let mut parent_types = Vec::new();
        let mut parent = prop_strings(dn, &PARENT).into_iter().next();
        while let Some(p) = parent.filter(|p| p.to_ascii_uppercase().starts_with("PCI\\")) {
            let Some(pdn) = locate(&p) else { break };
            parent_types.push(device_type(&prop_strings(pdn, &COMPATIBLE_IDS)));
            parent = prop_strings(pdn, &PARENT).into_iter().next();
            if parent_types.len() > 8 {
                break;
            }
        }
        let name = [FRIENDLY_NAME, DEVICE_NAME, DESC]
            .iter()
            .find_map(|k| prop_strings(dn, k).into_iter().next())
            .unwrap_or_else(|| id.clone());
        let drive = (kind == LinkKind::Nvme).then(|| child_name(dn)).flatten();
        out.push(PcieLink {
            name,
            drive,
            kind,
            attach: attach_from(&parent_types),
            current_gen: prop_u32(dn, &CUR_SPEED),
            current_width: prop_u32(dn, &CUR_WIDTH),
            max_gen: prop_u32(dn, &MAX_SPEED),
            max_width: prop_u32(dn, &MAX_WIDTH),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn compatible_ids_give_class_and_type() {
        let gpu =
            ids(&["PCI\\VEN_1002&DEV_7550&REV_C0", "PCI\\VEN_1002&CC_030000", "PCI\\CC_030000&DT_1", "PCI\\CC_0300"]);
        assert_eq!(class_code(&gpu).as_deref(), Some("0300"));
        assert_eq!(device_type(&gpu), Some(1));
        assert_eq!(kind_of("0300"), Some(LinkKind::Graphics));
        let nvme = ids(&["PCI\\CC_010802&DT_0"]);
        assert_eq!(kind_of(&class_code(&nvme).unwrap()), Some(LinkKind::Nvme));
        assert_eq!(device_type(&ids(&["PCI\\CC_060400&DT_6"])), Some(6));
        assert_eq!(kind_of("0604"), None, "bridges aren't judged");
    }

    #[test]
    fn attachment_from_parents() {
        // The dev PC: NVMe under a root port; RX 9070 XT behind AMD's internal switch.
        assert_eq!(attach_from(&[Some(4)]), Attach::RootPort);
        assert_eq!(attach_from(&[Some(6), Some(5), Some(4)]), Attach::BehindSwitch);
        assert_eq!(attach_from(&[]), Attach::Unknown);
        assert_eq!(attach_from(&[None]), Attach::Unknown);
    }

    #[test]
    fn only_slot_links_are_judged_for_width() {
        let l = |attach, cur, max| PcieLink {
            name: "x".into(),
            drive: None,
            kind: LinkKind::Graphics,
            attach,
            current_gen: Some(1),
            current_width: Some(cur),
            max_gen: Some(4),
            max_width: Some(max),
        };
        assert_eq!(l(Attach::RootPort, 8, 16).narrower_than_capable(), Some((8, 16)));
        assert_eq!(l(Attach::RootPort, 16, 16).narrower_than_capable(), None, "idle Gen1 is not judged");
        assert_eq!(l(Attach::BehindSwitch, 8, 16).narrower_than_capable(), None, "internal link");
        assert_eq!(l(Attach::Unknown, 8, 16).narrower_than_capable(), None);
        assert_eq!(PcieLink::describe(Some(4), Some(4)), "PCIe 4.0 x4");
    }

    #[test]
    fn reads_this_pc() {
        let links = read().expect("PCI links");
        println!("{links:#?}");
    }

    /// Needs a PC with a graphics card on PCIe: virtual machines (such as CI
    /// runners) may show no links, or links without one.
    /// `cargo test -- --ignored finds_the_graphics_link`.
    #[test]
    #[ignore = "needs a PC with a PCIe graphics card"]
    fn finds_the_graphics_link() {
        let links = read().expect("PCI links");
        assert!(links.iter().any(|l| l.kind == LinkKind::Graphics), "{links:#?}");
    }
}
