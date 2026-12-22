//! Processor topology as Windows reports it (v0.6, phase 2): physical cores,
//! their efficiency class (P-cores and E-cores on hybrid CPUs) and the L3
//! cache domains (one per CCD on Ryzen, so V-Cache shows as the larger one).
//!
//! Source: `GetLogicalProcessorInformationEx(RelationAll)`, documented and
//! read-only. Replaces guessing from the CPU name where it's available.

/// Logical processor ids are `group * 64 + bit`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Topology {
    pub cores: Vec<Core>,
    /// Level 3 (unified) caches, each with the logical processors sharing it.
    pub l3: Vec<Cache>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Core {
    pub logical: Vec<u32>,
    /// Higher is more performant. All equal on non-hybrid CPUs.
    pub efficiency_class: u8,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cache {
    pub size_bytes: u64,
    pub logical: Vec<u32>,
}

impl Topology {
    pub fn threads(&self) -> usize {
        self.cores.iter().map(|c| c.logical.len()).sum()
    }

    /// Hybrid: cores of more than one efficiency class (P-cores and E-cores).
    pub fn hybrid(&self) -> bool {
        let first = self.cores.first().map(|c| c.efficiency_class);
        self.cores.iter().any(|c| Some(c.efficiency_class) != first)
    }

    /// (performance cores, efficient cores) on a hybrid CPU.
    pub fn core_split(&self) -> Option<(usize, usize)> {
        if !self.hybrid() {
            return None;
        }
        let top = self.cores.iter().map(|c| c.efficiency_class).max()?;
        let p = self.cores.iter().filter(|c| c.efficiency_class == top).count();
        Some((p, self.cores.len() - p))
    }

    /// Cores per L3 domain, in the order Windows lists them.
    pub fn cores_per_l3(&self) -> Vec<usize> {
        self.l3
            .iter()
            .map(|c| self.cores.iter().filter(|core| core.logical.iter().any(|l| c.logical.contains(l))).count())
            .collect()
    }

    /// Two or more L3 domains of different sizes (dual-CCD X3D: one CCD has
    /// the stacked cache). Returns the index of the larger one.
    pub fn larger_l3(&self) -> Option<usize> {
        if self.l3.len() < 2 {
            return None;
        }
        let max = self.l3.iter().map(|c| c.size_bytes).max()?;
        let min = self.l3.iter().map(|c| c.size_bytes).min()?;
        (max > min).then(|| self.l3.iter().position(|c| c.size_bytes == max)).flatten()
    }
}

const RELATION_PROCESSOR_CORE: u32 = 0;
const RELATION_CACHE: u32 = 2;
const CACHE_UNIFIED: u32 = 0;
/// GROUP_AFFINITY on 64-bit Windows: KAFFINITY mask (8), group (2), reserved (6).
const GROUP_AFFINITY_SIZE: usize = 16;

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..o + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap_or([0; 8])))
}

/// Logical processors in `count` GROUP_AFFINITY entries starting at `o`.
fn logical_in(rec: &[u8], o: usize, count: u16) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for i in 0..count as usize {
        let base = o + i * GROUP_AFFINITY_SIZE;
        let mask = u64_at(rec, base)?;
        let group = u16_at(rec, base + 8)? as u32;
        out.extend((0..64).filter(|bit| mask & (1u64 << bit) != 0).map(|bit| group * 64 + bit));
    }
    Some(out)
}

