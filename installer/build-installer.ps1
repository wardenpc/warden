# Builds the release exe and packs it into dist\Warden-Setup-<version>.exe.
# Usage (from anywhere):  powershell -ExecutionPolicy Bypass -File installer\build-installer.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
Write-Host "Warden $version"

$env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 not found (winget install JRSoftware.InnoSetup)" }

& $iscc /Q "/DAppVersion=$version" installer\warden.iss
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed" }
$out = Get-Item "dist\Warden-Setup-$version.exe"
Write-Host ("Built {0} ({1:N2} MB)" -f $out.FullName, ($out.Length / 1MB))
