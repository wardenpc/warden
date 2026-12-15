//! Monitor capabilities from its EDID (v0.6, phase 2, research item R3).
//!
//! Source: the EDID copy Windows keeps for each monitor in its device
//! registry key ("Device Parameters\EDID"). That location is a convention,
//! not documented, and can hold a stale or truncated copy, so a copy is used
//! only when:
//! - the header and every block checksum are valid, and
//! - its manufacturer and product code match what Windows' documented display
//!   API (DISPLAYCONFIG_TARGET_DEVICE_NAME) reports for the active monitor.
//!
//! Only explicit timings are parsed: detailed timings in the base block and
//! CTA-861 extension, and DisplayID type I and VII timings. Short codes (VICs,
//! DisplayID type VIII) are skipped, so the highest refresh found can only be
//! too low, never too high: a missed timing hides a finding, it never makes
//! one up.

#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    pub width: u32,
    pub height: u32,
    pub pixel_clock_khz: u64,
    pub refresh_hz: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edid {
    /// Manufacturer id as DisplayConfig reports it (bytes 8–9 read little-endian).
    pub manufacturer_id: u16,
    pub product_code: u16,
    /// The preferred (native) timing: the first detailed timing.
    pub preferred: Option<Timing>,
    pub timings: Vec<Timing>,
    /// Range limits descriptor: maximum vertical rate, an upper bound (often the VRR range), not a mode.
    pub range_max_hz: Option<u32>,
    /// Extension blocks the header announced but the copy didn't contain.
    pub missing_blocks: usize,
}

impl Edid {
    /// Highest refresh among the explicit timings at the native resolution.
    pub fn max_at_native(&self) -> Option<&Timing> {
        let p = self.preferred.as_ref()?;
        self.timings
            .iter()
            .filter(|t| t.width == p.width && t.height == p.height)
            .max_by(|a, b| a.refresh_hz.total_cmp(&b.refresh_hz))
    }
}

const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];

fn checksum_ok(block: &[u8]) -> bool {
    block.len() == 128 && block.iter().fold(0u8, |s, b| s.wrapping_add(*b)) == 0
}

fn refresh(pixel_clock_khz: u64, htotal: u64, vtotal: u64) -> Option<f64> {
    (htotal > 0 && vtotal > 0 && pixel_clock_khz > 0)
        .then(|| pixel_clock_khz as f64 * 1000.0 / (htotal * vtotal) as f64)
}

/// An 18-byte detailed timing descriptor. None for display descriptors
/// (pixel clock 0) and interlaced timings.
fn dtd(d: &[u8]) -> Option<Timing> {
    let clock = u16::from_le_bytes([d[0], d[1]]) as u64 * 10;
    if clock == 0 || d[17] & 0x80 != 0 {
        return None;
    }
    let ha = d[2] as u64 | ((d[4] as u64 >> 4) << 8);
    let hb = d[3] as u64 | ((d[4] as u64 & 0xF) << 8);
    let va = d[5] as u64 | ((d[7] as u64 >> 4) << 8);
    let vb = d[6] as u64 | ((d[7] as u64 & 0xF) << 8);
    Some(Timing {
        width: ha as u32,
        height: va as u32,
        pixel_clock_khz: clock,
        refresh_hz: refresh(clock, ha + hb, va + vb)?,
    })
}

/// A 20-byte DisplayID timing (type I: 10 kHz units, type VII: 1 kHz units;
/// values are stored minus one).
fn displayid_timing(d: &[u8], khz_per_unit: u64) -> Option<Timing> {
    let le16 = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]) as u64 + 1;
    let clock = (u32::from_le_bytes([d[0], d[1], d[2], 0]) as u64 + 1) * khz_per_unit;
    if d[3] & 0x10 != 0 {
        return None; // interlaced
    }
    let (ha, hb, va, vb) = (le16(4), le16(6), le16(12), le16(14));
    Some(Timing {
        width: ha as u32,
        height: va as u32,
        pixel_clock_khz: clock,
        refresh_hz: refresh(clock, ha + hb, va + vb)?,
    })
}

fn displayid_block(b: &[u8], out: &mut Vec<Timing>) {
    // b[0] = 0x70 tag, b[1] version, b[2] payload bytes, b[3] product type, b[4] extension count.
    let end = (5 + b[2] as usize).min(127);
    let mut o = 5;
    while o + 3 <= end {
        let (tag, len) = (b[o], b[o + 2] as usize);
        let data_end = (o + 3 + len).min(end);
        let unit = match tag {
            0x03 => Some(10),
            0x22 => Some(1),
            _ => None,
        };
        if let Some(unit) = unit {
            let mut t = o + 3;
            while t + 20 <= data_end {
                out.extend(displayid_timing(&b[t..t + 20], unit));
                t += 20;
            }
        }
        if len == 0 && tag == 0 {
            break; // padding
        }
        o += 3 + len;
    }
}

