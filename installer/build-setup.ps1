# Builds the custom setup window with the Inno Setup installer inside it:
#   dist\Warden-Setup-<version>.exe
# Inno still does the installing; the setup window runs it silently.
#
# Note: build-installer.ps1 writes the plain Inno installer under the SAME
# name (dist\Warden-Setup-<version>.exe). Run one script or the other.
#
# Usage (from anywhere):  powershell -ExecutionPolicy Bypass -File installer\build-setup.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
Write-Host "Warden $version"

$env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw "cargo build (Warden) failed" }

$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 not found (winget install JRSoftware.InnoSetup)" }

# 1. The Inno installer, as the payload (not a release file on its own).
$payloadDir = Join-Path $root "target\setup-payload"
New-Item -ItemType Directory -Force $payloadDir | Out-Null
& $iscc /Q "/DAppVersion=$version" "/O$payloadDir" "/FWarden-Install-$version" installer\warden.iss
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed" }
$payload = Join-Path $payloadDir "Warden-Install-$version.exe"
if (-not (Test-Path $payload)) { throw "payload not found: $payload" }

# 2. The setup window, with the payload embedded.
$env:WARDEN_SETUP_PAYLOAD = $payload
Push-Location (Join-Path $root "setup")
try {
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw "cargo build (setup) failed" }
} finally {
    Pop-Location
    Remove-Item Env:\WARDEN_SETUP_PAYLOAD
}

# 3. The setup window must never elevate itself: exactly one manifest, asInvoker
#    (MinGW's default; it also turns off "Setup in the name" installer detection).
#    The embedded Inno payload carries its own (asInvoker) manifest, so count
#    the setup's own as the difference, and allow no elevation level anywhere.
$built = Join-Path $root "setup\target\release\warden-setup.exe"
$text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($built))
$inner = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($payload))
$own = ([regex]::Matches($text, '<assembly ')).Count - ([regex]::Matches($inner, '<assembly ')).Count
$elevating = $text -match 'level="(requireAdministrator|highestAvailable)"'
if ($own -ne 1 -or $elevating -or -not $text.Contains('level="asInvoker"')) {
    throw "setup exe manifest check failed ($own own manifest(s), elevating: $elevating); it must have exactly one, asInvoker"
}

# 4. DLL planting: both exes must carry a load configuration directory whose
#    DependentLoadFlags is LOAD_LIBRARY_SEARCH_SYSTEM32 (0x800), so Windows
#    resolves their static imports (opengl32, dwmapi, uxtheme, ...) from
#    System32 and never from the Downloads folder (src/dll_hardening.rs). An
#    older GNU ld silently leaves the directory empty; this catches that.
function Get-DependentLoadFlags([string]$path) {
    $b = [IO.File]::ReadAllBytes($path)
    $pe = [BitConverter]::ToInt32($b, 0x3C)
    $opt = $pe + 24
    if ([BitConverter]::ToUInt16($b, $opt) -ne 0x20B) { throw "$path is not a PE32+ image" }
    $rva = [BitConverter]::ToUInt32($b, $opt + 112 + 10 * 8)
    if ($rva -eq 0) { return $null }
    $sections = [BitConverter]::ToUInt16($b, $pe + 6)
    $sec = $opt + [BitConverter]::ToUInt16($b, $pe + 20)
    for ($i = 0; $i -lt $sections; $i++, ($sec += 40)) {
        $va = [BitConverter]::ToUInt32($b, $sec + 12); $raw = [BitConverter]::ToUInt32($b, $sec + 20)
        $len = [Math]::Max([BitConverter]::ToUInt32($b, $sec + 8), [BitConverter]::ToUInt32($b, $sec + 16))
        if ($rva -ge $va -and $rva -lt $va + $len) { return [BitConverter]::ToUInt16($b, $raw + ($rva - $va) + 0x4E) }
    }
    return $null
}
foreach ($exe in (Join-Path $root "target\release\warden.exe"), $built) {
    $flags = Get-DependentLoadFlags $exe
    if ($flags -ne 0x800) { throw "DLL hardening check failed: $exe has DependentLoadFlags '$flags', expected 0x800 (needs a GNU ld that fills in _load_config_used)" }
}

New-Item -ItemType Directory -Force (Join-Path $root "dist") | Out-Null
$out = Join-Path $root "dist\Warden-Setup-$version.exe"
Copy-Item $built $out -Force
$item = Get-Item $out
Write-Host ("Built {0} ({1:N2} MB)" -f $item.FullName, ($item.Length / 1MB))
