# PresentMon trust check, host side. Stages the unit-test binary, the owner's
# Intel PresentMon download and pmtrust.ps1, starts Windows Sandbox with
# pmtrust.wsb, waits and prints the results. Builds and downloads nothing; it
# needs:
#
#   -Tests       the unit-test executable from `cargo test --no-run`
#                (target\debug\deps\warden-<hash>.exe). Its test-only list
#                holds the 2.6.1 candidate; shipped builds' list is empty.
#   -PresentMon  Intel's PresentMon-2.6.1-x64.exe (default: Downloads). It is
#                only copied here, never run on this PC.
#
# On this PC it only copies files into the work folder and starts Windows
# Sandbox: staging into Program Files, the standard account and running
# PresentMon all happen inside the Sandbox. Don't run it elevated. Exit 0 =
# finished (read the results; the summary counts failures), 2 = didn't run or
# didn't finish.
param(
    [Parameter(Mandatory)][string]$Tests,
    [string]$PresentMon = (Join-Path $env:USERPROFILE 'Downloads\PresentMon-2.6.1-x64.exe'),
    [string]$WorkDir = (Join-Path $env:TEMP 'warden-pmtrust'),
    [int]$TimeoutMinutes = 40
)
$ErrorActionPreference = 'Stop'
function Say($t) { Write-Host "[pmtrust $(Get-Date -Format HH:mm:ss)] $t" }
function Quit([int]$code, $t) { Write-Host ''; Write-Host $t; exit $code }
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($admin) { Quit 2 'NOT RUN: run it from a normal (not elevated) PowerShell.' }

$Candidate = '809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A'
$In = Join-Path $WorkDir 'in'; $Out = Join-Path $WorkDir 'out'
$files = [ordered]@{
    'warden-tests.exe'          = $Tests
    'PresentMon-2.6.1-x64.exe'  = $PresentMon
    'pmtrust.ps1'               = (Join-Path $PSScriptRoot 'pmtrust.ps1')
}
foreach ($k in $files.Keys) { if (-not $files[$k] -or -not (Test-Path -LiteralPath $files[$k])) { Quit 2 "NOT RUN: $k not found ($($files[$k]))." } }
if ((Get-FileHash -LiteralPath $PresentMon).Hash -ne $Candidate) { Quit 2 "NOT RUN: $PresentMon isn't the 2.6.1 candidate build." }
if (Test-Path -LiteralPath $WorkDir) { Remove-Item -LiteralPath $WorkDir -Recurse -Force }
New-Item -ItemType Directory -Force $In, $Out | Out-Null
foreach ($k in $files.Keys) {
    Copy-Item -LiteralPath $files[$k] (Join-Path $In $k)
    Say ("staged {0,-26} {1}" -f $k, (Get-FileHash (Join-Path $In $k)).Hash)
}
$wsb = Join-Path $WorkDir 'pmtrust.wsb'
(Get-Content -Raw (Join-Path $PSScriptRoot 'pmtrust.wsb')).Replace('C:\path\to\sbx\in', $In).Replace('C:\path\to\sbx\out', $Out) | Set-Content $wsb -Encoding utf8

function Running { @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'WindowsSandbox*' }) }
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
while ((Running).Count) {
    if ((Get-Date) -gt $deadline) { Quit 2 'NOT RUN: another Windows Sandbox is still running.' }
    Say 'waiting for a running Windows Sandbox to close'; Start-Sleep 15
}
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
Say 'starting Windows Sandbox'
Start-Process -FilePath 'WindowsSandbox.exe' -ArgumentList "`"$wsb`""
$done = Join-Path $Out 'done-pmtrust.txt'; $progress = Join-Path $Out 'progress-pmtrust.txt'; $shown = 0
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
$results = Join-Path $Out 'results-pmtrust.md'
Get-Content -LiteralPath $results | ForEach-Object { Write-Host $_ }
Quit 0 "Results: $results"
