//! Read-only state for the debloat catalogue, without administrator rights:
//! the current user's Store apps, the catalogue's services (start type,
//! delayed start, running), printers, the policies' values and the Windows
//! edition. Nothing is changed here, and no PowerShell is started:
//!
//! - apps: `GetPackagesByPackageFamily` per catalogue row (packages
//!   registered for the current user, the same scope `Get-AppxPackage` had);
//! - services: the service manager for "running", the registry for the start
//!   type and delayed start;
//! - printers: WMI's `Win32_Printer` in Warden's own process;
//! - policies and edition: the registry.
//!
//! Apps, services and printers each run on their own thread under one shared
//! deadline, so a hung service (the print spooler, say) can't block the page.

use super::{Kind, StartType, State, Svc, CATALOGUE};
use serde_json::{json, Value};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long the apps, services and printers may take together.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Read everything (blocking: run it on a worker thread).
pub fn read() -> State {
    let mut s = parse_value(&collect(READ_TIMEOUT));
    s.policies = CATALOGUE
        .iter()
        .filter_map(|i| match i.kind {
            Kind::Policy { path, name, .. } => Some((path.to_string(), name.to_string(), read_dword(path, name))),
            _ => None,
        })
        .collect();
    s.edition = read_edition();
    s.changed_by_warden = CATALOGUE
        .iter()
        .filter(|i| !matches!(i.kind, Kind::App { .. }) && crate::tweaks::has_backup(i.id))
        .map(|i| i.id.to_string())
        .collect();
    s
}

fn hklm() -> winreg::RegKey {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
}

fn read_dword(path: &str, name: &str) -> Option<u32> {
    hklm().open_subkey(path).ok()?.get_value::<u32, _>(name).ok()
}

/// `EditionID`: Core (Home), Professional, Enterprise, Education and so on.
fn read_edition() -> Option<String> {
    hklm().open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").ok()?.get_value::<String, _>("EditionID").ok()
}

/// Apps, services and printers, in the JSON shape the old PowerShell probe
/// printed (`apps`/`appsErr`, `svc`/`svcErr`, `prn`/`prnErr`), so one parser
/// serves both. Each part fails on its own.
fn collect(timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    let apps = spawn(installed_apps);
    let svc = spawn(services);
    let prn = spawn(move || printers(timeout));
    let (apps, apps_err) = split(wait(apps, deadline, timeout));
    let (svc, svc_err) = split(wait(svc, deadline, timeout));
    let (prn, prn_err) = split(wait(prn, deadline, timeout));
    json!({ "apps": apps, "appsErr": apps_err, "svc": svc, "svcErr": svc_err, "prn": prn, "prnErr": prn_err })
}

/// Run one part on its own thread. If it never answers, the thread is left
/// behind (it holds nothing Warden waits on) and the part reports a timeout.
fn spawn<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> mpsc::Receiver<Result<T, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx
}

fn wait<T>(rx: mpsc::Receiver<Result<T, String>>, deadline: Instant, timeout: Duration) -> Result<T, String> {
    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(r) => r,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(format!("no answer within {} s", timeout.as_secs())),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("the read stopped unexpectedly".into()),
    }
}

fn split<T: serde::Serialize>(r: Result<T, String>) -> (Value, Value) {
    match r {
        Ok(v) => (json!(v), Value::Null),
        Err(e) => (Value::Null, Value::String(e)),
    }
}

/// Catalogue package names with at least one package of their family
/// registered for the current user.
fn installed_apps() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for i in CATALOGUE {
        if let Kind::App { package, family, .. } = i.kind {
            if family_installed(family).map_err(|e| format!("{package}: Windows error {e}"))? {
                out.push(package.to_string());
            }
        }
    }
    Ok(out)
}

/// Does the current user have a package of this family? Only the count is
/// asked for (no buffers), so the answer is "too small a buffer" when there
/// is one.
fn family_installed(family: &str) -> Result<bool, u32> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::Storage::Packaging::Appx::GetPackagesByPackageFamily;
    let w = crate::util::wide(family);
    let (mut count, mut len) = (0u32, 0u32);
    // SAFETY: `w` is NUL-terminated and outlives the call; with null name and
    // buffer pointers the call writes only `count` and `len`.
    let r = unsafe {
        GetPackagesByPackageFamily(w.as_ptr(), &mut count, std::ptr::null_mut(), &mut len, std::ptr::null_mut())
    };
    match r {
        ERROR_SUCCESS | ERROR_INSUFFICIENT_BUFFER => Ok(count > 0),
        ERROR_NOT_FOUND => Ok(false),
        e => Err(e),
    }
}

