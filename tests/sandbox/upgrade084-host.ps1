# Upgrade test from Warden 0.8.4, host side (docs/release-gate.md, "Upgrade
# from 0.8.4"). Stages the builds with upgrade084.ps1, starts Windows Sandbox
# with upgrade084.wsb, waits and prints the result. Builds nothing; it needs:
#
#   -Old084  a checkout of public/v0.8.4 (git worktree add --detach <dir>
#            public/v0.8.4) where installer\build-installer.ps1 was run, then
#            upgrade084-e2e.patch applied (git apply) and
#            `cargo build --release --features e2e-window --target-dir target/e2e`
#   -New     a checkout of the commit under test, built the same way (the
#            patch applied to a separate detached worktree of it, so the
#            commit itself stays unchanged; pass that one as -NewE2E)
#
# On this PC it only copies files into the work folder and starts Windows
# Sandbox: every system change happens inside the Sandbox. Don't run it
# elevated. Exit 0 = PASS, 1 = FAIL, 2 = didn't run or didn't finish.
param(
    [Parameter(Mandatory)][string]$Old084,
    [Parameter(Mandatory)][string]$New,
    [Parameter(Mandatory)][string]$NewE2E,
    [string]$WorkDir = (Join-Path $env:TEMP 'warden-upgrade084'),
    [int]$TimeoutMinutes = 45
)
$ErrorActionPreference = 'Stop'
function Say($t) { Write-Host "[upgrade084 $(Get-Date -Format HH:mm:ss)] $t" }
function Quit([int]$code, $t) { Write-Host ''; Write-Host $t; exit $code }
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($admin) { Quit 2 'NOT RUN: run it from a normal (not elevated) PowerShell.' }

$In = Join-Path $WorkDir 'in'; $Out = Join-Path $WorkDir 'out'
$files = [ordered]@{
    'Warden-Setup-0.8.4.exe' = (Join-Path $Old084 'dist\Warden-Setup-0.8.4.exe')
    'warden-e2e-084.exe'     = (Join-Path $Old084 'target\e2e\release\warden.exe')
    'Warden-Setup.exe'       = (Get-ChildItem (Join-Path $New 'dist\Warden-Setup-*.exe') | Sort-Object LastWriteTime | Select-Object -Last 1).FullName
    'warden-new.exe'         = (Join-Path $New 'target\release\warden.exe')
    'warden-e2e-new.exe'     = (Join-Path $NewE2E 'target\e2e\release\warden.exe')
    'upgrade084.ps1'         = (Join-Path $PSScriptRoot 'upgrade084.ps1')
    'upgrade084-snap.ps1'    = (Join-Path $PSScriptRoot 'upgrade084-snap.ps1')
}
foreach ($k in $files.Keys) { if (-not $files[$k] -or -not (Test-Path -LiteralPath $files[$k])) { Quit 2 "NOT RUN: $k not found ($($files[$k]))." } }
if (Test-Path -LiteralPath $WorkDir) { Remove-Item -LiteralPath $WorkDir -Recurse -Force }
New-Item -ItemType Directory -Force $In, $Out | Out-Null
foreach ($k in $files.Keys) {
    Copy-Item -LiteralPath $files[$k] (Join-Path $In $k)
    Say ("staged {0,-24} {1}" -f $k, (Get-FileHash (Join-Path $In $k)).Hash)
}
$wsb = Join-Path $WorkDir 'upgrade084.wsb'
(Get-Content -Raw (Join-Path $PSScriptRoot 'upgrade084.wsb')).Replace('C:\path\to\sbx\in', $In).Replace('C:\path\to\sbx\out', $Out) | Set-Content $wsb -Encoding utf8

function Running { @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'WindowsSandbox*' }) }
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
while ((Running).Count) {
    if ((Get-Date) -gt $deadline) { Quit 2 'NOT RUN: another Windows Sandbox is still running.' }
    Say 'waiting for a running Windows Sandbox to close'; Start-Sleep 15
}
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
Say 'starting Windows Sandbox'
Start-Process -FilePath 'WindowsSandbox.exe' -ArgumentList "`"$wsb`""
$done = Join-Path $Out 'done-upgrade084.txt'; $progress = Join-Path $Out 'progress-upgrade084.txt'; $shown = 0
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
$results = Join-Path $Out 'results-upgrade084.md'
Get-Content -LiteralPath $results | Where-Object { $_ -match '^- (PASS|FAIL) ' } | ForEach-Object { Write-Host $_ }
Write-Host "Results: $results"
$verdict = (Get-Content -Raw -LiteralPath $done).Trim()
if ($verdict -match 'verdict=PASS failures=0') { Quit 0 'UPGRADE 0.8.4: PASS' }
Quit 1 "UPGRADE 0.8.4: FAIL ($verdict)"
