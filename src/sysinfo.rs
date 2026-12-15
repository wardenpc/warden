//! Read-only hardware / Windows / driver inventory. Never modifies anything.
//!
//! Sources: one PowerShell invocation running documented CIM queries (constant
//! script, JSON output), plus a few direct read-only registry / Win32 reads.
//! No per-process data is touched.

use std::io::Read;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

#[derive(Clone, Debug, Default)]
pub struct GpuInfo {
    pub name: String,
    pub driver_version: Option<String>,
    pub driver_date: Option<String>,
    pub vram_bytes: Option<u64>,
    /// Chip and architecture from the exact PCI ids, when Warden knows them.
    pub chip: Option<crate::knowledge::gpu::Chip>,
    /// (vendor, device, revision) from the PNP device id, when it is a PCI id.
    pub pci: Option<(u16, u16, Option<u8>)>,
}

#[derive(Clone, Debug, Default)]
pub struct DiskInfo {
    pub model: String,
    pub size_bytes: Option<u64>,
    /// "NVMe SSD", "SATA SSD", "HDD", ... when reliably known.
    pub media: Option<String>,
    /// MSFT_PhysicalDisk HealthStatus: 0 healthy, 1 warning, 2 unhealthy, 5 unknown.
    pub health: Option<u64>,
}

