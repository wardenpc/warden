# Silent uninstall check, host side. Stages the installer and the e2e build
# with silent-uninstall.ps1, starts Windows Sandbox with silent-uninstall.wsb,
# waits and prints the results. Builds nothing; it needs:
#
#   -Repo    a checkout where installer\build-installer.ps1 was run
#   -E2E     a detached worktree of the same commit with upgrade084-e2e.patch
#            applied (git apply) and
#            `cargo build --release --features e2e-window --target-dir target/e2e`
#            (pass -E2EExe instead to point at that warden.exe directly)
#
# On this PC it only copies files into the work folder and starts Windows
# Sandbox: every install, uninstall and change happens inside the Sandbox.
# Don't run it elevated. Exit 0 = every check passed, 1 = a check failed,
# 2 = didn't run or didn't finish.
param(
    [Parameter(Mandatory)][string]$Repo,
    [string]$E2E,
    [string]$E2EExe,
    [string]$WorkDir = (Join-Path $env:TEMP 'warden-silent-uninstall'),
    [int]$TimeoutMinutes = 40
)
$ErrorActionPreference = 'Stop'
function Say($t) { Write-Host "[silent-uninstall $(Get-Date -Format HH:mm:ss)] $t" }
function Quit([int]$code, $t) { Write-Host ''; Write-Host $t; exit $code }
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($admin) { Quit 2 'NOT RUN: run it from a normal (not elevated) PowerShell.' }
if (-not $E2EExe) { $E2EExe = Join-Path $E2E 'target\e2e\release\warden.exe' }

$In = Join-Path $WorkDir 'in'; $Out = Join-Path $WorkDir 'out'
$files = [ordered]@{
    'Warden-Setup.exe'     = (Get-ChildItem (Join-Path $Repo 'dist\Warden-Setup-*.exe') | Sort-Object LastWriteTime | Select-Object -Last 1).FullName
    'warden-e2e.exe'       = $E2EExe
    'silent-uninstall.ps1' = (Join-Path $PSScriptRoot 'silent-uninstall.ps1')
}
foreach ($k in $files.Keys) { if (-not $files[$k] -or -not (Test-Path -LiteralPath $files[$k])) { Quit 2 "NOT RUN: $k not found ($($files[$k]))." } }
if (Test-Path -LiteralPath $WorkDir) { Remove-Item -LiteralPath $WorkDir -Recurse -Force }
New-Item -ItemType Directory -Force $In, $Out | Out-Null
foreach ($k in $files.Keys) {
    Copy-Item -LiteralPath $files[$k] (Join-Path $In $k)
    Say ("staged {0,-22} {1}" -f $k, (Get-FileHash (Join-Path $In $k)).Hash)
}
$wsb = Join-Path $WorkDir 'silent-uninstall.wsb'
(Get-Content -Raw (Join-Path $PSScriptRoot 'silent-uninstall.wsb')).Replace('C:\path\to\sbx\in', $In).Replace('C:\path\to\sbx\out', $Out) | Set-Content $wsb -Encoding utf8

function Running { @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'WindowsSandbox*' }) }
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
while ((Running).Count) {
    if ((Get-Date) -gt $deadline) { Quit 2 'NOT RUN: another Windows Sandbox is still running.' }
    Say 'waiting for a running Windows Sandbox to close'; Start-Sleep 15
}
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
Say 'starting Windows Sandbox'
Start-Process -FilePath 'WindowsSandbox.exe' -ArgumentList "`"$wsb`""
$done = Join-Path $Out 'done-silent-uninstall.txt'; $progress = Join-Path $Out 'progress-silent-uninstall.txt'; $shown = 0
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
$results = Join-Path $Out 'results-silent-uninstall.md'
Get-Content -LiteralPath $results | ForEach-Object { Write-Host $_ }
if (Select-String -LiteralPath $results -Pattern '\*\*FAIL\*\*' -Quiet) { Quit 1 "FAIL. Results: $results" }
Quit 0 "PASS. Results: $results"
