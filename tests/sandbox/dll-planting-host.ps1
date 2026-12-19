# DLL planting check, host side. Stages the hardened and control builds, the
# marker DLL and dll-planting.ps1, starts Windows Sandbox with
# dll-planting.wsb, waits and prints the results. Builds nothing; it needs:
#
#   -Warden       target\release\warden.exe (hardened)
#   -Setup        setup\target\release\warden-setup.exe (hardened; a
#                 development build without payload is enough)
#   -WardenBase   warden.exe built from the commit before the hardening
#   -SetupBase    warden-setup.exe built from that commit
#   -Marker       tests\sandbox\dll-planting\marker.c built with
#                 x86_64-w64-mingw32-gcc -shared -O2 -s -o marker.dll marker.c
#   -VGpu         give the Sandbox the host GPU (vGPU). Without it (probably no
#                 OpenGL 2 driver) warden.exe stops at window creation
#                 (exit 1, control and hardened alike) before its later
#                 run-time DLL loads. Not yet seen working: the one -VGpu
#                 try (2026-12-19) never reached the logon script in 12 min.
#
# On this PC it only copies files into the work folder and starts Windows
# Sandbox; every planted DLL and every run happens inside the Sandbox. Don't
# run it elevated. Exit 0 = finished (read the results), 2 = didn't run or
# didn't finish.
param(
    [Parameter(Mandatory)][string]$Warden,
    [Parameter(Mandatory)][string]$Setup,
    [Parameter(Mandatory)][string]$WardenBase,
    [Parameter(Mandatory)][string]$SetupBase,
    [Parameter(Mandatory)][string]$Marker,
    [string]$WorkDir = (Join-Path $env:TEMP 'warden-dll-planting'),
    [int]$TimeoutMinutes = 40,
    [switch]$VGpu
)
$ErrorActionPreference = 'Stop'
function Say($t) { Write-Host "[dll-planting $(Get-Date -Format HH:mm:ss)] $t" }
function Quit([int]$code, $t) { Write-Host ''; Write-Host $t; exit $code }
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($admin) { Quit 2 'NOT RUN: run it from a normal (not elevated) PowerShell.' }

$In = Join-Path $WorkDir 'in'; $Out = Join-Path $WorkDir 'out'
$files = [ordered]@{
    'warden.exe'            = $Warden
    'warden-setup.exe'      = $Setup
    'warden-base.exe'       = $WardenBase
    'warden-setup-base.exe' = $SetupBase
    'marker.dll'            = $Marker
    'dll-planting.ps1'      = (Join-Path $PSScriptRoot 'dll-planting.ps1')
}
foreach ($k in $files.Keys) { if (-not $files[$k] -or -not (Test-Path -LiteralPath $files[$k])) { Quit 2 "NOT RUN: $k not found ($($files[$k]))." } }
if (Test-Path -LiteralPath $WorkDir) { Remove-Item -LiteralPath $WorkDir -Recurse -Force }
New-Item -ItemType Directory -Force $In, $Out | Out-Null
foreach ($k in $files.Keys) {
    Copy-Item -LiteralPath $files[$k] (Join-Path $In $k)
    Say ("staged {0,-22} {1}" -f $k, (Get-FileHash (Join-Path $In $k)).Hash)
}
$wsb = Join-Path $WorkDir 'dll-planting.wsb'
$config = (Get-Content -Raw (Join-Path $PSScriptRoot 'dll-planting.wsb')).Replace('C:\path\to\sbx\in', $In).Replace('C:\path\to\sbx\out', $Out)
if ($VGpu) { $config = $config.Replace('<vGPU>Disable</vGPU>', '<vGPU>Enable</vGPU>') }
$config | Set-Content $wsb -Encoding utf8

function Running { @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'WindowsSandbox*' }) }
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
while ((Running).Count) {
    if ((Get-Date) -gt $deadline) { Quit 2 'NOT RUN: another Windows Sandbox is still running.' }
    Say 'waiting for a running Windows Sandbox to close'; Start-Sleep 15
}
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
Say 'starting Windows Sandbox'
Start-Process -FilePath 'WindowsSandbox.exe' -ArgumentList "`"$wsb`""
$done = Join-Path $Out 'done-dll-planting.txt'; $progress = Join-Path $Out 'progress-dll-planting.txt'; $shown = 0
while (-not (Test-Path -LiteralPath $done) -and (Get-Date) -lt $deadline) {
    if (Test-Path -LiteralPath $progress) {
        $lines = @(Get-Content -LiteralPath $progress -ErrorAction SilentlyContinue)
        if ($lines.Count -gt $shown) { foreach ($l in $lines[$shown..($lines.Count - 1)]) { if ($l) { Say "  sandbox: $l" } } }
        $shown = $lines.Count
    }
    Start-Sleep 10
}
if (-not (Test-Path -LiteralPath $done)) { Quit 2 "DID NOT FINISH after $TimeoutMinutes min. Partial output: $Out" }
Start-Sleep 2
$results = Join-Path $Out 'results-dll-planting.md'
Get-Content -LiteralPath $results | ForEach-Object { Write-Host $_ }
Say 'closing Windows Sandbox'
Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'WindowsSandbox*' } | Stop-Process -ErrorAction SilentlyContinue
Quit 0 "Results: $results"