/// One memory module (Win32_PhysicalMemory). Text fields are trimmed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryModule {
    pub capacity: Option<u64>,
    /// SMBIOS memory type (26 DDR4, 34 DDR5, ...).
    pub mem_type: Option<u64>,
    pub configured_mts: Option<u32>,
    /// The speed the module reports; often its JEDEC speed, sometimes its XMP or EXPO speed.
    pub speed_mts: Option<u32>,
    pub bank_label: Option<String>,
    pub device_locator: Option<String>,
    pub part_number: Option<String>,
    /// SMBIOS form factor: 8 DIMM, 12 SODIMM.
    pub form_factor: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct DriverInfo {
    pub device: String,
    pub version: Option<String>,
    pub date: Option<String>,
    pub provider: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SystemInfo {
    pub cpu: Option<String>,
    /// Win32_Processor.Manufacturer ("AuthenticAMD", "GenuineIntel").
    pub cpu_maker: Option<String>,
    pub cpu_cores: Option<u32>,
    pub cpu_threads: Option<u32>,
    pub gpus: Vec<GpuInfo>,
    pub ram_total_bytes: Option<u64>,
    /// Configured speed in MT/s, only when reported by firmware.
    pub ram_speed_mts: Option<u32>,
    /// e.g. "2 × 16 GB DDR5 (Kingston)".
    pub ram_summary: Option<String>,
    /// Each installed module as firmware reports it (v0.6).
    pub memory_modules: Vec<MemoryModule>,
    pub board: Option<String>,
    pub bios: Option<String>,
    /// The parts of `board` and `bios`, for the BIOS guide.
    pub board_maker: Option<String>,
    pub board_model: Option<String>,
    pub bios_version: Option<String>,
    /// yyyy-mm-dd.
    pub bios_date: Option<String>,
    /// Win32_BIOS.Manufacturer ("American Megatrends International, LLC.").
    pub bios_vendor: Option<String>,
    /// Win32_ComputerSystem Manufacturer and Model (a prebuilt's or laptop's own name).
    pub system_maker: Option<String>,
    pub system_model: Option<String>,
    /// Win32_ComputerSystem.PCSystemType (1 desktop, 2 mobile, ...).
    pub pc_system_type: Option<u64>,
    /// Memory slots on the board (Win32_PhysicalMemoryArray.MemoryDevices of
    /// the system memory arrays, summed).
    pub memory_slots: Option<u32>,
    /// Firmware fields that held a placeholder ("To Be Filled By O.E.M."), as
    /// "Class.Property: text". They are treated as missing.
    pub placeholders: Vec<String>,
    pub disks: Vec<DiskInfo>,
    /// Physical network adapters with their driver versions.
    pub network_adapters: Vec<DriverInfo>,
    /// e.g. "Windows 11 Pro".
    pub os_edition: Option<String>,
    /// e.g. "24H2".
    pub os_version: Option<String>,
    /// e.g. "26100.2605".
    pub os_build: Option<String>,
    /// e.g. "x64".
    pub arch: Option<String>,
    /// Other relevant drivers (audio, chipset, ...), read-only.
    pub other_drivers: Vec<DriverInfo>,
    /// Non-fatal problems while collecting (shown as "unavailable" in the UI).
    pub errors: Vec<String>,
}

/// Blocking (may take 1–4 s). Call from a background thread.
pub fn collect() -> SystemInfo {
    let mut info = SystemInfo::default();

    // Start PowerShell first; do the fast registry / Win32 reads while it runs.
    let child = spawn_powershell(PS_SCRIPT);

    let vram_entries = read_gpu_class_entries();
    read_os_registry(&mut info);
    info.arch = native_arch();
    let mem_total = memory_total();

    let json = match child {
        Ok(child) => wait_child(child, PS_TIMEOUT),
        Err(e) => Err(e),
    };
    match json {
        Ok(text) => match serde_json::from_str::<Value>(text.trim()) {
            Ok(root) => apply_cim(&mut info, &root, &vram_entries),
            Err(e) => info.errors.push(format!("Could not parse hardware query output: {e}")),
        },
        Err(e) => info.errors.push(format!("Hardware query failed: {e}")),
    }

    if info.ram_total_bytes.is_none() {
        info.ram_total_bytes = mem_total;
    }
    if info.arch.is_none() {
        info.errors.push("Architecture unavailable".into());
    }
    info
}

// ---------------------------------------------------------------------------
// PowerShell / CIM
// ---------------------------------------------------------------------------

const PS_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_OTHER_DRIVERS: usize = 8;

/// Constant script (nothing interpolated). Each section is independent; failures
/// are reported in `err` and the rest still runs.
const PS_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try { [Console]::OutputEncoding = [Text.Encoding]::UTF8 } catch {}
function ConvertTo-WDate($d) { if ($d -is [datetime]) { $d.ToUniversalTime().ToString('yyyy-MM-dd') } }
$o = [ordered]@{ err = @() }
try { $o.cpu = @(Get-CimInstance Win32_Processor -Property Name,Manufacturer,NumberOfCores,NumberOfLogicalProcessors | Select-Object Name,Manufacturer,NumberOfCores,NumberOfLogicalProcessors) } catch { $o.err += "CPU: $($_.Exception.Message)" }
try { $o.gpu = @(Get-CimInstance Win32_VideoController -Property Name,DriverVersion,DriverDate,PNPDeviceID | Select-Object Name,DriverVersion,@{n='DriverDate';e={ConvertTo-WDate $_.DriverDate}},PNPDeviceID) } catch { $o.err += "GPU: $($_.Exception.Message)" }
try { $o.cs = Get-CimInstance Win32_ComputerSystem -Property TotalPhysicalMemory,Manufacturer,Model,PCSystemType | Select-Object TotalPhysicalMemory,Manufacturer,Model,PCSystemType } catch { $o.err += "RAM total: $($_.Exception.Message)" }
try { $o.memarr = @(Get-CimInstance Win32_PhysicalMemoryArray -Property MemoryDevices,Use | Select-Object MemoryDevices,Use) } catch { $o.err += "Memory slots: $($_.Exception.Message)" }
try { $o.mem = @(Get-CimInstance Win32_PhysicalMemory -Property Capacity,ConfiguredClockSpeed,Speed,SMBIOSMemoryType,Manufacturer,BankLabel,DeviceLocator,PartNumber,FormFactor | Select-Object Capacity,ConfiguredClockSpeed,Speed,SMBIOSMemoryType,Manufacturer,BankLabel,DeviceLocator,PartNumber,FormFactor) } catch { $o.err += "RAM modules: $($_.Exception.Message)" }
try { $o.board = Get-CimInstance Win32_BaseBoard -Property Manufacturer,Product | Select-Object Manufacturer,Product } catch { $o.err += "Motherboard: $($_.Exception.Message)" }
try { $o.bios = Get-CimInstance Win32_BIOS -Property Manufacturer,SMBIOSBIOSVersion,ReleaseDate | Select-Object Manufacturer,SMBIOSBIOSVersion,@{n='ReleaseDate';e={ConvertTo-WDate $_.ReleaseDate}} } catch { $o.err += "BIOS: $($_.Exception.Message)" }
try { $o.os = Get-CimInstance Win32_OperatingSystem -Property Caption,OSArchitecture | Select-Object Caption,OSArchitecture } catch { $o.err += "Windows edition: $($_.Exception.Message)" }
try { $o.pdisk = @(Get-CimInstance -Namespace root/Microsoft/Windows/Storage -ClassName MSFT_PhysicalDisk -Property FriendlyName,Size,MediaType,BusType,HealthStatus | Select-Object FriendlyName,Size,MediaType,BusType,HealthStatus) } catch { $o.err += "Disks (storage): $($_.Exception.Message)" }
if (-not $o.pdisk) { try { $o.ddrive = @(Get-CimInstance Win32_DiskDrive -Property Model,Size | Select-Object Model,Size) } catch { $o.err += "Disks: $($_.Exception.Message)" } }
try { $o.net = @(Get-CimInstance -Namespace root/StandardCimv2 -ClassName MSFT_NetAdapter -Filter "ConnectorPresent=TRUE" -Property InterfaceDescription,DriverVersionString,DriverDate,DriverProvider | Select-Object InterfaceDescription,DriverVersionString,DriverDate,DriverProvider) } catch { $o.err += "Network adapters: $($_.Exception.Message)" }
try { $o.drv = @(Get-CimInstance Win32_PnPSignedDriver -Filter "(DeviceClass='MEDIA' AND (DeviceID LIKE 'HDAUDIO%' OR DeviceID LIKE 'PCI%' OR DeviceID LIKE 'USB%')) OR (DeviceClass='SYSTEM' AND (Manufacturer LIKE 'Advanced Micro%' OR Manufacturer LIKE 'AMD%' OR Manufacturer LIKE 'Intel%') AND (DeviceName LIKE '%Chipset%' OR DeviceName LIKE '%PCI Express Root%' OR DeviceName LIKE '%SMBus%' OR DeviceName LIKE '%GPIO%' OR DeviceName LIKE '%PSP%' OR DeviceName LIKE '%Management Engine%' OR DeviceName LIKE '%Serial IO%' OR DeviceName LIKE '%I2C%' OR DeviceName LIKE '%V-Cache%'))" -Property DeviceName,DriverVersion,DriverDate,DriverProviderName,DeviceClass | Select-Object DeviceName,DriverVersion,@{n='DriverDate';e={ConvertTo-WDate $_.DriverDate}},DriverProviderName,DeviceClass) } catch { $o.err += "Drivers: $($_.Exception.Message)" }
$o | ConvertTo-Json -Depth 4 -Compress
"#;

fn spawn_powershell(script: &str) -> Result<std::process::Child, String> {
    // -EncodedCommand (Base64 of UTF-16LE) sidesteps all command-line quoting issues.
    let script = format!("{}{script}", crate::util::powershell_prelude());
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let encoded = base64_encode(&utf16);
    crate::util::tool_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand"])
        .arg(encoded)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("powershell.exe: {e}"))
}

/// Waits for our own child with a timeout (kills it if it hangs, e.g. a stuck WMI provider).
fn wait_child(mut child: std::process::Child, timeout: Duration) -> Result<String, String> {
    let mut stdout = child.stdout.take().ok_or("no stdout pipe")?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(format!("timed out after {} s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("wait failed: {e}")),
        }
    }
    let bytes = reader.join().map_err(|_| "reader thread panicked".to_string())?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if text.trim().is_empty() {
        return Err("no output".into());
    }
    Ok(text)
}

fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

// ---- tolerant deserialization helpers ----

/// Accepts a number or a numeric string; anything else -> None.
fn de_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    Ok(value_u64(&Value::deserialize(d)?))
}