/// Parse the buffer `GetLogicalProcessorInformationEx(RelationAll)` returns.
/// Pure. Records of other kinds are skipped; a malformed record ends parsing
/// with an error rather than a partial topology.
pub fn parse(buf: &[u8]) -> Result<Topology, String> {
    let mut t = Topology::default();
    let mut o = 0usize;
    while o < buf.len() {
        let kind = u32_at(buf, o).ok_or("truncated record header")?;
        let size = u32_at(buf, o + 4).ok_or("truncated record header")? as usize;
        if size < 8 || o + size > buf.len() {
            return Err(format!("bad record size {size} at offset {o}"));
        }
        let rec = &buf[o..o + size];
        match kind {
            RELATION_PROCESSOR_CORE => {
                // PROCESSOR_RELATIONSHIP: Flags, EfficiencyClass, Reserved[20], GroupCount, GroupMask[].
                let efficiency_class = *rec.get(9).ok_or("truncated core record")?;
                let groups = u16_at(rec, 30).ok_or("truncated core record")?;
                let logical = logical_in(rec, 32, groups).ok_or("truncated core record")?;
                t.cores.push(Core { logical, efficiency_class });
            }
            RELATION_CACHE => {
                // CACHE_RELATIONSHIP: Level, Associativity, LineSize, CacheSize, Type,
                // Reserved[18], GroupCount, GroupMask[].
                let level = *rec.get(8).ok_or("truncated cache record")?;
                let size_bytes = u32_at(rec, 12).ok_or("truncated cache record")? as u64;
                let kind = u32_at(rec, 16).ok_or("truncated cache record")?;
                if level == 3 && kind == CACHE_UNIFIED {
                    // GroupCount is 0 on older Windows, meaning one GroupMask.
                    let groups = u16_at(rec, 38).ok_or("truncated cache record")?.max(1);
                    let logical = logical_in(rec, 40, groups).ok_or("truncated cache record")?;
                    t.l3.push(Cache { size_bytes, logical });
                }
            }
            _ => {}
        }
        o += size;
    }
    if t.cores.is_empty() {
        return Err("Windows reported no processor cores".into());
    }
    Ok(t)
}

/// Read the topology. Fast (microseconds), no admin rights needed.
pub fn read() -> Result<Topology, String> {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationAll, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    let mut len = 0u32;
    // SAFETY: a null buffer with length 0 asks for the required size.
    unsafe { GetLogicalProcessorInformationEx(RelationAll, std::ptr::null_mut(), &mut len) };
    if len == 0 || len > 4 * 1024 * 1024 {
        return Err("Windows didn't report the processor layout".into());
    }
    // u64 storage keeps the buffer aligned for the structure.
    let mut storage = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: the buffer holds at least `len` bytes and is 8-byte aligned.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(
            RelationAll,
            storage.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
            &mut len,
        )
    };
    if ok == 0 {
        return Err(format!("Reading the processor layout failed ({})", std::io::Error::last_os_error()));
    }
    // SAFETY: `storage` owns at least `len` initialised bytes.
    let bytes = unsafe { std::slice::from_raw_parts(storage.as_ptr() as *const u8, len as usize) };
    parse(bytes)
}

/// The processor's name as Windows shows it.
pub fn name() -> Option<String> {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", winreg::enums::KEY_READ)
        .and_then(|k| k.get_value("ProcessorNameString"))
        .ok()
}

/// The microcode revision Windows reports for processor 0
/// (`HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0`, "Update Revision").
/// Intel: 8 bytes, the revision in the high 32 bits. AMD: 4 bytes, the patch
/// level itself (0x0B404035 on a Ryzen 7 9800X3D).
pub fn microcode_revision() -> Result<u32, String> {
    let k = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", winreg::enums::KEY_READ)
        .map_err(|e| format!("processor key: {e}"))?;
    let raw = k.get_raw_value("Update Revision").map_err(|e| format!("Update Revision: {e}"))?;
    revision_from(&raw.bytes).ok_or_else(|| "Update Revision has an unexpected format".into())
}

