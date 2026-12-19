//! GPU chip and architecture from the PCI ids Windows reports for the display
//! adapter (hardware intelligence phase 3). Exact ids only: AMD's RDNA 3+ ids
//! sit beside datacenter ids, so ranges would guess; an id not listed is
//! simply unknown. Sourced in `research_notes/gpu-pci-ids.md`; the older
//! generations and laptop chips added in 0.9.0 were checked 2026-12-17 against
//! pci.ids (chip) and, for NVIDIA, the README (every id listed there too), for
//! AMD amdgpu.ids, for Intel the dGPU documentation and the kernel's pciids.h.
#![allow(dead_code)] // consumed by the capabilities view (phase 4)

/// PCI ID Repository (pci.ids), checked 2026-12-14 and 2026-12-17.
pub const SRC_PCI_IDS: &str = "https://pci-ids.ucw.cz/v2.2/pci.ids";
/// libdrm amdgpu.ids (AMD device + revision -> product).
pub const SRC_AMDGPU_IDS: &str = "https://gitlab.freedesktop.org/mesa/drm/-/raw/main/data/amdgpu.ids";
/// NVIDIA driver 620.73.04 README, supported products appendix.
pub const SRC_NVIDIA: &str = "https://download.nvidia.com/XFree86/Linux-x86_64/620.73.04/README/supportedchips.html";
/// Intel dGPU documentation and the Linux kernel's pciids.h.
pub const SRC_INTEL: &str = "https://dgpu-docs.intel.com/legacy/supported-hardware/i915-driver-gpus.html";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    Polaris,
    Vega,
    Rdna1,
    Rdna2,
    Rdna3,
    Rdna4,
    Maxwell,
    Pascal,
    Volta,
    Turing,
    Ampere,
    Ada,
    Blackwell,
    Alchemist,
    Battlemage,
}