/// The catalogue's services that exist, as `{n, s, r, d}`: name, the
/// registry's Start, running, the registry's DelayedAutostart. A service the
/// service manager won't open counts as absent, as it did for `Get-Service`.
fn services() -> Result<Vec<Value>, String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS,
        SERVICE_RUNNING, SERVICE_STATUS,
    };
    let names: Vec<&str> = CATALOGUE
        .iter()
        .flat_map(|i| match i.kind {
            Kind::Service { names, .. } => names.to_vec(),
            _ => Vec::new(),
        })
        .collect();
    // SAFETY: handles are checked and closed; QueryServiceStatus writes only `st`.
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        // SAFETY: reads this thread's last error.
        return Err(format!("the service manager couldn't be opened (Windows error {})", unsafe { GetLastError() }));
    }
    let mut out = Vec::new();
    for n in names {
        let w = crate::util::wide(n);
        // SAFETY: as above.
        let running = unsafe {
            let svc = OpenServiceW(scm, w.as_ptr(), SERVICE_QUERY_STATUS);
            if svc.is_null() {
                continue;
            }
            let mut st: SERVICE_STATUS = std::mem::zeroed();
            let ok = QueryServiceStatus(svc, &mut st) != 0;
            CloseServiceHandle(svc);
            ok && st.dwCurrentState == SERVICE_RUNNING
        };
        let key = hklm().open_subkey(format!(r"SYSTEM\CurrentControlSet\Services\{n}")).ok();
        let dword = |v: &str| key.as_ref().and_then(|k| k.get_value::<u32, _>(v).ok()).unwrap_or(0);
        out.push(json!({ "n": n, "s": dword("Start"), "r": running, "d": dword("DelayedAutostart") }));
    }
    // SAFETY: opened above, closed once.
    unsafe { CloseServiceHandle(scm) };
    Ok(out)
}

/// Every printer's name, port and driver (WMI `Win32_Printer`).
fn printers(timeout: Duration) -> Result<Vec<Value>, String> {
    let rows = crate::wmi::query(r"root\cimv2", "SELECT Name,PortName,DriverName FROM Win32_Printer", timeout)?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let f = |k: &str| r.get(k).cloned().unwrap_or(Value::Null);
            json!({ "Name": f("Name"), "PortName": f("PortName"), "DriverName": f("DriverName") })
        })
        .collect())
}

/// Pure: the probe's JSON text into state (the parity test reads the old
/// PowerShell probe's output with it).
#[cfg(test)]
pub(crate) fn parse(out: &str) -> State {
    match serde_json::from_str::<Value>(out.trim()) {
        Ok(v) => parse_value(&v),
        Err(e) => {
            let e = format!("Warden couldn't understand Windows' answer ({e}).");
            State {
                apps: Some(Err(e.clone())),
                services: Some(Err(e.clone())),
                real_printers: Some(Err(e)),
                ..State::default()
            }
        }
    }
}

/// Pure: the probe's JSON into state.
pub(crate) fn parse_value(v: &Value) -> State {
    let part = |key: &str, err: &str| -> Result<Vec<Value>, String> {
        if let Some(e) = v.get(err).and_then(Value::as_str) {
            return Err(format!("Windows reported an error ({e})."));
        }
        Ok(match v.get(key) {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::Null) | None => Vec::new(),
            Some(one) => vec![one.clone()],
        })
    };
    let apps = part("apps", "appsErr").map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
    let services = part("svc", "svcErr").map(|a| a.iter().filter_map(service).collect());
    let real_printers = part("prn", "prnErr").map(|a| {
        a.iter()
            .filter(|p| !is_virtual_printer(str_of(p, "Name"), str_of(p, "PortName"), str_of(p, "DriverName")))
            .map(|p| str_of(p, "Name").to_string())
            .collect()
    });
    State { apps: Some(apps), services: Some(services), real_printers: Some(real_printers), ..State::default() }
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn service(v: &Value) -> Option<Svc> {
    let name = v.get("n")?.as_str()?.to_string();
    let delayed = v.get("d").and_then(Value::as_i64).unwrap_or(0) != 0;
    // The registry's Start: what Windows uses at the next start, and what
    // Warden writes. The service manager's copy only changes at a restart.
    let start = match v.get("s")?.as_i64()? {
        0..=2 if delayed => StartType::AutomaticDelayed,
        0..=2 => StartType::Automatic,
        3 => StartType::Manual,
        4 => StartType::Disabled,
        _ => return None,
    };
    Some(Svc { name, start, running: v.get("r").and_then(Value::as_bool).unwrap_or(false) })
}

