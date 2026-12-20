//! Hardware identification profile (0.8, hardware intelligence part 1).
//!
//! What Warden knows about this PC's identity, each field marked with how sure
//! it is and where it came from:
//! - **Exact**: read directly from a standard Windows interface (WMI/CIM, the
//!   registry), e.g. `Win32_BaseBoard.Product`.
//! - **Inferred**: derived from exact readings through Warden's sourced
//!   tables, e.g. the chipset from the board name, the socket from the
//!   chipset, the rated memory speed from the part number.
//! - **Unknown**: not reported, a placeholder ("To Be Filled By O.E.M."), or
//!   readings that contradict each other.
//!
//! The profile is saved in `%LOCALAPPDATA%\Warden\hardware-profile.json`. Once
//! per start (no polling, no service) the new profile is compared with the
//! saved one, and the differences that matter for recommendations (processor,
//! graphics, motherboard, BIOS, memory configuration) become a change list.
//! Driver versions, the running memory speed and the order Windows lists
//! graphics adapters in are not compared: they change without the hardware
//! changing.
//!
//! Read-only: nothing here queries hardware itself; it works on the inventory
//! (`sysinfo`) and facts (`hw`) the snapshot already reads.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::hw::HwFacts;
use crate::sysinfo::SystemInfo;

/// Profile file format.
pub const PROFILE_VERSION: u32 = 1;
const FILE: &str = "hardware-profile.json";
/// A simulated profile (test builds) never replaces the real one.
const SIMULATED_FILE: &str = "hardware-profile-simulated.json";

// ---------------------------------------------------------------------------
// Certainty and fields
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Certainty {
    /// Read directly from Windows.
    Exact,
    /// Derived from exact readings (name parsing, Warden's sourced tables).
    Inferred,
    /// Not reported, a placeholder, or contradictory.
    #[default]
    Unknown,
}

impl Certainty {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Certainty::Exact => "Exact",
            Certainty::Inferred => "Inferred",
            Certainty::Unknown => "Unknown",
        }
    }
}

/// One identified value, its certainty and its source.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Field<T> {
    pub value: Option<T>,
    pub certainty: Certainty,
    /// Where it came from ("Win32_BaseBoard.Product"), or why it is unknown.
    pub source: String,
}

impl<T> Field<T> {
    /// Read directly; `None` is Unknown ("<source>: not reported").
    fn exact(value: Option<T>, source: &str) -> Self {
        match value {
            Some(v) => Field { value: Some(v), certainty: Certainty::Exact, source: source.into() },
            None => Field::unknown(format!("{source}: not reported")),
        }
    }

    /// Derived; `None` is Unknown with `why_unknown`.
    fn inferred(value: Option<T>, source: &str, why_unknown: &str) -> Self {
        match value {
            Some(v) => Field { value: Some(v), certainty: Certainty::Inferred, source: source.into() },
            None => Field::unknown(why_unknown.to_string()),
        }
    }

    fn unknown(why: String) -> Self {
        Field { value: None, certainty: Certainty::Unknown, source: why }
    }

    pub fn get(&self) -> Option<&T> {
        match self.certainty {
            Certainty::Unknown => None,
            _ => self.value.as_ref(),
        }
    }

    pub fn is_known(&self) -> bool {
        self.get().is_some()
    }
}

impl<T: Clone> Field<T> {
    /// Keep `old` where this reading is unknown (a failed read is not a change).
    fn keep_known(&mut self, old: &Field<T>) {
        if !self.is_known() && old.is_known() {
            *self = old.clone();
        }
    }
}