impl Arch {
    pub fn label(self) -> &'static str {
        match self {
            Arch::Polaris => "Polaris (GCN 4)",
            Arch::Vega => "Vega (GCN 5)",
            Arch::Rdna1 => "RDNA 1",
            Arch::Rdna2 => "RDNA 2",
            Arch::Rdna3 => "RDNA 3",
            Arch::Rdna4 => "RDNA 4",
            Arch::Maxwell => "Maxwell",
            Arch::Pascal => "Pascal",
            Arch::Volta => "Volta",
            Arch::Turing => "Turing",
            Arch::Ampere => "Ampere",
            Arch::Ada => "Ada Lovelace",
            Arch::Blackwell => "Blackwell",
            Arch::Alchemist => "Arc Alchemist (Xe-HPG)",
            Arch::Battlemage => "Arc Battlemage (Xe2)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    pub codename: &'static str,
    pub arch: Arch,
}

pub const AMD: u16 = 0x1002;
pub const NVIDIA: u16 = 0x10DE;
pub const INTEL: u16 = 0x8086;

/// (vendor, device, codename, architecture). Discrete graphics only (desktop
/// cards and laptop chips); built-in graphics are never listed.
#[rustfmt::skip]
const CHIPS: &[(u16, u16, &str, Arch)] = &[
    // AMD Polaris, Vega and RDNA 1 (pci.ids for the chip, amdgpu.ids for the products)
    (AMD, 0x67DF, "Ellesmere", Arch::Polaris), (AMD, 0x6FDF, "Polaris 20", Arch::Polaris), (AMD, 0x67EF, "Baffin", Arch::Polaris),
    (AMD, 0x67FF, "Baffin", Arch::Polaris), (AMD, 0x699F, "Lexa", Arch::Polaris), (AMD, 0x6987, "Lexa", Arch::Polaris),
    (AMD, 0x687F, "Vega 10", Arch::Vega), (AMD, 0x66AF, "Vega 20", Arch::Vega),
    (AMD, 0x731F, "Navi 10", Arch::Rdna1), (AMD, 0x7340, "Navi 14", Arch::Rdna1),
    // AMD RDNA 2 (pci.ids, amdgpu.ids, kernel amdgpu_drv.c)
    (AMD, 0x73A5, "Navi 21", Arch::Rdna2), (AMD, 0x73AF, "Navi 21", Arch::Rdna2), (AMD, 0x73BF, "Navi 21", Arch::Rdna2),
    (AMD, 0x73DF, "Navi 22", Arch::Rdna2), (AMD, 0x73EF, "Navi 23", Arch::Rdna2), (AMD, 0x73FF, "Navi 23", Arch::Rdna2),
    (AMD, 0x7424, "Navi 24", Arch::Rdna2), (AMD, 0x743F, "Navi 24", Arch::Rdna2),
    // AMD RDNA 3 (pci.ids, amdgpu.ids; 749F pci.ids only)
    (AMD, 0x744C, "Navi 31", Arch::Rdna3), (AMD, 0x747E, "Navi 32", Arch::Rdna3), (AMD, 0x7480, "Navi 33", Arch::Rdna3),
    (AMD, 0x7499, "Navi 33", Arch::Rdna3), (AMD, 0x749F, "Navi 33", Arch::Rdna3),
    (AMD, 0x7483, "Navi 33", Arch::Rdna3), // RX 7600M / 7600M XT (laptop)
    // AMD RDNA 4 (pci.ids, amdgpu.ids)
    (AMD, 0x7550, "Navi 48", Arch::Rdna4), (AMD, 0x7551, "Navi 48", Arch::Rdna4), (AMD, 0x7590, "Navi 44", Arch::Rdna4),
    // NVIDIA Ampere (pci.ids, NVIDIA README)
    (NVIDIA, 0x2203, "GA102", Arch::Ampere), (NVIDIA, 0x2204, "GA102", Arch::Ampere), (NVIDIA, 0x2205, "GA102", Arch::Ampere),
    (NVIDIA, 0x2206, "GA102", Arch::Ampere), (NVIDIA, 0x2207, "GA102", Arch::Ampere), (NVIDIA, 0x2208, "GA102", Arch::Ampere),
    (NVIDIA, 0x220A, "GA102", Arch::Ampere), (NVIDIA, 0x2216, "GA102", Arch::Ampere), (NVIDIA, 0x2414, "GA103", Arch::Ampere),
    (NVIDIA, 0x2482, "GA104", Arch::Ampere), (NVIDIA, 0x2484, "GA104", Arch::Ampere), (NVIDIA, 0x2486, "GA104", Arch::Ampere),
    (NVIDIA, 0x2487, "GA104", Arch::Ampere), (NVIDIA, 0x2488, "GA104", Arch::Ampere), (NVIDIA, 0x2489, "GA104", Arch::Ampere),
    (NVIDIA, 0x248C, "GA104", Arch::Ampere), (NVIDIA, 0x248D, "GA104", Arch::Ampere), (NVIDIA, 0x248E, "GA104", Arch::Ampere),
    (NVIDIA, 0x24C7, "GA104", Arch::Ampere), (NVIDIA, 0x24C8, "GA104", Arch::Ampere), (NVIDIA, 0x24C9, "GA104", Arch::Ampere),
    (NVIDIA, 0x2501, "GA106", Arch::Ampere), (NVIDIA, 0x2503, "GA106", Arch::Ampere), (NVIDIA, 0x2504, "GA106", Arch::Ampere),
    (NVIDIA, 0x2507, "GA106", Arch::Ampere), (NVIDIA, 0x2508, "GA106", Arch::Ampere), (NVIDIA, 0x2509, "GA106", Arch::Ampere),
    (NVIDIA, 0x2544, "GA106", Arch::Ampere), (NVIDIA, 0x2582, "GA107", Arch::Ampere), (NVIDIA, 0x2583, "GA107", Arch::Ampere),
    (NVIDIA, 0x2584, "GA107", Arch::Ampere),
    // NVIDIA Ada Lovelace
    (NVIDIA, 0x2682, "AD102", Arch::Ada), (NVIDIA, 0x2684, "AD102", Arch::Ada), (NVIDIA, 0x2685, "AD102", Arch::Ada),
    (NVIDIA, 0x2687, "AD102", Arch::Ada), (NVIDIA, 0x2689, "AD102", Arch::Ada), (NVIDIA, 0x2702, "AD103", Arch::Ada),
    (NVIDIA, 0x2703, "AD103", Arch::Ada), (NVIDIA, 0x2704, "AD103", Arch::Ada), (NVIDIA, 0x2705, "AD103", Arch::Ada),
    (NVIDIA, 0x2709, "AD103", Arch::Ada), (NVIDIA, 0x2782, "AD104", Arch::Ada), (NVIDIA, 0x2783, "AD104", Arch::Ada),
    (NVIDIA, 0x2786, "AD104", Arch::Ada), (NVIDIA, 0x2788, "AD104", Arch::Ada), (NVIDIA, 0x2803, "AD106", Arch::Ada),
    (NVIDIA, 0x2805, "AD106", Arch::Ada), (NVIDIA, 0x2808, "AD106", Arch::Ada), (NVIDIA, 0x2882, "AD107", Arch::Ada),
    // NVIDIA Blackwell
    (NVIDIA, 0x2B85, "GB202", Arch::Blackwell), (NVIDIA, 0x2B87, "GB202", Arch::Blackwell), (NVIDIA, 0x2B8C, "GB202", Arch::Blackwell),
    (NVIDIA, 0x2C02, "GB203", Arch::Blackwell), (NVIDIA, 0x2C05, "GB203", Arch::Blackwell), (NVIDIA, 0x2C09, "GB203", Arch::Blackwell),
    (NVIDIA, 0x2F02, "GB205", Arch::Blackwell), (NVIDIA, 0x2F04, "GB205", Arch::Blackwell), (NVIDIA, 0x2F06, "GB205", Arch::Blackwell),
    (NVIDIA, 0x2D04, "GB206", Arch::Blackwell), (NVIDIA, 0x2D05, "GB206", Arch::Blackwell), (NVIDIA, 0x2D83, "GB207", Arch::Blackwell),
    // NVIDIA older generations (Maxwell to Turing) and laptop chips of every generation: pci.ids for the
    // chip, and each id is also in NVIDIA's README (supported products, legacy list included).
    // Maxwell
    (NVIDIA, 0x1340, "GM108M", Arch::Maxwell), (NVIDIA, 0x1341, "GM108M", Arch::Maxwell), (NVIDIA, 0x1344, "GM108M", Arch::Maxwell),
    (NVIDIA, 0x1346, "GM108M", Arch::Maxwell), (NVIDIA, 0x1347, "GM108M", Arch::Maxwell), (NVIDIA, 0x1348, "GM108M", Arch::Maxwell),
    (NVIDIA, 0x1349, "GM108M", Arch::Maxwell), (NVIDIA, 0x134B, "GM108M", Arch::Maxwell), (NVIDIA, 0x134D, "GM108M", Arch::Maxwell),
    (NVIDIA, 0x134E, "GM108M", Arch::Maxwell), (NVIDIA, 0x134F, "GM108M", Arch::Maxwell), (NVIDIA, 0x137D, "GM108M", Arch::Maxwell),
    (NVIDIA, 0x1380, "GM107", Arch::Maxwell), (NVIDIA, 0x1381, "GM107", Arch::Maxwell), (NVIDIA, 0x1382, "GM107", Arch::Maxwell),
    (NVIDIA, 0x1390, "GM107M", Arch::Maxwell), (NVIDIA, 0x1391, "GM107M", Arch::Maxwell), (NVIDIA, 0x1392, "GM107M", Arch::Maxwell),
    (NVIDIA, 0x1393, "GM107M", Arch::Maxwell), (NVIDIA, 0x1398, "GM107M", Arch::Maxwell), (NVIDIA, 0x1399, "GM107M", Arch::Maxwell),
    (NVIDIA, 0x139A, "GM107M", Arch::Maxwell), (NVIDIA, 0x139B, "GM107M", Arch::Maxwell), (NVIDIA, 0x139C, "GM107M", Arch::Maxwell),
    (NVIDIA, 0x139D, "GM107M", Arch::Maxwell), (NVIDIA, 0x13C2, "GM204", Arch::Maxwell), (NVIDIA, 0x13D7, "GM204M", Arch::Maxwell),
    (NVIDIA, 0x13D8, "GM204M", Arch::Maxwell), (NVIDIA, 0x13D9, "GM204M", Arch::Maxwell), (NVIDIA, 0x13DA, "GM204M", Arch::Maxwell),
    (NVIDIA, 0x1401, "GM206", Arch::Maxwell), (NVIDIA, 0x1402, "GM206", Arch::Maxwell), (NVIDIA, 0x1406, "GM206", Arch::Maxwell),
    (NVIDIA, 0x1407, "GM206", Arch::Maxwell), (NVIDIA, 0x1427, "GM206M", Arch::Maxwell), (NVIDIA, 0x1617, "GM204M", Arch::Maxwell),
    (NVIDIA, 0x1618, "GM204M", Arch::Maxwell), (NVIDIA, 0x1619, "GM204M", Arch::Maxwell), (NVIDIA, 0x161A, "GM204M", Arch::Maxwell),
    (NVIDIA, 0x1667, "GM204M", Arch::Maxwell), (NVIDIA, 0x174D, "GM108M", Arch::Maxwell), (NVIDIA, 0x174E, "GM108M", Arch::Maxwell),
    (NVIDIA, 0x179C, "GM107", Arch::Maxwell), (NVIDIA, 0x17C2, "GM200", Arch::Maxwell), (NVIDIA, 0x17C8, "GM200", Arch::Maxwell),
    // Pascal
    (NVIDIA, 0x1B00, "GP102", Arch::Pascal), (NVIDIA, 0x1B02, "GP102", Arch::Pascal), (NVIDIA, 0x1B06, "GP102", Arch::Pascal),
    (NVIDIA, 0x1B80, "GP104", Arch::Pascal), (NVIDIA, 0x1B81, "GP104", Arch::Pascal), (NVIDIA, 0x1B82, "GP104", Arch::Pascal),
    (NVIDIA, 0x1B83, "GP104", Arch::Pascal), (NVIDIA, 0x1B84, "GP104", Arch::Pascal), (NVIDIA, 0x1BA0, "GP104M", Arch::Pascal),
    (NVIDIA, 0x1BA1, "GP104M", Arch::Pascal), (NVIDIA, 0x1BA2, "GP104M", Arch::Pascal), (NVIDIA, 0x1BE0, "GP104BM", Arch::Pascal),
    (NVIDIA, 0x1BE1, "GP104BM", Arch::Pascal), (NVIDIA, 0x1C02, "GP106", Arch::Pascal), (NVIDIA, 0x1C03, "GP106", Arch::Pascal),
    (NVIDIA, 0x1C04, "GP106", Arch::Pascal), (NVIDIA, 0x1C06, "GP106", Arch::Pascal), (NVIDIA, 0x1C20, "GP106M", Arch::Pascal),
    (NVIDIA, 0x1C21, "GP106M", Arch::Pascal), (NVIDIA, 0x1C22, "GP106M", Arch::Pascal), (NVIDIA, 0x1C23, "GP106M", Arch::Pascal),
    (NVIDIA, 0x1C60, "GP106BM", Arch::Pascal), (NVIDIA, 0x1C61, "GP106BM", Arch::Pascal), (NVIDIA, 0x1C62, "GP106BM", Arch::Pascal),
    (NVIDIA, 0x1C81, "GP107", Arch::Pascal), (NVIDIA, 0x1C82, "GP107", Arch::Pascal), (NVIDIA, 0x1C83, "GP107", Arch::Pascal),
    (NVIDIA, 0x1C8C, "GP107M", Arch::Pascal), (NVIDIA, 0x1C8D, "GP107M", Arch::Pascal), (NVIDIA, 0x1C8F, "GP107M", Arch::Pascal),
    (NVIDIA, 0x1C90, "GP107M", Arch::Pascal), (NVIDIA, 0x1C91, "GP107M", Arch::Pascal), (NVIDIA, 0x1C92, "GP107M", Arch::Pascal),
    (NVIDIA, 0x1C94, "GP107M", Arch::Pascal), (NVIDIA, 0x1C96, "GP107M", Arch::Pascal), (NVIDIA, 0x1D01, "GP108", Arch::Pascal),
    (NVIDIA, 0x1D02, "GP108", Arch::Pascal), (NVIDIA, 0x1D10, "GP108M", Arch::Pascal), (NVIDIA, 0x1D11, "GP108M", Arch::Pascal),
    (NVIDIA, 0x1D12, "GP108M", Arch::Pascal), (NVIDIA, 0x1D13, "GP108M", Arch::Pascal), (NVIDIA, 0x1D16, "GP108M", Arch::Pascal),
    (NVIDIA, 0x1D52, "GP108BM", Arch::Pascal),
    // Volta
    (NVIDIA, 0x1D81, "GV100", Arch::Volta),
    // Turing
    (NVIDIA, 0x1E02, "TU102", Arch::Turing), (NVIDIA, 0x1E04, "TU102", Arch::Turing), (NVIDIA, 0x1E07, "TU102", Arch::Turing),
    (NVIDIA, 0x1E81, "TU104", Arch::Turing), (NVIDIA, 0x1E82, "TU104", Arch::Turing), (NVIDIA, 0x1E84, "TU104", Arch::Turing),
    (NVIDIA, 0x1E87, "TU104", Arch::Turing), (NVIDIA, 0x1E89, "TU104", Arch::Turing), (NVIDIA, 0x1E90, "TU104M", Arch::Turing),
    (NVIDIA, 0x1E91, "TU104M", Arch::Turing), (NVIDIA, 0x1E93, "TU104M", Arch::Turing), (NVIDIA, 0x1EC2, "TU104", Arch::Turing),
    (NVIDIA, 0x1EC7, "TU104", Arch::Turing), (NVIDIA, 0x1ED0, "TU104BM", Arch::Turing), (NVIDIA, 0x1ED1, "TU104BM", Arch::Turing),
    (NVIDIA, 0x1ED3, "TU104BM", Arch::Turing), (NVIDIA, 0x1F02, "TU106", Arch::Turing), (NVIDIA, 0x1F03, "TU106", Arch::Turing),
    (NVIDIA, 0x1F06, "TU106", Arch::Turing), (NVIDIA, 0x1F07, "TU106", Arch::Turing), (NVIDIA, 0x1F08, "TU106", Arch::Turing),
    (NVIDIA, 0x1F0A, "TU106", Arch::Turing), (NVIDIA, 0x1F10, "TU106M", Arch::Turing), (NVIDIA, 0x1F11, "TU106M", Arch::Turing),
    (NVIDIA, 0x1F12, "TU106M", Arch::Turing), (NVIDIA, 0x1F14, "TU106M", Arch::Turing), (NVIDIA, 0x1F15, "TU106M", Arch::Turing),
    (NVIDIA, 0x1F42, "TU106", Arch::Turing), (NVIDIA, 0x1F47, "TU106", Arch::Turing), (NVIDIA, 0x1F50, "TU106BM", Arch::Turing),
    (NVIDIA, 0x1F51, "TU106BM", Arch::Turing), (NVIDIA, 0x1F54, "TU106BM", Arch::Turing), (NVIDIA, 0x1F55, "TU106BM", Arch::Turing),
    (NVIDIA, 0x1F82, "TU117", Arch::Turing), (NVIDIA, 0x1F83, "TU117", Arch::Turing), (NVIDIA, 0x1F91, "TU117M", Arch::Turing),
    (NVIDIA, 0x1F95, "TU117M", Arch::Turing), (NVIDIA, 0x1F96, "TU117M", Arch::Turing), (NVIDIA, 0x1F97, "TU117M", Arch::Turing),
    (NVIDIA, 0x1F98, "TU117M", Arch::Turing), (NVIDIA, 0x1F99, "TU117M", Arch::Turing), (NVIDIA, 0x1F9C, "TU117M", Arch::Turing),
    (NVIDIA, 0x1F9D, "TU117M", Arch::Turing), (NVIDIA, 0x1F9F, "TU117M", Arch::Turing), (NVIDIA, 0x1FA0, "TU117M", Arch::Turing),
    (NVIDIA, 0x1FDD, "TU117BM", Arch::Turing), (NVIDIA, 0x2182, "TU116", Arch::Turing), (NVIDIA, 0x2184, "TU116", Arch::Turing),
    (NVIDIA, 0x2187, "TU116", Arch::Turing), (NVIDIA, 0x2188, "TU116", Arch::Turing), (NVIDIA, 0x2191, "TU116M", Arch::Turing),
    (NVIDIA, 0x2192, "TU116M", Arch::Turing), (NVIDIA, 0x21C4, "TU116", Arch::Turing), (NVIDIA, 0x21D1, "TU116BM", Arch::Turing),
    // Ampere
    (NVIDIA, 0x2420, "GA103M", Arch::Ampere), (NVIDIA, 0x2460, "GA103M", Arch::Ampere), (NVIDIA, 0x249C, "GA104M", Arch::Ampere),
    (NVIDIA, 0x249D, "GA104M", Arch::Ampere), (NVIDIA, 0x24A0, "GA104", Arch::Ampere), (NVIDIA, 0x24DC, "GA104M", Arch::Ampere),
    (NVIDIA, 0x24DD, "GA104M", Arch::Ampere), (NVIDIA, 0x24E0, "GA104M", Arch::Ampere), (NVIDIA, 0x2520, "GA106M", Arch::Ampere),
    (NVIDIA, 0x2521, "GA106M", Arch::Ampere), (NVIDIA, 0x2523, "GA106M", Arch::Ampere), (NVIDIA, 0x2560, "GA106M", Arch::Ampere),
    (NVIDIA, 0x2563, "GA106M", Arch::Ampere), (NVIDIA, 0x25A0, "GA107M", Arch::Ampere), (NVIDIA, 0x25A2, "GA107M", Arch::Ampere),
    (NVIDIA, 0x25A5, "GA107M", Arch::Ampere), (NVIDIA, 0x25A6, "GA107M", Arch::Ampere), (NVIDIA, 0x25A7, "GA107M", Arch::Ampere),
    (NVIDIA, 0x25A9, "GA107M", Arch::Ampere), (NVIDIA, 0x25AA, "GA107M", Arch::Ampere), (NVIDIA, 0x25AB, "GA107M", Arch::Ampere),
    (NVIDIA, 0x25AC, "GA107BM", Arch::Ampere), (NVIDIA, 0x25AD, "GA107", Arch::Ampere), (NVIDIA, 0x25E0, "GA107BM", Arch::Ampere),
    (NVIDIA, 0x25E2, "GA107BM", Arch::Ampere), (NVIDIA, 0x25E5, "GA107BM", Arch::Ampere), (NVIDIA, 0x25EC, "GA107BM", Arch::Ampere),
    (NVIDIA, 0x25ED, "GA107", Arch::Ampere),
    // Ada
    (NVIDIA, 0x2717, "AD103M", Arch::Ada), (NVIDIA, 0x2757, "AD103M", Arch::Ada), (NVIDIA, 0x27A0, "AD104M", Arch::Ada),
    (NVIDIA, 0x27E0, "AD104M", Arch::Ada), (NVIDIA, 0x2820, "AD106M", Arch::Ada), (NVIDIA, 0x2822, "AD106M", Arch::Ada),
    (NVIDIA, 0x2860, "AD106M", Arch::Ada), (NVIDIA, 0x28A0, "AD107M", Arch::Ada), (NVIDIA, 0x28A1, "AD107M", Arch::Ada),
    (NVIDIA, 0x28A3, "AD107M", Arch::Ada), (NVIDIA, 0x28E0, "AD107M", Arch::Ada), (NVIDIA, 0x28E1, "AD107M", Arch::Ada),
    (NVIDIA, 0x28E3, "AD107M", Arch::Ada),
    // Blackwell
    (NVIDIA, 0x2C18, "GB203M", Arch::Blackwell), (NVIDIA, 0x2C19, "GB203M", Arch::Blackwell), (NVIDIA, 0x2C58, "GB203M", Arch::Blackwell),
    (NVIDIA, 0x2C59, "GB203M", Arch::Blackwell), (NVIDIA, 0x2D18, "GB206M", Arch::Blackwell), (NVIDIA, 0x2D19, "GB206M", Arch::Blackwell),
    (NVIDIA, 0x2D58, "GB206M", Arch::Blackwell), (NVIDIA, 0x2D59, "GB206M", Arch::Blackwell), (NVIDIA, 0x2D98, "GB207M", Arch::Blackwell),
    (NVIDIA, 0x2DD8, "GB207M", Arch::Blackwell), (NVIDIA, 0x2F18, "GB205M", Arch::Blackwell), (NVIDIA, 0x2F58, "GB205M", Arch::Blackwell),
    // Intel Arc (Intel dGPU docs, kernel pciids.h, pci.ids)
    (INTEL, 0x56A0, "DG2-G10", Arch::Alchemist), (INTEL, 0x56A1, "DG2-G10", Arch::Alchemist), (INTEL, 0x56A2, "DG2-G10", Arch::Alchemist),
    (INTEL, 0x56A5, "DG2-G11", Arch::Alchemist), (INTEL, 0x56A6, "DG2-G11", Arch::Alchemist), (INTEL, 0x56BE, "DG2-G10", Arch::Alchemist),
    (INTEL, 0x56BF, "DG2-G10", Arch::Alchemist),
    // Arc laptop and Arc Pro (Intel dGPU docs list each id; G10/G11/G12 from pciids.h)
    (INTEL, 0x5690, "DG2-G10", Arch::Alchemist), (INTEL, 0x5691, "DG2-G10", Arch::Alchemist), (INTEL, 0x5692, "DG2-G10", Arch::Alchemist),
    (INTEL, 0x5693, "DG2-G11", Arch::Alchemist), (INTEL, 0x5694, "DG2-G11", Arch::Alchemist), (INTEL, 0x5696, "DG2-G12", Arch::Alchemist),
    (INTEL, 0x5697, "DG2-G12", Arch::Alchemist), (INTEL, 0x56B0, "DG2-G11", Arch::Alchemist), (INTEL, 0x56B1, "DG2-G11", Arch::Alchemist),
    (INTEL, 0x56B2, "DG2-G12", Arch::Alchemist), (INTEL, 0x56B3, "DG2-G12", Arch::Alchemist),
    (INTEL, 0xE20B, "BMG-G21", Arch::Battlemage), (INTEL, 0xE20C, "BMG-G21", Arch::Battlemage),
];

/// AMD names one product per revision of the same chip (amdgpu.ids).
#[rustfmt::skip]
const AMD_PRODUCTS: &[(u16, u8, &str)] = &[
    (0x7550, 0xC0, "Radeon RX 9070 XT"), (0x7550, 0xC3, "Radeon RX 9070"), (0x7550, 0xC2, "Radeon RX 9070 GRE"),
    (0x7590, 0xC0, "Radeon RX 9060 XT"), (0x7590, 0xC7, "Radeon RX 9060"), (0x7590, 0xCF, "Radeon RX 9050"),
];

/// Chip and architecture of `vendor:device`, if listed.
pub fn lookup(vendor: u16, device: u16) -> Option<Chip> {
    CHIPS.iter().find(|c| c.0 == vendor && c.1 == device).map(|c| Chip { codename: c.2, arch: c.3 })
}

/// Whether an AMD display adapter is built into the processor, from its PCI
/// device id: the reliable signal, since the names don't follow one pattern
/// ("AMD Radeon VII" and "Radeon R9 390" are cards, "AMD Radeon(TM) Graphics"
/// and "Radeon R7 Graphics" are not). From pci.ids: processor graphics use
/// 0x1xxx (Kaveri 1304 to Krackan 1114, Raven 15DD, Renoir 1636, Raphael 164E,
/// Phoenix 15BF, Strix 150E, Granite Ridge 13C0) and 0x96xx to 0x99xx (RS780,
/// Llano, Wrestler, Kabini, Carrizo, Stoney, Trinity); cards use 0x66xx to
/// 0x6Fxx (Southern Islands to Polaris, Vega 10/20), 0x71xx to 0x75xx (R500,
/// Fiji, Navi) and 0x94xx to 0x95xx (R600, R700). Anything else: None.
pub fn amd_integrated_by_id(device: u16) -> Option<bool> {
    match device {
        0x1100..=0x19FF | 0x9600..=0x99FF => Some(true),
        0x6600..=0x6FFF | 0x7100..=0x75FF | 0x9400..=0x95FF => Some(false),
        _ => None,
    }
}

/// The last resort, when there is no PCI id: whether an AMD adapter is
/// built-in graphics from its name. Only unambiguous names are classified.
pub fn amd_integrated_by_name(name: &str) -> Option<bool> {
    let l = name.to_ascii_lowercase();
    let words: Vec<&str> =
        l.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty() && *w != "tm").collect();
    let after = |w: &str| words.iter().position(|x| *x == w).and_then(|i| words.get(i + 1)).copied();
    let digits = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit());
    // Card names: RX with or without a space ("RX 7600", "RX7600", "RX Vega
    // 64"), Radeon Pro / FirePro / Instinct, Radeon VII, "R9 390" and "R7 250"
    // (a model number, unlike the processor's "R7 Graphics"), "HD 7970" (four
    // digits with no letter, unlike the processor's "HD 7660D" or "HD 8610G").
    let rx = words.iter().any(|w| *w == "rx" || (w.starts_with("rx") && digits(&w[2..])));
    let pro =
        words.windows(2).any(|w| w == ["radeon", "pro"]) || words.contains(&"firepro") || words.contains(&"instinct");
    let vii = words.windows(2).any(|w| w == ["radeon", "vii"]);
    let r_series = ["r9", "r7", "r5"].iter().any(|s| after(s).is_some_and(|m| m.len() == 3 && digits(m)));
    let hd = after("hd").is_some_and(|m| m.len() == 4 && digits(m));
    if rx || pro || vii || r_series || hd {
        return Some(false);
    }
    // Processor graphics: "AMD Radeon(TM) Graphics", "Radeon 780M Graphics",
    // "Radeon(TM) Vega 8 Graphics", "Radeon R7 Graphics", "Radeon HD 8610G".
    let apu_hd = after("hd").is_some_and(|m| m.len() == 5 && digits(&m[..4]) && m.ends_with(['d', 'g']));
    let vega_n = after("vega").is_some_and(|m| digits(m) && m.len() <= 2);
    if words.last() == Some(&"graphics") || apu_hd || vega_n {
        return Some(true);
    }
    None
}