/// Accepts any scalar as text; null / empty -> None.
fn de_str<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(value_str(&Value::deserialize(d)?))
}

fn value_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n
            .as_u64()
            .or_else(|| n.as_i64().filter(|i| *i >= 0).map(|i| i as u64))
            .or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn value_str(v: &Value) -> Option<String> {
    let s = match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => return None,
    };
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// A CIM section may be missing, null, a single object, or an array.
fn many<T: DeserializeOwned>(root: &Value, key: &str, errors: &mut Vec<String>) -> Vec<T> {
    let items: Vec<&Value> = match root.get(key) {
        None | Some(Value::Null) => return Vec::new(),
        Some(Value::Array(a)) => a.iter().collect(),
        Some(v) => vec![v],
    };
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        if it.is_null() {
            continue;
        }
        match T::deserialize(it) {
            Ok(t) => out.push(t),
            Err(e) => errors.push(format!("{key}: unexpected data ({e})")),
        }
    }
    out
}

fn one<T: DeserializeOwned>(root: &Value, key: &str, errors: &mut Vec<String>) -> Option<T> {
    many(root, key, errors).into_iter().next()
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawCpu {
    #[serde(deserialize_with = "de_str")]
    name: Option<String>,
    #[serde(deserialize_with = "de_str")]
    manufacturer: Option<String>,
    #[serde(deserialize_with = "de_u64")]
    number_of_cores: Option<u64>,
    #[serde(deserialize_with = "de_u64")]
    number_of_logical_processors: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawGpu {
    #[serde(deserialize_with = "de_str")]
    name: Option<String>,
    #[serde(deserialize_with = "de_str")]
    driver_version: Option<String>,
    #[serde(deserialize_with = "de_str")]
    driver_date: Option<String>,
    #[serde(rename = "PNPDeviceID", deserialize_with = "de_str")]
    pnp_device_id: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawCs {
    #[serde(deserialize_with = "de_u64")]
    total_physical_memory: Option<u64>,
    #[serde(deserialize_with = "de_str")]
    manufacturer: Option<String>,
    #[serde(deserialize_with = "de_str")]
    model: Option<String>,
    #[serde(rename = "PCSystemType", deserialize_with = "de_u64")]
    pc_system_type: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawMemArray {
    #[serde(deserialize_with = "de_u64")]
    memory_devices: Option<u64>,
    /// 3 = system memory (others: video, flash, ...).
    #[serde(rename = "Use", deserialize_with = "de_u64")]
    usage: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawMem {
    #[serde(deserialize_with = "de_u64")]
    capacity: Option<u64>,
    #[serde(deserialize_with = "de_u64")]
    configured_clock_speed: Option<u64>,
    #[serde(deserialize_with = "de_u64")]
    speed: Option<u64>,
    #[serde(rename = "SMBIOSMemoryType", deserialize_with = "de_u64")]
    smbios_memory_type: Option<u64>,
    #[serde(deserialize_with = "de_str")]
    manufacturer: Option<String>,
    #[serde(deserialize_with = "de_str")]
    bank_label: Option<String>,
    #[serde(deserialize_with = "de_str")]
    device_locator: Option<String>,
    #[serde(deserialize_with = "de_str")]
    part_number: Option<String>,
    #[serde(deserialize_with = "de_u64")]
    form_factor: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawBoard {
    #[serde(deserialize_with = "de_str")]
    manufacturer: Option<String>,
    #[serde(deserialize_with = "de_str")]
    product: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawBios {
    #[serde(deserialize_with = "de_str")]
    manufacturer: Option<String>,
    #[serde(rename = "SMBIOSBIOSVersion", deserialize_with = "de_str")]
    smbios_bios_version: Option<String>,
    #[serde(deserialize_with = "de_str")]
    release_date: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawOs {
    #[serde(deserialize_with = "de_str")]
    caption: Option<String>,
    #[serde(rename = "OSArchitecture", deserialize_with = "de_str")]
    os_architecture: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawPhysicalDisk {
    #[serde(deserialize_with = "de_str")]
    friendly_name: Option<String>,
    #[serde(deserialize_with = "de_u64")]
    size: Option<u64>,
    /// Numeric (MSFT_PhysicalDisk) or text (Get-PhysicalDisk); kept raw.
    media_type: Value,
    bus_type: Value,
    #[serde(deserialize_with = "de_u64")]
    health_status: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawDiskDrive {
    #[serde(deserialize_with = "de_str")]
    model: Option<String>,
    #[serde(deserialize_with = "de_u64")]
    size: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawNet {
    #[serde(deserialize_with = "de_str")]
    interface_description: Option<String>,
    #[serde(deserialize_with = "de_str")]
    driver_version_string: Option<String>,
    #[serde(deserialize_with = "de_str")]
    driver_date: Option<String>,
    #[serde(deserialize_with = "de_str")]
    driver_provider: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct RawDriver {
    #[serde(deserialize_with = "de_str")]
    device_name: Option<String>,
    #[serde(deserialize_with = "de_str")]
    driver_version: Option<String>,
    #[serde(deserialize_with = "de_str")]
    driver_date: Option<String>,
    #[serde(deserialize_with = "de_str")]
    driver_provider_name: Option<String>,
    #[serde(deserialize_with = "de_str")]
    device_class: Option<String>,
}

/// Fill `info` from the parsed PowerShell JSON. Pure apart from the given registry entries.
fn apply_cim(info: &mut SystemInfo, root: &Value, vram: &[(String, u64)]) {
    let errs = &mut info.errors;
    if let Some(Value::Array(a)) = root.get("err") {
        errs.extend(a.iter().filter_map(value_str));
    } else if let Some(s) = root.get("err").and_then(value_str) {
        errs.push(s);
    }

    // CPU (sum across sockets)
    let cpus: Vec<RawCpu> = many(root, "cpu", errs);
    info.cpu = cpus.iter().find_map(|c| c.name.as_deref().map(collapse_ws));
    info.cpu_maker = cpus.iter().find_map(|c| c.manufacturer.as_deref().map(collapse_ws)).filter(|s| !s.is_empty());
    let sum = |f: fn(&RawCpu) -> Option<u64>| -> Option<u32> {
        let vals: Vec<u64> = cpus.iter().filter_map(f).collect();
        (!vals.is_empty()).then(|| vals.iter().sum::<u64>().min(u32::MAX as u64) as u32)
    };
    info.cpu_cores = sum(|c| c.number_of_cores);
    info.cpu_threads = sum(|c| c.number_of_logical_processors);
    if info.cpu.is_none() {
        errs.push("CPU name unavailable".into());
    }

    // GPU
    let gpus: Vec<RawGpu> = many(root, "gpu", errs);
    let mut seen: Vec<String> = Vec::new();
    for g in gpus {
        let Some(name) = g.name.as_deref().map(collapse_ws) else { continue };
        if is_virtual_gpu(&name, g.pnp_device_id.as_deref()) {
            continue;
        }
        let occurrence = seen.iter().filter(|n| n.eq_ignore_ascii_case(&name)).count();
        seen.push(name.clone());
        let ids = g.pnp_device_id.as_deref().and_then(crate::knowledge::gpu::parse_pnp);
        info.gpus.push(GpuInfo {
            vram_bytes: select_vram(&name, occurrence, vram),
            chip: ids.and_then(|(v, d, _)| crate::knowledge::gpu::lookup(v, d)),
            pci: ids,
            driver_version: g.driver_version,
            driver_date: g.driver_date,
            name,
        });
    }
    if info.gpus.is_empty() {
        errs.push("No GPU found".into());
    }

    // RAM
    let mut placeholders = Vec::new();
    if let Some(cs) = one::<RawCs>(root, "cs", errs) {
        info.ram_total_bytes = cs.total_physical_memory.filter(|v| *v > 0);
        info.system_maker = checked(&cs.manufacturer, "Win32_ComputerSystem.Manufacturer", &mut placeholders);
        info.system_model = checked(&cs.model, "Win32_ComputerSystem.Model", &mut placeholders);
        info.pc_system_type = cs.pc_system_type;
    }
    let arrays: Vec<RawMemArray> = many(root, "memarr", errs);
    let slots: u64 = arrays.iter().filter(|a| a.usage.is_none_or(|u| u == 3)).filter_map(|a| a.memory_devices).sum();
    info.memory_slots = (slots > 0).then(|| slots.min(u32::MAX as u64) as u32);
    let mods: Vec<RawMem> = many(root, "mem", errs);
    info.ram_speed_mts = mods
        .iter()
        .filter_map(|m| m.configured_clock_speed.filter(|v| *v > 0).or(m.speed.filter(|v| *v > 0)))
        .max()
        .map(|v| v.min(u32::MAX as u64) as u32);
    let modules: Vec<RamModule> = mods
        .iter()
        .filter_map(|m| {
            Some(RamModule {
                capacity: m.capacity.filter(|c| *c > 0)?,
                mem_type: m.smbios_memory_type,
                manufacturer: m.manufacturer.clone(),
            })
        })
        .collect();
    info.ram_summary = ram_summary(&modules);
    let text = |s: &Option<String>| s.as_deref().map(collapse_ws).filter(|s| !s.is_empty());
    let mts = |v: Option<u64>| v.filter(|v| *v > 0).map(|v| v.min(u32::MAX as u64) as u32);
    info.memory_modules = mods
        .iter()
        .map(|m| MemoryModule {
            capacity: m.capacity.filter(|c| *c > 0),
            mem_type: m.smbios_memory_type,
            configured_mts: mts(m.configured_clock_speed),
            speed_mts: mts(m.speed),
            bank_label: text(&m.bank_label),
            device_locator: text(&m.device_locator),
            part_number: text(&m.part_number),
            form_factor: m.form_factor,
        })
        .collect();

    // Board / BIOS
    if let Some(b) = one::<RawBoard>(root, "board", errs) {
        info.board_maker = checked(&b.manufacturer, "Win32_BaseBoard.Manufacturer", &mut placeholders);
        info.board_model = checked(&b.product, "Win32_BaseBoard.Product", &mut placeholders);
        info.board = join_parts(&[meaningful(b.manufacturer), meaningful(b.product)]);
    }
    if let Some(b) = one::<RawBios>(root, "bios", errs) {
        info.bios_version = checked(&b.smbios_bios_version, "Win32_BIOS.SMBIOSBIOSVersion", &mut placeholders);
        info.bios_vendor = checked(&b.manufacturer, "Win32_BIOS.Manufacturer", &mut placeholders);
        info.bios_date = b.release_date.clone();
        let base = join_parts(&[meaningful(b.manufacturer), meaningful(b.smbios_bios_version)]);
        info.bios = match (base, b.release_date) {
            (Some(s), Some(d)) => Some(format!("{s} ({d})")),
            (s, _) => s,
        };
    }

    info.placeholders = placeholders;

    // Windows edition / arch fallback
    if let Some(os) = one::<RawOs>(root, "os", errs) {
        info.os_edition = os.caption.map(|c| strip_microsoft(&c));
        if info.arch.is_none() {
            info.arch = os.os_architecture.as_deref().and_then(arch_from_text);
        }
    }

    // Disks
    let pdisks: Vec<RawPhysicalDisk> = many(root, "pdisk", errs);
    for d in pdisks {
        info.disks.push(DiskInfo {
            model: d.friendly_name.unwrap_or_else(|| "Unknown disk".into()),
            size_bytes: d.size.filter(|s| *s > 0),
            media: disk_media(&d.media_type, &d.bus_type),
            health: d.health_status,
        });
    }
    if info.disks.is_empty() {
        let drives: Vec<RawDiskDrive> = many(root, "ddrive", errs);
        for d in drives {
            info.disks.push(DiskInfo {
                model: d.model.unwrap_or_else(|| "Unknown disk".into()),
                size_bytes: d.size.filter(|s| *s > 0),
                media: None,
                health: None,
            });
        }
    }

    // Network adapters
    let nets: Vec<RawNet> = many(root, "net", errs);
    for n in nets {
        let Some(device) = n.interface_description else { continue };
        info.network_adapters.push(DriverInfo {
            device,
            version: n.driver_version_string,
            date: n.driver_date,
            provider: n.driver_provider,
        });
    }

    // Other drivers (audio + chipset)
    let drv: Vec<RawDriver> = many(root, "drv", errs);
    info.other_drivers = select_other_drivers(drv);
}

fn select_other_drivers(drv: Vec<RawDriver>) -> Vec<DriverInfo> {
    // Rank: vendor audio drivers, then chipset, then generic (Microsoft) audio.
    let mut ranked: Vec<(u8, DriverInfo)> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    for d in drv {
        let Some(name) = d.device_name.as_deref().map(collapse_ws) else { continue };
        let key = format!("{}|{}", dedupe_name(&name), d.driver_version.as_deref().unwrap_or(""));
        if keys.contains(&key) {
            continue;
        }
        keys.push(key);
        let is_media = d.device_class.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("MEDIA"));
        let ms = d.driver_provider_name.as_deref().is_some_and(|p| p.trim().eq_ignore_ascii_case("Microsoft"));
        let rank = match (is_media, ms) {
            (true, false) => 0,
            (false, _) => 1,
            (true, true) => 2,
        };
        ranked.push((
            rank,
            DriverInfo {
                device: name,
                version: d.driver_version,
                date: d.driver_date,
                provider: d.driver_provider_name.map(|p| p.trim().to_string()),
            },
        ));
    }
    ranked.sort_by_key(|(r, _)| *r); // stable
    ranked.into_iter().take(MAX_OTHER_DRIVERS).map(|(_, d)| d).collect()
}

/// "Intel(R) PCI Express Root Port #3 - 7AB8" -> "intel(r) pci express root port"
fn dedupe_name(name: &str) -> String {
    let mut s = name;
    if let Some(i) = s.find(" - ") {
        s = &s[..i];
    }
    if let Some(i) = s.find(" #") {
        s = &s[..i];
    }
    s.trim().to_ascii_lowercase()
}

fn is_virtual_gpu(name: &str, pnp: Option<&str>) -> bool {
    let n = name.to_ascii_lowercase();
    if n.contains("microsoft basic display")
        || n.contains("microsoft basic render")
        || n.contains("remote display")
        || n.contains("remotefx")
        || n.contains("hyper-v")
        || n.contains("virtual display")
    {
        return true;
    }
    pnp.map(|p| p.to_ascii_uppercase()).is_some_and(|p| p.starts_with("ROOT\\") || p.starts_with("SWD\\"))
}

/// Pick the 64-bit VRAM size for the `occurrence`-th GPU named `name`.
/// Entries are (DriverDesc, HardwareInformation.qwMemorySize) from the display class key.
fn select_vram(name: &str, occurrence: usize, entries: &[(String, u64)]) -> Option<u64> {
    let matches: Vec<u64> = entries
        .iter()
        .filter(|(desc, size)| *size > 0 && collapse_ws(desc).eq_ignore_ascii_case(name.trim()))
        .map(|(_, s)| *s)
        .collect();
    matches.get(occurrence).or(matches.first()).copied()
}

struct RamModule {
    capacity: u64,
    mem_type: Option<u64>,
    manufacturer: Option<String>,
}

pub(crate) fn memory_type_name(smbios: u64) -> Option<&'static str> {
    Some(match smbios {
        18 => "DDR",
        19 => "DDR2",
        24 => "DDR3",
        26 => "DDR4",
        29 => "LPDDR3",
        30 => "LPDDR4",
        34 => "DDR5",
        35 => "LPDDR5",
        _ => return None,
    })
}

/// Turns a SMBIOS manufacturer string into a vendor name, or None if it is junk.
fn ram_vendor(raw: &str) -> Option<String> {
    let s = raw.trim();
    let lower = s.to_ascii_lowercase();
    if s.is_empty()
        || ["unknown", "undefined", "not specified", "none", "n/a"].contains(&lower.as_str())
        || lower.starts_with("manufacturer")
    {
        return None;
    }
    let hex: String = s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_uppercase();
    if !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        // JEDEC IDs as raw hex (common on some boards).
        const JEDEC: &[(&str, &str)] = &[
            ("80CE", "Samsung"),
            ("CE00", "Samsung"),
            ("80AD", "SK hynix"),
            ("AD00", "SK hynix"),
            ("802C", "Micron"),
            ("2C00", "Micron"),
            ("859B", "Crucial"),
            ("0198", "Kingston"),
            ("9801", "Kingston"),
            ("029E", "Corsair"),
            ("9E02", "Corsair"),
            ("04CD", "G.Skill"),
            ("CD04", "G.Skill"),
        ];
        return JEDEC.iter().find(|(id, _)| hex.starts_with(id)).map(|(_, n)| n.to_string());
    }
    Some(s.to_string())
}

pub(crate) fn fmt_gb(bytes: u64) -> String {
    let gb = bytes as f64 / (1u64 << 30) as f64;
    if (gb - gb.round()).abs() < 0.05 {
        format!("{} GB", gb.round() as u64)
    } else {
        format!("{gb:.1} GB")
    }
}

/// "2 × 16 GB DDR5 (Kingston)", "16 GB + 8 GB DDR4", "16 GB DDR5".
fn ram_summary(mods: &[RamModule]) -> Option<String> {
    if mods.is_empty() {
        return None;
    }
    let mut caps: Vec<u64> = mods.iter().map(|m| m.capacity).collect();
    caps.sort_unstable_by(|a, b| b.cmp(a));
    let mut groups: Vec<(u64, usize)> = Vec::new();
    for c in caps {
        match groups.last_mut() {
            Some((gc, n)) if *gc == c => *n += 1,
            _ => groups.push((c, 1)),
        }
    }
    let mut s = groups
        .iter()
        .map(|(c, n)| if *n > 1 { format!("{n} × {}", fmt_gb(*c)) } else { fmt_gb(*c) })
        .collect::<Vec<_>>()
        .join(" + ");
    let types: Vec<Option<&str>> = mods.iter().map(|m| m.mem_type.and_then(memory_type_name)).collect();
    if let Some(Some(t)) = types.first() {
        if types.iter().all(|x| x == &Some(*t)) {
            s.push(' ');
            s.push_str(t);
        }
    }
    let vendors: Vec<Option<String>> = mods.iter().map(|m| m.manufacturer.as_deref().and_then(ram_vendor)).collect();
    if let Some(Some(v)) = vendors.first() {
        if vendors.iter().all(|x| x.as_deref() == Some(v.as_str())) {
            s.push_str(&format!(" ({v})"));
        }
    }
    Some(s)
}

/// MSFT_PhysicalDisk MediaType/BusType (numeric) or Get-PhysicalDisk text -> label.
fn disk_media(media: &Value, bus: &Value) -> Option<String> {
    let media = match value_u64(media) {
        Some(3) => "HDD",
        Some(4) => "SSD",
        Some(5) => "SCM",
        Some(_) => "",
        None => match value_str(media).as_deref() {
            Some(m) if m.eq_ignore_ascii_case("HDD") => "HDD",
            Some(m) if m.eq_ignore_ascii_case("SSD") => "SSD",
            Some(m) if m.eq_ignore_ascii_case("SCM") => "SCM",
            _ => "",
        },
    };
    let bus = match value_u64(bus) {
        Some(17) => "NVMe",
        Some(11) => "SATA",
        Some(3) => "ATA",
        Some(7) => "USB",
        Some(10) => "SAS",
        Some(8) => "RAID",
        Some(12) | Some(13) => "SD",
        Some(_) => "",
        None => match value_str(bus) {
            Some(b) => match b.to_ascii_uppercase().as_str() {
                "NVME" => "NVMe",
                "SATA" => "SATA",
                "ATA" => "ATA",
                "USB" => "USB",
                "SAS" => "SAS",
                "RAID" => "RAID",
                "SD" | "MMC" => "SD",
                _ => "",
            },
            None => "",
        },
    };
    let label = match (bus, media) {
        ("NVMe", _) => "NVMe SSD".to_string(),
        ("SATA" | "ATA", "SSD") => "SATA SSD".to_string(),
        ("SATA" | "ATA", "HDD") => "HDD".to_string(),
        ("USB", "") => "USB drive".to_string(),
        ("USB", m) => format!("USB {m}"),
        ("SD", _) => "SD card".to_string(),
        ("", "") => return None,
        (b, "") => b.to_string(),
        (_, m) => m.to_string(),
    };
    Some(label)
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// [`meaningful`], noting a placeholder the firmware reported in `found`.
fn checked(s: &Option<String>, field: &str, found: &mut Vec<String>) -> Option<String> {
    let v = meaningful(s.clone());
    if v.is_none() {
        if let Some(raw) = s.as_deref().map(collapse_ws).filter(|r| !r.is_empty()) {
            found.push(format!("{field}: {raw}"));
        }
    }
    v
}

/// Inventory from the hardware query's JSON (the shape `collect` gets from
/// PowerShell) and the display-class VRAM entries. Pure: simulated hardware
/// profiles in test builds and unit tests go through the same parsing.
pub(crate) fn from_cim(root: &Value, vram: &[(String, u64)]) -> SystemInfo {
    let mut info = SystemInfo::default();
    apply_cim(&mut info, root, vram);
    info
}

/// Drop OEM placeholder strings.
fn meaningful(s: Option<String>) -> Option<String> {
    let s = collapse_ws(&s?);
    let l = s.to_ascii_lowercase();
    const JUNK: &[&str] = &[
        "",
        "to be filled by o.e.m.",
        "default string",
        "not applicable",
        "not specified",
        "system manufacturer",
        "system product name",
        "system version",
        "base board manufacturer",
        "base board product name",
        "type2 - board vendor name1",
        "type2 - board product name1",
        "o.e.m.",
        "oem",
        "not available",
        "default",
        "x.x",
        "123456789",
        "unknown",
        "none",
        "n/a",
        "0",
    ];
    (!JUNK.contains(&l.as_str())).then_some(s)
}

fn join_parts(parts: &[Option<String>]) -> Option<String> {
    let v: Vec<&str> = parts.iter().flatten().map(|s| s.as_str()).collect();
    (!v.is_empty()).then(|| v.join(" "))
}

fn strip_microsoft(s: &str) -> String {
    let s = collapse_ws(s);
    s.strip_prefix("Microsoft ").map(str::to_string).unwrap_or(s)
}

fn arch_from_text(s: &str) -> Option<String> {
    let u = s.to_ascii_uppercase();
    if u.contains("ARM") {
        Some("ARM64".into())
    } else if u.contains("64") {
        Some("x64".into())
    } else if u.contains("32") {
        Some("x86".into())
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Direct read-only system reads
// ---------------------------------------------------------------------------

const GPU_CLASS_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

/// (DriverDesc, 64-bit VRAM bytes) for each display adapter instance (read-only).
fn read_gpu_class_entries() -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(class) = hklm.open_subkey_with_flags(GPU_CLASS_KEY, KEY_READ) else { return out };
    for sub in class.enum_keys().flatten() {
        if !sub.chars().all(|c| c.is_ascii_digit()) {
            continue; // "Configuration", "Properties"
        }
        let Ok(k) = class.open_subkey_with_flags(&sub, KEY_READ) else { continue };
        let Ok(desc) = k.get_value::<String, _>("DriverDesc") else { continue };
        let Ok(raw) = k.get_raw_value("HardwareInformation.qwMemorySize") else { continue };
        let size = match raw.bytes.len() {
            n if n >= 8 => u64::from_le_bytes(raw.bytes[..8].try_into().unwrap_or([0; 8])),
            4 => u32::from_le_bytes(raw.bytes[..4].try_into().unwrap_or([0; 4])) as u64,
            _ => 0,
        };
        if size > 0 {
            out.push((desc, size));
        }
    }
    out
}

fn read_os_registry(info: &mut SystemInfo) {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(k) = hklm.open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", KEY_READ) else {
        info.errors.push("Windows version unavailable (registry)".into());
        return;
    };
    info.os_version = k
        .get_value::<String, _>("DisplayVersion")
        .or_else(|_| k.get_value::<String, _>("ReleaseId"))
        .ok()
        .filter(|s| !s.trim().is_empty());
    let build = k.get_value::<String, _>("CurrentBuild").ok().filter(|s| !s.trim().is_empty());
    let ubr = k.get_value::<u32, _>("UBR").ok();
    info.os_build = match (build, ubr) {
        (Some(b), Some(u)) => Some(format!("{}.{u}", b.trim())),
        (Some(b), None) => Some(b.trim().to_string()),
        _ => None,
    };
}

fn native_arch() -> Option<String> {
    use windows_sys::Win32::System::SystemInformation::{GetNativeSystemInfo, SYSTEM_INFO};
    let mut si: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    unsafe { GetNativeSystemInfo(&mut si) };
    let arch = unsafe { si.Anonymous.Anonymous.wProcessorArchitecture };
    match arch {
        9 => Some("x64".into()),
        12 => Some("ARM64".into()),
        0 => Some("x86".into()),
        _ => None,
    }
}

fn memory_total() -> Option<u64> {
    crate::monitor::ResourceMonitor::memory_now().map(|(t, _)| t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn memory_type_mapping() {
        assert_eq!(memory_type_name(26), Some("DDR4"));
        assert_eq!(memory_type_name(34), Some("DDR5"));
        assert_eq!(memory_type_name(24), Some("DDR3"));
        assert_eq!(memory_type_name(0), None);
        assert_eq!(memory_type_name(2), None);
    }

    fn m(cap_gb: u64, t: Option<u64>, man: Option<&str>) -> RamModule {
        RamModule { capacity: cap_gb << 30, mem_type: t, manufacturer: man.map(str::to_string) }
    }

    #[test]
    fn ram_summary_formats() {
        assert_eq!(
            ram_summary(&[m(16, Some(34), Some("Kingston")), m(16, Some(34), Some("Kingston"))]).as_deref(),
            Some("2 × 16 GB DDR5 (Kingston)")
        );
        assert_eq!(
            ram_summary(&[m(16, Some(34), Some("Unknown")), m(16, Some(34), Some("Unknown"))]).as_deref(),
            Some("2 × 16 GB DDR5")
        );
        assert_eq!(ram_summary(&[m(8, Some(26), None), m(16, Some(26), None)]).as_deref(), Some("16 GB + 8 GB DDR4"));
        assert_eq!(ram_summary(&[m(16, Some(0), None)]).as_deref(), Some("16 GB"));
        assert_eq!(
            ram_summary(&[m(8, Some(26), Some("80AD000080AD")), m(8, Some(26), Some("80AD000080AD"))]).as_deref(),
            Some("2 × 8 GB DDR4 (SK hynix)")
        );
        assert_eq!(ram_summary(&[]), None);
    }

    #[test]
    fn ram_vendor_filters_junk() {
        assert_eq!(ram_vendor("Unknown"), None);
        assert_eq!(ram_vendor("Manufacturer00"), None);
        assert_eq!(ram_vendor("0000"), None);
        assert_eq!(ram_vendor("Kingston").as_deref(), Some("Kingston"));
        assert_eq!(ram_vendor("04CD").as_deref(), Some("G.Skill"));
    }

    #[test]
    fn vram_selection() {
        let e = vec![
            ("AMD Radeon RX 9070 XT".to_string(), 17_095_983_104u64),
            ("AMD Radeon(TM) Graphics".to_string(), 536_870_912),
            ("NVIDIA GeForce RTX 4090".to_string(), 24 << 30),
            ("NVIDIA GeForce RTX 4090".to_string(), 25 << 30),
        ];
        assert_eq!(select_vram("AMD Radeon RX 9070 XT", 0, &e), Some(17_095_983_104));
        assert_eq!(select_vram("amd radeon rx 9070 xt ", 0, &e), Some(17_095_983_104));
        assert_eq!(select_vram("NVIDIA GeForce RTX 4090", 1, &e), Some(25 << 30));
        assert_eq!(select_vram("NVIDIA GeForce RTX 4090", 5, &e), Some(24 << 30));
        // Unknown GPU: no guess (never the capped 32-bit AdapterRAM).
        assert_eq!(select_vram("Intel(R) Arc(TM) A770", 0, &e), None);
        assert_eq!(select_vram("X", 0, &[("X".into(), 0)]), None);
    }

    #[test]
    fn disk_media_labels() {
        use serde_json::json;
        assert_eq!(disk_media(&json!(4), &json!(17)).as_deref(), Some("NVMe SSD"));
        assert_eq!(disk_media(&json!(4), &json!(11)).as_deref(), Some("SATA SSD"));
        assert_eq!(disk_media(&json!(3), &json!(11)).as_deref(), Some("HDD"));
        assert_eq!(disk_media(&json!("SSD"), &json!("NVMe")).as_deref(), Some("NVMe SSD"));
        assert_eq!(disk_media(&json!(0), &json!(7)).as_deref(), Some("USB drive"));
        assert_eq!(disk_media(&json!(0), &json!(0)), None);
        assert_eq!(disk_media(&Value::Null, &Value::Null), None);
    }

    #[test]
    fn parses_cim_arrays_singles_and_nulls() {
        // Shapes as produced by ConvertTo-Json: arrays, a single object where an array
        // is expected, nulls, numbers-as-strings, and a missing section.
        let json = r#"{
            "err": ["Drivers: Access denied"],
            "cpu": {"Name":"AMD Ryzen 7 9800X3D 8-Core Processor           ","NumberOfCores":8,"NumberOfLogicalProcessors":16},
            "gpu": [
                {"Name":"AMD Radeon RX 9070 XT","DriverVersion":"32.0.31035.1003","DriverDate":"2026-07-23","PNPDeviceID":"PCI\\VEN_1002&DEV_7550"},
                {"Name":"Microsoft Basic Display Adapter","DriverVersion":null,"DriverDate":null,"PNPDeviceID":"PCI\\VEN_1234"},
                {"Name":"Parsec Virtual Display Adapter","DriverVersion":"0.45","DriverDate":null,"PNPDeviceID":"ROOT\\DISPLAY\\0000"}
            ],
            "cs": {"TotalPhysicalMemory":"33694314496"},
            "mem": [
                {"Capacity":17179869184,"ConfiguredClockSpeed":6000,"Speed":6000,"SMBIOSMemoryType":34,"Manufacturer":"Unknown"},
                {"Capacity":17179869184,"ConfiguredClockSpeed":0,"Speed":6000,"SMBIOSMemoryType":34,"Manufacturer":null},
                null
            ],
            "board": {"Manufacturer":"Micro-Star International Co., Ltd.","Product":"PRO B650M-A WIFI (MS-7D77)"},
            "bios": {"Manufacturer":"American Megatrends International, LLC.","SMBIOSBIOSVersion":"1.R0","ReleaseDate":"2026-04-22"},
            "os": {"Caption":"Microsoft Windows 11 Pro","OSArchitecture":"64-bit"},
            "pdisk": {"FriendlyName":"PNY CS2140 500GB SSD","Size":500107862016,"MediaType":4,"BusType":17},
            "net": null,
            "drv": [
                {"DeviceName":"USB Audio Device","DriverVersion":"10.0.26100.1","DriverDate":"2026-11-07","DriverProviderName":"Microsoft","DeviceClass":"MEDIA"},
                {"DeviceName":"AMD GPIO Controller","DriverVersion":"3.0.3.0","DriverDate":"2025-09-09","DriverProviderName":"Advanced Micro Devices, Inc.","DeviceClass":"SYSTEM"},
                {"DeviceName":"Realtek High Definition Audio","DriverVersion":"6.0.9998.1","DriverDate":"2026-06-01","DriverProviderName":"Realtek Semiconductor Corp.","DeviceClass":"MEDIA"},
                {"DeviceName":"AMD GPIO Controller","DriverVersion":"3.0.3.0","DriverDate":"2025-09-09","DriverProviderName":"Advanced Micro Devices, Inc.","DeviceClass":"SYSTEM"}
            ]
        }"#;
        let root: Value = serde_json::from_str(json).unwrap();
        let mut info = SystemInfo::default();
        let vram = vec![("AMD Radeon RX 9070 XT".to_string(), 17_095_983_104u64)];
        apply_cim(&mut info, &root, &vram);

        assert_eq!(info.cpu.as_deref(), Some("AMD Ryzen 7 9800X3D 8-Core Processor"));
        assert_eq!(info.cpu_cores, Some(8));
        assert_eq!(info.cpu_threads, Some(16));
        assert_eq!(info.gpus.len(), 1);
        assert_eq!(info.gpus[0].vram_bytes, Some(17_095_983_104));
        assert_eq!(info.gpus[0].driver_date.as_deref(), Some("2026-07-23"));
        assert_eq!(info.gpus[0].chip.map(|c| c.codename), Some("Navi 48"), "chip from the PCI id");
        assert_eq!(info.ram_total_bytes, Some(33_694_314_496));
        assert_eq!(info.ram_speed_mts, Some(6000));
        assert_eq!(info.ram_summary.as_deref(), Some("2 × 16 GB DDR5"));
        assert_eq!(info.board.as_deref(), Some("Micro-Star International Co., Ltd. PRO B650M-A WIFI (MS-7D77)"));
        assert_eq!(info.bios.as_deref(), Some("American Megatrends International, LLC. 1.R0 (2026-04-22)"));
        assert_eq!(info.board_maker.as_deref(), Some("Micro-Star International Co., Ltd."));
        assert_eq!(info.board_model.as_deref(), Some("PRO B650M-A WIFI (MS-7D77)"));
        assert_eq!((info.bios_version.as_deref(), info.bios_date.as_deref()), (Some("1.R0"), Some("2026-04-22")));
        assert_eq!(info.os_edition.as_deref(), Some("Windows 11 Pro"));
        assert_eq!(info.disks.len(), 1);
        assert_eq!(info.disks[0].media.as_deref(), Some("NVMe SSD"));
        assert!(info.network_adapters.is_empty());
        let names: Vec<&str> = info.other_drivers.iter().map(|d| d.device.as_str()).collect();
        assert_eq!(names, ["Realtek High Definition Audio", "AMD GPIO Controller", "USB Audio Device"]);
        assert!(info.errors.iter().any(|e| e.contains("Access denied")));
    }

    #[test]
    fn garbage_sections_do_not_panic() {
        let root: Value = serde_json::from_str(r#"{"cpu":[1,"x",{"Name":5}],"gpu":"nope","mem":{}}"#).unwrap();
        let mut info = SystemInfo::default();
        apply_cim(&mut info, &root, &[]);
        assert_eq!(info.cpu.as_deref(), Some("5"));
        assert!(info.gpus.is_empty());
        assert!(!info.errors.is_empty());
    }

    #[test]
    fn misc_helpers() {
        assert_eq!(strip_microsoft("Microsoft Windows 11 Pro"), "Windows 11 Pro");
        assert_eq!(arch_from_text("64-bit").as_deref(), Some("x64"));
        assert_eq!(arch_from_text("ARM 64-bit Processor").as_deref(), Some("ARM64"));
        assert_eq!(meaningful(Some("To Be Filled By O.E.M.".into())), None);
        assert_eq!(dedupe_name("Intel(R) PCI Express Root Port #3 - 7AB8"), "intel(r) pci express root port");
        assert!(is_virtual_gpu("Microsoft Remote Display Adapter", None));
        assert!(!is_virtual_gpu("NVIDIA GeForce RTX 4090", Some("PCI\\VEN_10DE")));
    }

    /// `cargo test -- --ignored --nocapture live_collect`
    #[test]
    #[ignore]
    fn live_collect() {
        let t = Instant::now();
        let info = collect();
        println!("collect() took {} ms", t.elapsed().as_millis());
        println!("{info:#?}");
    }
}