// ---------------------------------------------------------------------------
// The profile
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct CpuIdent {
    /// "AMD", "Intel".
    pub vendor: Field<String>,
    pub model: Field<String>,
    pub cores: Field<u32>,
    pub threads: Field<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct GpuIdent {
    /// "AMD", "NVIDIA", "Intel".
    pub vendor: Field<String>,
    pub model: Field<String>,
    /// "1002:7550" from the PNP device id.
    pub pci_id: Field<String>,
    /// "Navi 48 (RDNA 4)" from Warden's PCI id table.
    pub chip: Field<String>,
    pub vram_bytes: Field<u64>,
    /// Built into the processor (shares system memory).
    pub integrated: Field<bool>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct SystemIdent {
    /// A prebuilt's or laptop's maker and model (Win32_ComputerSystem).
    pub maker: Field<String>,
    pub model: Field<String>,
    /// "Desktop" or "Laptop".
    pub form_factor: Field<String>,
    /// A handheld gaming PC Warden recognises ("ROG Ally X (2024)").
    pub handheld: Field<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BoardIdent {
    pub maker: Field<String>,
    pub model: Field<String>,
    /// The board brand Warden recognises ("MSI", "ASUS"), for the BIOS guide.
    pub brand: Field<String>,
    pub chipset: Field<String>,
    /// "AM5", "LGA1700".
    pub socket: Field<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BiosIdent {
    pub vendor: Field<String>,
    pub version: Field<String>,
    /// yyyy-mm-dd.
    pub date: Field<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct MemoryIdent {
    pub total_bytes: Field<u64>,
    pub modules: Field<u32>,
    /// Memory slots on the board.
    pub slots: Field<u32>,
    /// How many memory channels the modules are spread over (2 = dual channel).
    pub channels: Field<u32>,
    /// "DDR5", "DDR4".
    pub kind: Field<String>,
    pub rated_mts: Field<u32>,
    /// Not compared between starts: firmware reports it slightly differently.
    pub running_mts: Field<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct HardwareProfile {
    pub cpu: CpuIdent,
    pub gpus: Vec<GpuIdent>,
    pub system: SystemIdent,
    pub board: BoardIdent,
    pub bios: BiosIdent,
    pub memory: MemoryIdent,
    /// The simulated profile's file name (test builds only). Simulated
    /// readings never count as hardware validation.
    pub simulated: Option<String>,
}

impl HardwareProfile {
    /// Identify from the inventory and facts the snapshot read.
    pub fn identify(info: &SystemInfo, facts: &HwFacts) -> HardwareProfile {
        let placeholder = |field: &str| -> Option<String> {
            info.placeholders
                .iter()
                .find_map(|p| p.strip_prefix(field).and_then(|r| r.strip_prefix(": ")))
                .map(|raw| format!("{field} holds a placeholder (\"{raw}\")"))
        };
        // An exact firmware string, or Unknown saying it was a placeholder.
        let firmware = |value: &Option<String>, field: &str| -> Field<String> {
            match (value, placeholder(field)) {
                (Some(v), _) => Field::exact(Some(v.clone()), field),
                (None, Some(why)) => Field::unknown(why),
                (None, None) => Field::exact(None, field),
            }
        };

        let cpu = identify_cpu(info);
        let board_model = firmware(&info.board_model, "Win32_BaseBoard.Product");
        let mut board = BoardIdent {
            maker: firmware(&info.board_maker, "Win32_BaseBoard.Manufacturer"),
            brand: Field::inferred(
                info.board_maker.as_deref().and_then(crate::knowledge::board::vendor).map(|v| v.name().to_string()),
                "board maker name (knowledge/board.rs)",
                "not a board maker Warden recognises",
            ),
            chipset: match board_model.get() {
                Some(m) => Field::inferred(
                    crate::knowledge::board::chipset(m).map(str::to_string),
                    "board name (knowledge/board.rs)",
                    "the board name names no chipset Warden recognises, or two different ones",
                ),
                None => Field::unknown("the board name is unknown".into()),
            },
            socket: Field::default(),
            model: board_model,
        };
        board.socket = match board.chipset.get() {
            Some(c) => Field::inferred(
                crate::knowledge::chipset::lookup(c).map(|r| r.socket.to_string()),
                "chipset (knowledge/chipset.rs)",
                "the chipset isn't in Warden's chipset table",
            ),
            None => Field::unknown("the chipset is unknown".into()),
        };
        // A board name that contradicts the processor is not trusted.
        if let (Some(socket), Some(vendor)) = (board.socket.get().cloned(), cpu.vendor.get().cloned()) {
            let amd_socket = socket.starts_with("AM");
            if (amd_socket && vendor == "Intel") || (!amd_socket && vendor == "AMD") {
                let why = format!("the board name points to {socket}, which doesn't fit an {vendor} processor");
                board.chipset = Field::unknown(why.clone());
                board.socket = Field::unknown(why);
            }
        }

        let form_factor = match info.pc_system_type {
            Some(2) => Field::exact(Some("Laptop".to_string()), "Win32_ComputerSystem.PCSystemType"),
            Some(1 | 3) => Field::exact(Some("Desktop".to_string()), "Win32_ComputerSystem.PCSystemType"),
            _ => Field::inferred(
                facts.power.battery_present.map(|b| if b { "Laptop" } else { "Desktop" }.to_string()),
                "system battery (GetSystemPowerStatus)",
                "Windows didn't say whether this is a laptop",
            ),
        };

        HardwareProfile {
            cpu,
            gpus: info.gpus.iter().map(identify_gpu).collect(),
            system: SystemIdent {
                maker: firmware(&info.system_maker, "Win32_ComputerSystem.Manufacturer"),
                model: firmware(&info.system_model, "Win32_ComputerSystem.Model"),
                form_factor,
                handheld: Field::inferred(
                    crate::knowledge::handheld::identify(
                        info.system_maker.as_deref(),
                        info.system_model.as_deref(),
                        info.board_maker.as_deref(),
                        info.board_model.as_deref(),
                    )
                    .map(|h| h.name.to_string()),
                    "system and board names (knowledge/handheld.rs)",
                    "not a handheld Warden recognises",
                ),
            },
            board,
            bios: BiosIdent {
                vendor: firmware(&info.bios_vendor, "Win32_BIOS.Manufacturer"),
                version: firmware(&info.bios_version, "Win32_BIOS.SMBIOSBIOSVersion"),
                date: Field::exact(info.bios_date.clone(), "Win32_BIOS.ReleaseDate"),
            },
            memory: identify_memory(info),
            simulated: None,
        }
    }

    /// Nothing identifying was read (the hardware query failed).
    pub fn is_empty(&self) -> bool {
        !self.cpu.model.is_known() && !self.board.model.is_known() && self.gpus.is_empty()
    }

    /// The board as people name it: "MSI PRO B650M-A WIFI (MS-7D77)".
    pub fn board_label(&self) -> Option<String> {
        let model = self.board.model.get()?;
        let maker = self.board.brand.get().or(self.board.maker.get());
        Some(match maker {
            Some(m) => format!("{m} {model}"),
            None => model.clone(),
        })
    }

    /// "32 GB in 2 modules".
    fn memory_label(&self) -> Option<String> {
        let total = self.memory.total_bytes.get().map(|b| crate::sysinfo::fmt_gb(*b));
        let modules = self.memory.modules.get().map(|n| format!("{n} module{}", if *n == 1 { "" } else { "s" }));
        match (total, modules) {
            (Some(t), Some(m)) => Some(format!("{t} in {m}")),
            (Some(t), None) => Some(t),
            (None, Some(m)) => Some(m),
            (None, None) => None,
        }
    }

    /// This reading, with the saved values kept where this one is unknown, so
    /// a read that partly failed never makes the next start report a change.
    fn merged_with(&self, old: &HardwareProfile) -> HardwareProfile {
        let mut n = self.clone();
        n.cpu.vendor.keep_known(&old.cpu.vendor);
        n.cpu.model.keep_known(&old.cpu.model);
        n.cpu.cores.keep_known(&old.cpu.cores);
        n.cpu.threads.keep_known(&old.cpu.threads);
        if n.gpus.is_empty() {
            n.gpus = old.gpus.clone();
        }
        n.system.maker.keep_known(&old.system.maker);
        n.system.model.keep_known(&old.system.model);
        n.system.form_factor.keep_known(&old.system.form_factor);
        // The board's parts belong together: keep the saved board only when
        // this read found none at all.
        if !n.board.maker.is_known() && !n.board.model.is_known() {
            n.board = old.board.clone();
        }
        if !n.bios.version.is_known() && !n.bios.date.is_known() {
            n.bios = old.bios.clone();
        }
        if !n.memory.modules.is_known() && !n.memory.total_bytes.is_known() {
            n.memory = old.memory.clone();
        }
        n.memory.rated_mts.keep_known(&old.memory.rated_mts);
        n
    }
}

fn identify_cpu(info: &SystemInfo) -> CpuIdent {
    let vendor = match info.cpu_maker.as_deref() {
        Some("AuthenticAMD") => Field::exact(Some("AMD".to_string()), "Win32_Processor.Manufacturer"),
        Some("GenuineIntel") => Field::exact(Some("Intel".to_string()), "Win32_Processor.Manufacturer"),
        _ => Field::inferred(
            info.cpu.as_deref().and_then(|m| match crate::hw::cpu_facts(m, None, None).vendor {
                crate::hw::CpuVendor::Amd => Some("AMD".to_string()),
                crate::hw::CpuVendor::Intel => Some("Intel".to_string()),
                crate::hw::CpuVendor::Other => None,
            }),
            "processor name",
            "Windows didn't report the processor maker and the name doesn't say",
        ),
    };
    CpuIdent {
        vendor,
        model: Field::exact(info.cpu.clone(), "Win32_Processor.Name"),
        cores: Field::exact(info.cpu_cores, "Win32_Processor.NumberOfCores"),
        threads: Field::exact(info.cpu_threads, "Win32_Processor.NumberOfLogicalProcessors"),
    }
}

/// Built-in graphics, from the name: the last resort, when the PCI id says
/// nothing (discrete cards are named RX, Arc, GeForce...).
fn integrated_by_name(name: &str) -> Option<bool> {
    match crate::hw::gpu_vendor(name) {
        crate::hw::GpuVendor::Nvidia => Some(false),
        crate::hw::GpuVendor::Amd => crate::knowledge::gpu::amd_integrated_by_name(name),
        // Discrete Arc carries a model number (A770, B580, A370M); built-in Arc
        // graphics ("Intel(R) Arc(TM) Graphics", "Arc 140V GPU") don't.
        crate::hw::GpuVendor::Intel => Some(!crate::knowledge::gpu::intel_arc_model_number(name)),
        _ => None,
    }
}

fn identify_gpu(g: &crate::sysinfo::GpuInfo) -> GpuIdent {
    use crate::knowledge::gpu;
    let vendor = match g.pci.map(|p| p.0) {
        Some(gpu::AMD) => Field::exact(Some("AMD".to_string()), "PCI vendor id (Win32_VideoController.PNPDeviceID)"),
        Some(gpu::NVIDIA) => {
            Field::exact(Some("NVIDIA".to_string()), "PCI vendor id (Win32_VideoController.PNPDeviceID)")
        }
        Some(gpu::INTEL) => {
            Field::exact(Some("Intel".to_string()), "PCI vendor id (Win32_VideoController.PNPDeviceID)")
        }
        _ => Field::inferred(
            match crate::hw::gpu_vendor(&g.name) {
                crate::hw::GpuVendor::Amd => Some("AMD".to_string()),
                crate::hw::GpuVendor::Nvidia => Some("NVIDIA".to_string()),
                crate::hw::GpuVendor::Intel => Some("Intel".to_string()),
                _ => None,
            },
            "adapter name",
            "the adapter's maker isn't known",
        ),
    };
    // Most reliable first: a table hit means a discrete card (the table lists
    // only those); then AMD's device id ranges; the name only as a last resort.
    let by_id = match g.pci {
        Some((gpu::AMD, dev, _)) => gpu::amd_integrated_by_id(dev),
        _ => None,
    };
    let integrated = match (g.chip, by_id) {
        (Some(_), _) => Field::inferred(Some(false), "PCI id (knowledge/gpu.rs)", ""),
        (None, Some(v)) => {
            Field::inferred(Some(v), "PCI device id (AMD's ranges for processor graphics and cards)", "")
        }
        (None, None) => Field::inferred(integrated_by_name(&g.name), "adapter name", "can't tell from the name"),
    };
    let vram_bytes = match (integrated.get(), g.vram_bytes) {
        (Some(true), _) => Field::unknown("built-in graphics share system memory".into()),
        (_, Some(v)) => Field::exact(Some(v), "display driver key (HardwareInformation.qwMemorySize)"),
        (_, None) => Field::exact(None, "display driver key (HardwareInformation.qwMemorySize)"),
    };
    GpuIdent {
        vendor,
        model: Field::exact(Some(g.name.clone()), "Win32_VideoController.Name"),
        pci_id: Field::exact(g.pci.map(|(v, d, _)| format!("{v:04X}:{d:04X}")), "Win32_VideoController.PNPDeviceID"),
        chip: match g.chip {
            Some(c) => {
                Field::inferred(Some(format!("{} ({})", c.codename, c.arch.label())), "PCI id (knowledge/gpu.rs)", "")
            }
            None => Field::unknown("the PCI id isn't in Warden's table".into()),
        },
        vram_bytes,
        integrated,
    }
}

fn identify_memory(info: &SystemInfo) -> MemoryIdent {
    let mods = &info.memory_modules;
    let caps: Vec<u64> = mods.iter().filter_map(|m| m.capacity).collect();
    let all_sized = !mods.is_empty() && caps.len() == mods.len();
    let total_bytes = if all_sized {
        Field::exact(Some(caps.iter().sum()), "Win32_PhysicalMemory.Capacity (sum)")
    } else {
        Field::inferred(
            info.ram_total_bytes,
            "Win32_ComputerSystem.TotalPhysicalMemory (memory Windows can use)",
            "Windows didn't report the memory size",
        )
    };
    // The memory finding's rule (findings::channels_of): labels that don't
    // say it unambiguously give Unknown, never a channel count. Each memory
    // controller has its own channel A, so they count separately.
    let channels = match crate::findings::channels_of(mods) {
        Some(l) if !l.is_empty() => Field::inferred(Some(l.len() as u32), "Win32_PhysicalMemory slot labels", ""),
        _ if mods.is_empty() => Field::unknown("no memory modules were reported".into()),
        _ => Field::unknown("the slot labels don't name the channels unambiguously".into()),
    };
    let kinds: Vec<&str> =
        mods.iter().filter_map(|m| m.mem_type.and_then(crate::sysinfo::memory_type_name)).collect::<Vec<_>>();
    let kind = match kinds.first() {
        Some(k) if kinds.iter().all(|x| x == k) => {
            Field::exact(Some(k.to_string()), "Win32_PhysicalMemory.SMBIOSMemoryType")
        }
        Some(_) => Field::unknown("the modules report different memory types".into()),
        None => Field::exact(None, "Win32_PhysicalMemory.SMBIOSMemoryType"),
    };
    let rr = crate::findings::hardware::running_and_rated(mods);
    MemoryIdent {
        total_bytes,
        modules: if mods.is_empty() {
            Field::exact(None, "Win32_PhysicalMemory")
        } else {
            Field::exact(Some(mods.len() as u32), "Win32_PhysicalMemory")
        },
        slots: Field::exact(info.memory_slots, "Win32_PhysicalMemoryArray.MemoryDevices"),
        channels,
        kind,
        rated_mts: Field::inferred(
            rr.and_then(|(_, r)| r),
            "module part number or reported speed",
            "the part numbers and reported speeds don't show a rating",
        ),
        running_mts: Field::exact(rr.map(|(r, _)| r), "Win32_PhysicalMemory.ConfiguredClockSpeed"),
    }
}

// ---------------------------------------------------------------------------
// Change detection
// ---------------------------------------------------------------------------

/// What changed, so other parts (BIOS guide, catalogue) refresh only what's affected.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    Cpu,
    Gpu,
    Board,
    Bios,
    Memory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Changed,
    Added,
    Removed,
    /// Motherboard replaced.
    Replaced,
    /// BIOS: a newer release.
    Updated,
    /// BIOS: an older release.
    Downgraded,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub category: Category,
    pub kind: ChangeKind,
    /// "BIOS updated: 1.R0 (2025-03-11) to 1.S0 (2025-09-20)."
    pub summary: String,
    /// What it means for Warden's advice.
    pub meaning: &'static str,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChangeReport {
    /// No saved profile yet: this start saved one and reports nothing.
    pub first_run: bool,
    pub changes: Vec<Change>,
    /// The comparison or the save didn't happen, and why (shown nowhere
    /// prominent; changes are simply not reported).
    pub problem: Option<String>,
}

impl ChangeReport {
    /// The categories that changed (sorted, no repeats).
    pub fn categories(&self) -> Vec<Category> {
        let mut c: Vec<Category> = self.changes.iter().map(|c| c.category).collect();
        c.sort_unstable();
        c.dedup();
        c
    }

    /// Did anything in `category` change since the last start?
    #[allow(dead_code)]
    pub fn affects(&self, category: Category) -> bool {
        self.changes.iter().any(|c| c.category == category)
    }
}

const MEANING_CPU: &str =
    "Recommendations that depend on the processor (X3D, core layout, power plan) now use the new one.";
const MEANING_GPU: &str = "Graphics driver checks and graphics recommendations now use the current card.";
const MEANING_BOARD: &str = "Board replaced: BIOS guide documentation and recovery instructions now refer to the new \
                             board.";
const MEANING_BIOS_UP: &str = "A BIOS update can reset settings such as EXPO/XMP to their defaults. The BIOS guide \
                               lists what to check.";
const MEANING_BIOS_DOWN: &str = "An older BIOS can lack fixes and can reset settings such as EXPO/XMP. The BIOS \
                                 guide lists what to check.";
const MEANING_BIOS: &str = "A different BIOS can reset settings such as EXPO/XMP. The BIOS guide lists what to check.";
const MEANING_MEMORY: &str = "Memory checks (channels, rated speed, EXPO/XMP) now use the new memory configuration.";

/// Case and spacing don't count as a change.
fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

/// Both sides known and different.
fn differs(a: &Field<String>, b: &Field<String>) -> Option<(String, String)> {
    let (x, y) = (a.get()?, b.get()?);
    (norm(x) != norm(y)).then(|| (x.clone(), y.clone()))
}

/// A graphics adapter's identity: its PCI ids when known (they survive driver
/// renames), else its name.
fn gpu_key(g: &GpuIdent) -> Option<String> {
    g.pci_id.get().cloned().or_else(|| g.model.get().map(|m| norm(m)))
}

fn gpu_name(g: &GpuIdent) -> String {
    g.model.get().cloned().unwrap_or_else(|| "an unknown graphics adapter".into())
}

/// The differences between the saved profile and this one that matter.
pub fn compare(old: &HardwareProfile, new: &HardwareProfile) -> Vec<Change> {
    let mut out = Vec::new();

    if let Some((a, b)) = differs(&old.cpu.model, &new.cpu.model) {
        out.push(Change {
            category: Category::Cpu,
            kind: ChangeKind::Changed,
            summary: format!("Processor changed: {a} to {b}."),
            meaning: MEANING_CPU,
        });
    }

    // Graphics: compared as sets, so the order Windows lists them in is ignored.
    // No adapter at all on one side is a failed read, not a removal.
    let mut removed: Vec<&GpuIdent> = Vec::new();
    let mut new_gpus: &[GpuIdent] = &new.gpus;
    let mut old_gpus: &[GpuIdent] = &old.gpus;
    if new_gpus.is_empty() || old_gpus.is_empty() {
        (new_gpus, old_gpus) = (&[], &[]);
    }
    let mut remaining: Vec<(Option<String>, &GpuIdent)> = new_gpus.iter().map(|g| (gpu_key(g), g)).collect();
    for g in old_gpus {
        let key = gpu_key(g);
        match remaining.iter().position(|(k, _)| key.is_some() && *k == key) {
            Some(i) => {
                remaining.remove(i);
            }
            None if key.is_some() => removed.push(g),
            None => {}
        }
    }
    let added: Vec<&GpuIdent> = remaining.into_iter().filter(|(k, _)| k.is_some()).map(|(_, g)| g).collect();
    if removed.len() == 1 && added.len() == 1 {
        out.push(Change {
            category: Category::Gpu,
            kind: ChangeKind::Changed,
            summary: format!("Graphics card changed: {} to {}.", gpu_name(removed[0]), gpu_name(added[0])),
            meaning: MEANING_GPU,
        });
    } else {
        for g in removed {
            out.push(Change {
                category: Category::Gpu,
                kind: ChangeKind::Removed,
                summary: format!("Graphics adapter removed: {}.", gpu_name(g)),
                meaning: MEANING_GPU,
            });
        }
        for g in added {
            out.push(Change {
                category: Category::Gpu,
                kind: ChangeKind::Added,
                summary: format!("Graphics adapter added: {}.", gpu_name(g)),
                meaning: MEANING_GPU,
            });
        }
    }

    let board_changed =
        differs(&old.board.maker, &new.board.maker).is_some() || differs(&old.board.model, &new.board.model).is_some();
    if board_changed {
        let label = |p: &HardwareProfile| p.board_label().unwrap_or_else(|| "an unknown board".into());
        out.push(Change {
            category: Category::Board,
            kind: ChangeKind::Replaced,
            summary: format!("Motherboard replaced: {} to {}.", label(old), label(new)),
            meaning: MEANING_BOARD,
        });
    } else if let Some((a, b)) = differs(&old.bios.version, &new.bios.version) {
        // A new board brings its own BIOS: reported only on the same board.
        let (od, nd) = (old.bios.date.get(), new.bios.date.get());
        let order = match (od, nd) {
            (Some(x), Some(y)) if x != y => Some(x.cmp(y)),
            _ => crate::hw::cmp_versions(&a, &b).filter(|o| o.is_ne()),
        };
        let with_date = |v: &str, d: Option<&String>| match d {
            Some(d) => format!("{v} ({d})"),
            None => v.to_string(),
        };
        let (kind, verb, meaning) = match order {
            Some(std::cmp::Ordering::Less) => (ChangeKind::Updated, "BIOS updated", MEANING_BIOS_UP),
            Some(std::cmp::Ordering::Greater) => (ChangeKind::Downgraded, "Older BIOS installed", MEANING_BIOS_DOWN),
            _ => (ChangeKind::Changed, "BIOS changed", MEANING_BIOS),
        };
        out.push(Change {
            category: Category::Bios,
            kind,
            summary: format!("{verb}: {} to {}.", with_date(&a, od), with_date(&b, nd)),
            meaning,
        });
    }

    // Memory: size and module count only from the modules themselves (the
    // usable total moves with reserved graphics memory), the rated speed, the
    // memory type. The running speed is not compared.
    let mut parts = Vec::new();
    let exact_total = |p: &HardwareProfile| {
        (p.memory.total_bytes.certainty == Certainty::Exact).then(|| p.memory.total_bytes.get().copied()).flatten()
    };
    let size_changed = matches!((exact_total(old), exact_total(new)), (Some(a), Some(b)) if a != b)
        || matches!((old.memory.modules.get(), new.memory.modules.get()), (Some(a), Some(b)) if a != b);
    if size_changed {
        if let (Some(a), Some(b)) = (old.memory_label(), new.memory_label()) {
            parts.push(format!("{a} to {b}"));
        }
    }
    if let Some((a, b)) = differs(&old.memory.kind, &new.memory.kind) {
        parts.push(format!("{a} to {b}"));
    }
    if let (Some(a), Some(b)) = (old.memory.channels.get(), new.memory.channels.get()) {
        if a != b {
            let name = |n: u32| match n {
                1 => "single channel".to_string(),
                2 => "dual channel".to_string(),
                n => format!("{n} channels"),
            };
            parts.push(format!("{} to {}", name(*a), name(*b)));
        }
    }
    if let (Some(a), Some(b)) = (old.memory.rated_mts.get(), new.memory.rated_mts.get()) {
        if a != b {
            parts.push(format!("rated {a} MT/s to {b} MT/s"));
        }
    }
    if !parts.is_empty() {
        out.push(Change {
            category: Category::Memory,
            kind: ChangeKind::Changed,
            summary: format!("Memory changed: {}.", parts.join("; ")),
            meaning: MEANING_MEMORY,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// The saved profile
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    profile: HardwareProfile,
}

/// Where the profile is kept. A simulated profile has its own file.
pub fn profile_path(simulated: bool) -> PathBuf {
    crate::util::data_dir().join(if simulated { SIMULATED_FILE } else { FILE })
}

/// Compare `current` with the profile saved at `path`, then save `current`
/// (merged with the saved values it couldn't read). First run: save only.
pub fn check_at(path: &Path, current: &HardwareProfile) -> ChangeReport {
    if current.is_empty() {
        return ChangeReport {
            problem: Some("the hardware read found nothing to compare; the saved profile is kept".into()),
            ..Default::default()
        };
    }
    let mut report = ChangeReport::default();
    let to_save = match crate::safe_fs::read_user_file(path) {
        // A leading byte-order mark is accepted (read as damaged, a newer
        // Warden's file would be saved over).
        Ok(bytes) => {
            match serde_json::from_slice::<serde_json::Value>(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes)) {
                Ok(v) if v.get("version").and_then(|x| x.as_u64()).is_some_and(|x| x > PROFILE_VERSION as u64) => {
                    // Written by a newer Warden: never overwritten, not compared.
                    report.problem =
                        Some("the saved hardware profile is from a newer Warden; it is left as it is".into());
                    return report;
                }
                Ok(v) => match serde_json::from_value::<Stored>(v) {
                    Ok(s) => {
                        report.changes = compare(&s.profile, current);
                        current.merged_with(&s.profile)
                    }
                    Err(e) => {
                        report.first_run = true;
                        report.problem = Some(format!("the saved hardware profile couldn't be read ({e}); saved anew"));
                        current.clone()
                    }
                },
                Err(e) => {
                    report.first_run = true;
                    report.problem = Some(format!("the saved hardware profile couldn't be read ({e}); saved anew"));
                    current.clone()
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            report.first_run = true;
            current.clone()
        }
        Err(e) => {
            report.problem = Some(format!("the saved hardware profile couldn't be opened ({e})"));
            return report;
        }
    };
    let stored = Stored { version: PROFILE_VERSION, profile: to_save };
    let saved = serde_json::to_vec_pretty(&stored)
        .map_err(|e| e.to_string())
        .and_then(|b| crate::safe_fs::replace_file(path, &b).map_err(|e| e.to_string()));
    if let Err(e) = saved {
        report.problem = Some(format!("the hardware profile couldn't be saved ({e})"));
    }
    report
}

/// The once-per-start check: the first call in this process compares and
/// saves; later calls (Refresh) return the same report.
pub fn startup_check(current: &HardwareProfile) -> ChangeReport {
    static STARTUP: OnceLock<ChangeReport> = OnceLock::new();
    STARTUP.get_or_init(|| check_at(&profile_path(current.simulated.is_some()), current)).clone()
}

/// The identification and the start-up change report, carried by the snapshot.
#[derive(Clone, Debug, Default)]
pub struct HardwareReading {
    pub profile: HardwareProfile,
    pub changes: ChangeReport,
}

// ---------------------------------------------------------------------------
// Simulated hardware (test builds)
// ---------------------------------------------------------------------------

/// A simulated hardware profile file (`tests/fixtures/hardware/*.json`): the
/// hardware query's JSON (the shape `sysinfo::query_cim` builds), plus the few
/// readings Warden takes elsewhere. Used only by test builds
/// (`WARDEN_TEST_HARDWARE`, see `util::test_hardware`) and unit tests.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SimulatedFile {
    pub description: String,
    /// Same keys as the hardware query: cpu, gpu, cs, mem, memarr, board, bios, os.
    pub cim: serde_json::Value,
    /// (DriverDesc, HardwareInformation.qwMemorySize) display-class entries.
    pub vram: Vec<(String, u64)>,
    /// A system battery exists (GetSystemPowerStatus).
    pub battery: Option<bool>,
    /// "uefi" or "bios".
    pub firmware: Option<String>,
    pub secure_boot: Option<bool>,
    /// Staged platform readings for screenshots (test builds; see `crate::stage`).
    pub stage: Option<serde_json::Value>,
}

/// The readings a simulated profile stands in for.
pub struct Simulated {
    pub name: String,
    pub info: SystemInfo,
    pub facts: HwFacts,
    pub firmware: Option<crate::firmware::FirmwareType>,
    pub secure_boot: Option<bool>,
    pub stage: Option<serde_json::Value>,
}

/// Parse a simulated profile. Everything goes through the same parsing the
/// real hardware query uses.
pub fn simulate(name: &str, text: &str) -> Result<Simulated, String> {
    let f: SimulatedFile = serde_json::from_str(text).map_err(|e| format!("{name}: {e}"))?;
    if !f.cim.is_object() {
        return Err(format!("{name}: \"cim\" must be an object"));
    }
    let mut info = crate::sysinfo::from_cim(&f.cim, &f.vram);
    if info.arch.is_none() {
        info.arch = Some("x64".into());
    }
    let mut facts = crate::hw::from_sysinfo(&info);
    facts.power.battery_present = f.battery;
    let firmware = match f.firmware.as_deref() {
        Some("uefi") => Some(crate::firmware::FirmwareType::Uefi),
        Some("bios") => Some(crate::firmware::FirmwareType::Bios),
        _ => None,
    };
    Ok(Simulated { name: name.to_string(), info, facts, firmware, secure_boot: f.secure_boot, stage: f.stage })
}

/// Load a simulated profile from a file.
pub fn load_simulated(path: &Path) -> Result<Simulated, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "profile".into());
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    simulate(&name, &text)
}

#[cfg(test)]
mod tests;