/// Whether an Intel adapter name carries an Arc model number, as discrete
/// Arc graphics do: desktop cards ("A770", "B580"), laptop chips ("A370M") and
/// Arc Pro ("Pro A40/A50", "A60M"). Built-in Arc graphics ("Arc(TM) Graphics",
/// "Arc 140V GPU", "Arc 130T") have none: their number comes first.
pub fn intel_arc_model_number(name: &str) -> bool {
    name.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
        let b = w.as_bytes();
        let digits = b.iter().skip(1).take_while(|c| c.is_ascii_digit()).count();
        let rest = &b[(1 + digits).min(b.len())..];
        b.len() >= 3
            && matches!(b[0], b'a' | b'b')
            && (2..=3).contains(&digits)
            && (rest.is_empty() || rest == b"m" || rest == b"e")
    })
}

/// AMD product name from device and revision, where they differ per revision.
pub fn amd_product(device: u16, revision: u8) -> Option<&'static str> {
    AMD_PRODUCTS.iter().find(|p| p.0 == device && p.1 == revision).map(|p| p.2)
}

/// (vendor, device, revision) from a PNP id such as
/// `PCI\VEN_1002&DEV_7550&SUBSYS_...&REV_C0`. Revision is None when absent.
pub fn parse_pnp(id: &str) -> Option<(u16, u16, Option<u8>)> {
    let up = id.to_ascii_uppercase();
    let rest = up.strip_prefix(r"PCI\")?;
    let field = |key: &str, len: usize| {
        rest.split('&').find_map(|p| p.strip_prefix(key)).and_then(|v| v.get(..len)).filter(|v| v.len() == len)
    };
    let vendor = u16::from_str_radix(field("VEN_", 4)?, 16).ok()?;
    let device = u16::from_str_radix(field("DEV_", 4)?, 16).ok()?;
    let rev = field("REV_", 2).and_then(|r| u8::from_str_radix(r, 16).ok());
    Some((vendor, device, rev))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Review B L4: older AMD cards without "RX" in the name were taken for
    // built-in graphics.
    #[test]
    fn amd_built_in_graphics_and_cards_are_told_apart() {
        for (dev, want) in [
            (0x66AF, Some(false)), // Radeon VII (Vega 20)
            (0x67B1, Some(false)), // R9 390 (Hawaii)
            (0x6798, Some(false)), // HD 7970 (Tahiti)
            (0x687F, Some(false)), // RX Vega 64
            (0x6FDF, Some(false)), // RX 580 2048SP
            (0x7300, Some(false)), // R9 Fury (Fiji)
            (0x7550, Some(false)), // RX 9070 XT
            (0x9440, Some(false)), // HD 4870
            (0x164E, Some(true)),  // Raphael: Ryzen 7000 "AMD Radeon(TM) Graphics"
            (0x13C0, Some(true)),  // Granite Ridge: Ryzen 9000
            (0x1638, Some(true)),  // Cezanne: Ryzen 5000G
            (0x15D8, Some(true)),  // Picasso: "Radeon Vega 8 Graphics"
            (0x15BF, Some(true)),  // Phoenix: Radeon 780M
            (0x1586, Some(true)),  // Strix Halo: Radeon 8060S
            (0x1114, Some(true)),  // Krackan: Radeon 860M
            (0x9874, Some(true)),  // Carrizo: "Radeon R7 Graphics"
            (0x9900, Some(true)),  // Trinity: "Radeon HD 7660D"
            (0x0000, None),
            (0x7900, None),
        ] {
            assert_eq!(amd_integrated_by_id(dev), want, "{dev:04X}");
        }
        for (name, want) in [
            ("AMD Radeon VII", Some(false)),
            ("Radeon R9 390 Series", Some(false)),
            ("AMD Radeon R7 250", Some(false)),
            ("AMD Radeon HD 7900 Series", Some(false)),
            ("Radeon HD 7970", Some(false)),
            ("AMD Radeon Pro WX 7100", Some(false)),
            ("AMD Radeon (TM) Pro W7900", Some(false)),
            ("AMD FirePro W5100", Some(false)),
            ("Radeon RX7600", Some(false)),
            ("AMD Radeon RX 9070 XT", Some(false)),
            ("Radeon RX Vega 64", Some(false)),
            ("AMD Radeon(TM) Graphics", Some(true)),
            ("AMD Radeon 780M Graphics", Some(true)),
            ("AMD Radeon(TM) Vega 8 Graphics", Some(true)),
            ("Radeon Vega 3", Some(true)),
            ("AMD Radeon R7 Graphics", Some(true)),
            ("AMD Radeon HD 7660D", Some(true)),
            ("AMD Radeon HD 8610G", Some(true)),
            ("AMD Radeon(TM) 8060S Graphics", Some(true)),
            ("AMD Radeon Vega Frontier Edition", None),
            ("Radeon", None),
        ] {
            assert_eq!(amd_integrated_by_name(name), want, "{name}");
        }
    }
    #[test]
    fn the_reference_card_and_others_are_named() {
        let id = r"PCI\VEN_1002&DEV_7550&SUBSYS_24701849&REV_C0\6&1A2B3C4D&0&00000019";
        let (v, d, r) = parse_pnp(id).unwrap();
        assert_eq!((v, d, r), (AMD, 0x7550, Some(0xC0)));
        assert_eq!(lookup(v, d), Some(Chip { codename: "Navi 48", arch: Arch::Rdna4 }));
        assert_eq!(amd_product(d, r.unwrap()), Some("Radeon RX 9070 XT"));
        assert_eq!(amd_product(0x7550, 0xC3), Some("Radeon RX 9070"));
        assert_eq!(lookup(NVIDIA, 0x2684).unwrap().arch, Arch::Ada);
        assert_eq!(lookup(NVIDIA, 0x2C02).unwrap().codename, "GB203");
        assert_eq!(lookup(INTEL, 0xE20B).unwrap().arch, Arch::Battlemage);
    }

    #[test]
    fn unknown_or_malformed_ids_give_nothing() {
        assert_eq!(lookup(AMD, 0x74A1), None, "a datacenter id next to the gaming ids is not guessed");
        assert_eq!(lookup(INTEL, 0xB080), None, "Panther Lake integrated graphics, not Battlemage");
        assert_eq!(parse_pnp(r"PCI\VEN_10DE&DEV_2684"), Some((NVIDIA, 0x2684, None)));
        assert_eq!(parse_pnp(r"pci\ven_10de&dev_2684&rev_a1"), Some((NVIDIA, 0x2684, Some(0xA1))));
        for bad in ["", r"USB\VID_046D&PID_C52B", r"PCI\VEN_10D&DEV_2684", r"PCI\DEV_2684", r"PCI\VEN_XYZW&DEV_2684"] {
            assert_eq!(parse_pnp(bad), None, "{bad}");
        }
    }

    #[test]
    fn older_cards_and_laptop_chips_are_named() {
        let chip = |v, d| lookup(v, d).map(|c| (c.codename, c.arch));
        assert_eq!(chip(NVIDIA, 0x1B80), Some(("GP104", Arch::Pascal)), "GTX 1080");
        assert_eq!(chip(NVIDIA, 0x2184), Some(("TU116", Arch::Turing)), "GTX 1660");
        assert_eq!(chip(NVIDIA, 0x1E87), Some(("TU104", Arch::Turing)), "RTX 2080");
        assert_eq!(chip(NVIDIA, 0x13C2), Some(("GM204", Arch::Maxwell)), "GTX 970");
        assert_eq!(chip(NVIDIA, 0x1D81), Some(("GV100", Arch::Volta)), "TITAN V");
        assert_eq!(chip(NVIDIA, 0x28E0), Some(("AD107M", Arch::Ada)), "RTX 4060 Laptop GPU");
        assert_eq!(chip(NVIDIA, 0x2D58), Some(("GB206M", Arch::Blackwell)), "RTX 5070 Laptop GPU");
        assert_eq!(chip(AMD, 0x67DF), Some(("Ellesmere", Arch::Polaris)), "RX 580");
        assert_eq!(chip(AMD, 0x687F), Some(("Vega 10", Arch::Vega)), "RX Vega 64");
        assert_eq!(chip(AMD, 0x731F), Some(("Navi 10", Arch::Rdna1)), "RX 5700 XT");
        assert_eq!(chip(INTEL, 0x5693), Some(("DG2-G11", Arch::Alchemist)), "Arc A370M");
        // Not listed on purpose: Kepler (GTX 780, 0x1004), Vega M in Intel's
        // Kaby Lake G (0x694C), the Steam Deck's built-in graphics (0x163F).
        for (v, d) in [(NVIDIA, 0x1004), (AMD, 0x694C), (AMD, 0x163F)] {
            assert_eq!(lookup(v, d), None, "{v:04X}:{d:04X}");
        }
    }

    #[test]
    fn listed_amd_ids_are_cards_by_their_range_too() {
        // The table only lists discrete graphics; for AMD the id ranges agree.
        for c in CHIPS.iter().filter(|c| c.0 == AMD) {
            assert_eq!(amd_integrated_by_id(c.1), Some(false), "{:04X}", c.1);
        }
    }

    #[test]
    fn intel_arc_model_numbers() {
        for (name, want) in [
            ("Intel(R) Arc(TM) A770 Graphics", true),
            ("Intel(R) Arc(TM) B580 Graphics", true),
            ("Intel(R) Arc(TM) A370M Graphics", true),
            ("Intel(R) Arc(TM) Pro A40/A50 Graphics", true),
            ("Intel(R) Arc(TM) Pro A60M Graphics", true),
            ("Intel(R) Arc(TM) Graphics", false),
            ("Intel(R) Arc(TM) 140V GPU (16GB)", false),
            ("Intel(R) Arc(TM) 130T GPU", false),
            ("Intel(R) UHD Graphics 770", false),
            ("Intel(R) Iris(R) Xe Graphics", false),
        ] {
            assert_eq!(intel_arc_model_number(name), want, "{name}");
        }
    }

    #[test]
    fn every_id_is_listed_once() {
        for (i, a) in CHIPS.iter().enumerate() {
            assert!(!CHIPS[i + 1..].iter().any(|b| a.0 == b.0 && a.1 == b.1), "{:04X}:{:04X}", a.0, a.1);
        }
    }
}
