//! Read-only state for the debloat catalogue, without administrator rights:
//! the current user's Store apps, the catalogue's services (start type,
//! delayed start, running), printers, the policies' values and the Windows
//! edition. One PowerShell call for apps, services and printers; the
//! registry for the rest. Nothing is changed here.

use super::{Kind, StartType, State, Svc, CATALOGUE};
use serde_json::Value;

/// Read everything (blocking: run it on a worker thread).
pub fn read() -> State {
    let mut s = match crate::util::powershell_timeout(&script(), std::time::Duration::from_secs(60)) {
        Ok(out) => parse(&out),
        Err(e) => {
            let e = format!("Warden couldn't read the apps and services ({e}).");
            State {
                apps: Some(Err(e.clone())),
                services: Some(Err(e.clone())),
                real_printers: Some(Err(e)),
                ..State::default()
            }
        }
    };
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

/// The script, built only from the catalogue's fixed names.
fn script() -> String {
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

/// Pure: the probe's JSON into state.
pub(crate) fn parse(out: &str) -> State {
    let v: Value = match serde_json::from_str(out.trim()) {
        Ok(v) => v,
        Err(e) => {
            let e = format!("Warden couldn't understand Windows' answer ({e}).");
            return State {
                apps: Some(Err(e.clone())),
                services: Some(Err(e.clone())),
                real_printers: Some(Err(e)),
                ..State::default()
            };
        }
    };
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