/// Parse and validate an EDID copy.
pub fn parse(bytes: &[u8]) -> Result<Edid, String> {
    if bytes.len() < 128 || bytes[..8] != HEADER {
        return Err("not an EDID (header missing)".into());
    }
    if !checksum_ok(&bytes[..128]) {
        return Err("EDID base block checksum is wrong".into());
    }
    let announced = bytes[126] as usize;
    let present = (bytes.len() / 128).saturating_sub(1).min(announced);
    let mut timings = Vec::new();
    let mut range_max_hz = None;
    for d in (54..126).step_by(18) {
        let desc = &bytes[d..d + 18];
        if desc[0] == 0 && desc[1] == 0 && desc[3] == 0xFD {
            // Range limits; byte 4 bit 1 adds 255 to the maximum vertical rate.
            let offset = if desc[4] & 0b10 != 0 { 255 } else { 0 };
            range_max_hz = Some(desc[6] as u32 + offset);
        } else {
            timings.extend(dtd(desc));
        }
    }
    let preferred = timings.first().cloned();
    for i in 1..=present {
        let b = &bytes[i * 128..(i + 1) * 128];
        if !checksum_ok(b) {
            return Err(format!("EDID extension block {i} checksum is wrong"));
        }
        match b[0] {
            0x02 => {
                // CTA-861: detailed timings from offset b[2] to the end of the block.
                let start = b[2] as usize;
                if (4..=127).contains(&start) {
                    let mut o = start;
                    while o + 18 <= 127 {
                        match dtd(&b[o..o + 18]) {
                            Some(t) => timings.push(t),
                            None if b[o] == 0 && b[o + 1] == 0 => break,
                            None => {}
                        }
                        o += 18;
                    }
                }
            }
            0x70 => displayid_block(b, &mut timings),
            _ => {}
        }
    }
    Ok(Edid {
        manufacturer_id: u16::from_le_bytes([bytes[8], bytes[9]]),
        product_code: u16::from_le_bytes([bytes[10], bytes[11]]),
        preferred,
        timings,
        range_max_hz,
        missing_blocks: announced - present,
    })
}

/// "DISPLAY\DELA238\7&26919d76&0&UID256" from a monitor device interface path
/// ("\\?\DISPLAY#DELA238#7&26919d76&0&UID256#{e6f07b5f-...}").
pub fn instance_from_path(path: &str) -> Option<String> {
    let p = path.strip_prefix(r"\\?\")?;
    let mut parts: Vec<&str> = p.split('#').collect();
    if parts.len() < 4 || !parts.last()?.starts_with('{') {
        return None;
    }
    parts.pop();
    Some(parts.join("\\"))
}

/// Read and check the EDID of the monitor at `device_path`, whose ids Windows'
/// display API reported as `ids` (manufacturer, product code).
pub fn read(device_path: &str, ids: (u16, u16)) -> Result<Edid, String> {
    let inst = instance_from_path(device_path).ok_or("unexpected monitor device path")?;
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            format!(r"SYSTEM\CurrentControlSet\Enum\{inst}\Device Parameters"),
            winreg::enums::KEY_READ,
        )
        .map_err(|e| format!("monitor key: {e}"))?;
    let raw = key.get_raw_value("EDID").map_err(|e| format!("EDID: {e}"))?;
    let e = parse(&raw.bytes)?;
    if (e.manufacturer_id, e.product_code) != ids {
        return Err("the stored EDID belongs to a different monitor".into());
    }
    Ok(e)
}

#[cfg(test)]
pub(crate) mod fixtures {
    pub fn hex(s: &str) -> Vec<u8> {
        let s = s.trim();
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// The dev PC's monitor (Dell AW2524HF), serial number removed.
    pub fn aw2524hf() -> Vec<u8> {
        hex(include_str!("../../tests/fixtures/edid/dell-aw2524hf.hex"))
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn real_monitor_edid() {
        let e = parse(&aw2524hf()).expect("valid EDID");
        assert_eq!(e.manufacturer_id, 0xAC10, "DEL, as DisplayConfig reports it");
        assert_eq!(e.product_code, 0xA238);
        assert_eq!(e.missing_blocks, 0);
        assert_eq!(e.range_max_hz, Some(500));
        let p = e.preferred.as_ref().unwrap();
        assert_eq!((p.width, p.height), (1920, 1080));
        let max = e.max_at_native().unwrap();
        println!("timings: {:#?}", e.timings);
        assert!(max.refresh_hz > 400.0, "high-refresh timing from an extension: {max:?}");
    }

    #[test]
    fn broken_copies_are_rejected_not_guessed() {
        let mut bad = aw2524hf();
        bad[20] ^= 1;
        assert!(parse(&bad).is_err(), "base checksum");
        let mut ext = aw2524hf();
        ext[200] ^= 1;
        assert!(parse(&ext).is_err(), "extension checksum");
        assert!(parse(&[0u8; 128]).is_err(), "no header");
        // Truncated: only the base block of an EDID announcing extensions.
        let base = parse(&aw2524hf()[..128]).unwrap();
        assert_eq!(base.missing_blocks, 2);
        assert!(base.max_at_native().unwrap().refresh_hz < 100.0, "base block alone under-states, never over-states");
    }

    #[test]
    fn device_path_to_instance() {
        assert_eq!(
            instance_from_path(r"\\?\DISPLAY#DELA238#7&26919d76&0&UID256#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}")
                .as_deref(),
            Some(r"DISPLAY\DELA238\7&26919d76&0&UID256")
        );
        assert_eq!(instance_from_path("DISPLAY1"), None);
    }
}