/// Windows' built-in software printers (Print to PDF, XPS, OneNote, Fax). A
/// printer Warden doesn't recognise counts as real, so the spooler stays.
pub(crate) fn is_virtual_printer(name: &str, port: &str, driver: &str) -> bool {
    let port = port.to_ascii_uppercase();
    let builtin_port = matches!(port.as_str(), "PORTPROMPT:" | "NUL:" | "SHRFAX:") || port.starts_with("NUL");
    let builtin_driver = matches!(
        driver,
        "Microsoft Print To PDF"
            | "Microsoft XPS Document Writer v4"
            | "Microsoft XPS Document Writer"
            | "Microsoft Shared Fax Driver"
            | "Microsoft Software Printer Driver"
    ) || driver.starts_with("Send to Microsoft OneNote");
    let builtin_name = matches!(name, "Microsoft Print to PDF" | "Microsoft XPS Document Writer" | "Fax")
        || name.starts_with("OneNote");
    builtin_driver || (builtin_port && builtin_name)
}

/// The old PowerShell probe against the new in-process one, on this PC.
/// Read-only. `cargo test debloat_probe_parity -- --ignored --nocapture`
#[cfg(test)]
mod parity_tests {
    use super::*;

    /// The probe as it was before 0.9 (PowerShell), kept only to compare.
    fn old_script() -> String {
        let quote = |v: Vec<&str>| v.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(",");
        let apps = quote(
            CATALOGUE
                .iter()
                .filter_map(|i| match i.kind {
                    Kind::App { package, .. } => Some(package),
                    _ => None,
                })
                .collect(),
        );
        let svcs = quote(
            CATALOGUE
                .iter()
                .flat_map(|i| match i.kind {
                    Kind::Service { names, .. } => names.to_vec(),
                    _ => Vec::new(),
                })
                .collect(),
        );
        format!(
            r#"$ErrorActionPreference = 'Stop'
$o = [ordered]@{{ apps = $null; appsErr = $null; svc = $null; svcErr = $null; prn = $null; prnErr = $null }}
$appNames = @({apps})
try {{ $o.apps = @(Get-AppxPackage | Where-Object {{ $appNames -contains $_.Name }} | ForEach-Object {{ $_.Name }}) }} catch {{ $o.appsErr = $_.Exception.Message }}
try {{
  $o.svc = @(foreach ($n in @({svcs})) {{
    $x = Get-Service -Name $n -ErrorAction SilentlyContinue
    if ($x) {{
      $k = Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\$n" -ErrorAction SilentlyContinue
      [pscustomobject]@{{ n = $x.Name; s = [int]$k.Start; r = ($x.Status -eq 'Running'); d = [int]$k.DelayedAutostart }}
    }}
  }})
}} catch {{ $o.svcErr = $_.Exception.Message }}
try {{ $o.prn = @(Get-CimInstance Win32_Printer -Property Name,PortName,DriverName | Select-Object Name,PortName,DriverName) }} catch {{ $o.prnErr = $_.Exception.Message }}
$o | ConvertTo-Json -Depth 3 -Compress
"#
        )
    }

    /// Order and letter case of app names don't matter to callers (`assess`
    /// compares without case); the old probe printed the package's own
    /// spelling, the new one the catalogue's.
    fn apps(s: &State) -> Result<Vec<String>, String> {
        let mut a: Vec<String> = s.apps.clone().expect("read")?.into_iter().map(|a| a.to_ascii_lowercase()).collect();
        a.sort();
        a.dedup();
        Ok(a)
    }

    fn services(s: &State) -> Result<Vec<Svc>, String> {
        let mut v = s.services.clone().expect("read")?;
        v.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }

    fn printers(s: &State) -> Result<Vec<String>, String> {
        let mut v = s.real_printers.clone().expect("read")?;
        v.sort();
        Ok(v)
    }

    #[test]
    #[ignore]
    fn debloat_probe_parity() {
        let t = Instant::now();
        let out = crate::util::powershell_timeout(&old_script(), READ_TIMEOUT).expect("old probe ran");
        let old = parse(&out);
        let old_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let new = parse_value(&collect(READ_TIMEOUT));
        let new_ms = t.elapsed().as_millis();
        println!("old (PowerShell, {old_ms} ms): {old:?}");
        println!("new (in-process, {new_ms} ms): {new:?}");
        assert_eq!(apps(&new), apps(&old), "apps");
        assert_eq!(services(&new), services(&old), "services");
        assert_eq!(printers(&new), printers(&old), "real printers");
        // The raw printer list too, virtual ones included.
        let raw = |v: &Value| {
            let mut p: Vec<String> = v["prn"]
                .as_array()
                .map(|a| a.iter().map(|p| format!("{}|{}|{}", p["Name"], p["PortName"], p["DriverName"])).collect())
                .unwrap_or_default();
            p.sort();
            p
        };
        let old_v: Value = serde_json::from_str(out.trim()).unwrap();
        let new_v = collect(READ_TIMEOUT);
        println!("printers (old): {:?}", raw(&old_v));
        assert_eq!(raw(&new_v), raw(&old_v), "raw printers");
        println!(
            "PARITY OK: apps {:?}, services {}, real printers {:?}",
            apps(&new),
            services(&new).unwrap().len(),
            printers(&new)
        );
    }
}