/// Pure: the revision from the raw "Update Revision" bytes.
pub fn revision_from(bytes: &[u8]) -> Option<u32> {
    match bytes.len() {
        4 => u32_at(bytes, 0),
        8 => u32_at(bytes, 4),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    //! Builders for GetLogicalProcessorInformationEx buffers.

    pub fn core(class: u8, logical: &[u32]) -> Vec<u8> {
        let mut r = vec![0u8; 48];
        r[0..4].copy_from_slice(&0u32.to_le_bytes());
        r[4..8].copy_from_slice(&48u32.to_le_bytes());
        r[9] = class;
        r[30..32].copy_from_slice(&1u16.to_le_bytes());
        r[32..40].copy_from_slice(&mask(logical).to_le_bytes());
        r
    }

    pub fn l3(size: u32, logical: &[u32]) -> Vec<u8> {
        let mut r = vec![0u8; 56];
        r[0..4].copy_from_slice(&2u32.to_le_bytes());
        r[4..8].copy_from_slice(&56u32.to_le_bytes());
        r[8] = 3;
        r[12..16].copy_from_slice(&size.to_le_bytes());
        r[38..40].copy_from_slice(&1u16.to_le_bytes());
        r[40..48].copy_from_slice(&mask(logical).to_le_bytes());
        r
    }

    pub fn package() -> Vec<u8> {
        let mut r = vec![0u8; 48];
        r[0..4].copy_from_slice(&3u32.to_le_bytes());
        r[4..8].copy_from_slice(&48u32.to_le_bytes());
        r
    }

    fn mask(logical: &[u32]) -> u64 {
        logical.iter().fold(0u64, |m, l| m | (1u64 << l))
    }

    /// A 16-core, 32-thread CPU with two L3 domains of the given sizes (MB).
    pub fn dual_ccd(l3_a_mb: u32, l3_b_mb: u32) -> Vec<u8> {
        let mut b = package();
        for c in 0..16u32 {
            b.extend(core(0, &[c * 2, c * 2 + 1]));
        }
        b.extend(l3(l3_a_mb << 20, &(0..16).collect::<Vec<_>>()));
        b.extend(l3(l3_b_mb << 20, &(16..32).collect::<Vec<_>>()));
        b
    }

    /// One 8-core die with two equal L3 caches (Ryzen 7 3700X).
    pub fn two_caches_on_one_die() -> Vec<u8> {
        let mut b = package();
        for c in 0..8u32 {
            b.extend(core(0, &[c * 2, c * 2 + 1]));
        }
        b.extend(l3(16 << 20, &(0..8).collect::<Vec<_>>()));
        b.extend(l3(16 << 20, &(8..16).collect::<Vec<_>>()));
        b
    }

    /// 8 P-cores with SMT (class 1) and 16 E-cores (class 0), one L3.
    pub fn hybrid() -> Vec<u8> {
        let mut b = package();
        for c in 0..8u32 {
            b.extend(core(1, &[c * 2, c * 2 + 1]));
        }
        for e in 0..16u32 {
            b.extend(core(0, &[16 + e]));
        }
        b.extend(l3(36 << 20, &(0..32).collect::<Vec<_>>()));
        b
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn dual_ccd_x3d_shows_the_larger_l3() {
        let t = parse(&dual_ccd(96, 32)).unwrap();
        assert_eq!(t.cores.len(), 16);
        assert_eq!(t.threads(), 32);
        assert!(!t.hybrid());
        assert_eq!(t.cores_per_l3(), vec![8, 8]);
        assert_eq!(t.larger_l3(), Some(0));
        assert_eq!(parse(&dual_ccd(32, 96)).unwrap().larger_l3(), Some(1));
        assert_eq!(parse(&dual_ccd(32, 32)).unwrap().larger_l3(), None, "equal CCDs");
    }

    #[test]
    fn hybrid_cores_are_split_by_efficiency_class() {
        let t = parse(&hybrid()).unwrap();
        assert!(t.hybrid());
        assert_eq!(t.core_split(), Some((8, 16)));
        assert_eq!(t.threads(), 32);
        assert_eq!(t.larger_l3(), None);
    }

    #[test]
    fn malformed_buffers_are_errors_not_partial_results() {
        assert!(parse(&[]).is_err(), "no cores");
        let mut b = dual_ccd(32, 32);
        b.truncate(b.len() - 3);
        assert!(parse(&b).is_err());
        let mut bad = core(0, &[0]);
        bad[4..8].copy_from_slice(&4u32.to_le_bytes()); // size below the header
        assert!(parse(&bad).is_err());
    }

    #[test]
    fn microcode_revision_is_the_high_dword() {
        assert_eq!(revision_from(&[0, 0, 0, 0, 0x2b, 0x01, 0, 0]), Some(0x12b));
        assert_eq!(revision_from(&[0x35, 0x40, 0x40, 0x0b]), Some(0x0b40_4035), "AMD layout");
        assert_eq!(revision_from(&[1, 2, 3]), None);
    }

    #[test]
    fn reads_this_pc() {
        // Read-only. Every PC has at least one core and an L3 on desktop CPUs.
        let t = read().expect("topology");
        println!(
            "cores {} threads {} hybrid {} split {:?} l3 {:?} cores_per_l3 {:?} larger {:?} microcode {:?}",
            t.cores.len(),
            t.threads(),
            t.hybrid(),
            t.core_split(),
            t.l3.iter().map(|c| c.size_bytes >> 20).collect::<Vec<_>>(),
            t.cores_per_l3(),
            t.larger_l3(),
            microcode_revision().map(|r| format!("{r:#x}"))
        );
        assert!(!t.cores.is_empty());
        assert!(t.threads() >= t.cores.len());
    }
}
