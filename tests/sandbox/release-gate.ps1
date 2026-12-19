# Release gate, one command on the host (docs/release-gate.md):
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\sandbox\release-gate.ps1
#
# Builds the unit-test executable (cargo test --no-run), stages it with
# roundtrip.ps1 into a work folder, starts Windows Sandbox with roundtrip.wsb,
# waits for the result and prints PASS or FAIL. Exit code 0 = PASS, 1 = FAIL,
# 2 = the gate couldn't run (no result: also not a pass).
#
# On this PC it only builds, copies files into the work folder and starts
# Windows Sandbox: every system change happens inside the Sandbox. It needs no
# administrator rights; don't run it elevated. Only one Sandbox can run at a
# time, so it waits for a running one to close first.
param(
    # Where in\ and out\ go. Emptied at the start of each run.
    [string]$WorkDir = (Join-Path $env:TEMP 'warden-release-gate'),
    # How long to wait for the Sandbox run (and, before it, for another Sandbox to close).
    [int]$TimeoutMinutes = 45
)
$ErrorActionPreference = 'Stop'
$Repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$In = Join-Path $WorkDir 'in'; $Out = Join-Path $WorkDir 'out'
function Say($t) { Write-Host "[release-gate $(Get-Date -Format HH:mm:ss)] $t" }
function Quit([int]$code, $t) { Write-Host ''; Write-Host $t; exit $code }

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($admin) { Quit 2 'GATE NOT RUN: run release-gate.ps1 from a normal (not elevated) PowerShell. It needs no administrator rights.' }
if (-not (Get-Command WindowsSandbox.exe -ErrorAction SilentlyContinue)) { Quit 2 'GATE NOT RUN: Windows Sandbox is not installed (Windows Features > Windows Sandbox).' }

# The commit under test. A gate run on uncommitted changes doesn't count for a release.
Push-Location $Repo
try {
    $commit = (git rev-parse HEAD).Trim()
    $dirty = @(git status --porcelain --untracked-files=no)
} finally { Pop-Location }
Say "commit $commit$(if ($dirty.Count) { " (UNCOMMITTED CHANGES: this run doesn't count for a release)" })"

# ---------------------------------------------------------------------------
# Build: the unit-test executable of the warden crate, as cargo names it.
Push-Location $Repo
try {
    $cargoArgs = @('test', '--no-run', '--message-format=json')
    Say 'building the test executable (cargo test --no-run)'
    $ErrorActionPreference = 'Continue'
    $json = & cargo @cargoArgs 2>$null
    $built = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
} finally { Pop-Location }
if ($built -ne 0) { Quit 2 "GATE NOT RUN: cargo test --no-run failed (exit $built). Run it yourself to see the error." }
$exe = $json | ForEach-Object { try { $_ | ConvertFrom-Json } catch {} } |
    Where-Object { $_.reason -eq 'compiler-artifact' -and $_.profile.test -and $_.executable -and $_.target.name -eq 'warden' } |
    Select-Object -Last 1 -ExpandProperty executable
if (-not $exe -or -not (Test-Path -LiteralPath $exe)) { Quit 2 'GATE NOT RUN: cargo did not report the warden test executable.' }
Say "test executable: $exe"

# ---------------------------------------------------------------------------
# Stage. The work folder is the gate's own; nothing else is touched.
if (Test-Path -LiteralPath $WorkDir) { Remove-Item -LiteralPath $WorkDir -Recurse -Force }
New-Item -ItemType Directory -Force $In, $Out | Out-Null
Copy-Item -LiteralPath $exe (Join-Path $In 'warden-tests.exe')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'roundtrip.ps1') $In
$sha = (Get-FileHash (Join-Path $In 'warden-tests.exe')).Hash
$wsb = Join-Path $WorkDir 'roundtrip.wsb'
(Get-Content -Raw (Join-Path $PSScriptRoot 'roundtrip.wsb')).
    Replace('C:\path\to\sbx\in', $In).Replace('C:\path\to\sbx\out', $Out) | Set-Content $wsb -Encoding utf8
Say "staged in $WorkDir (test executable SHA-256 $sha)"

# ---------------------------------------------------------------------------
# One Sandbox at a time: wait for a running one to close.
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
function Running { @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'WindowsSandbox*' }) }
if ((Running).Count) {
    Say "Windows Sandbox is already running ($((Running).Name -join ', ')); waiting for it to close"
    while ((Running).Count) {
        if ((Get-Date) -gt $deadline) { Quit 2 "GATE NOT RUN: another Windows Sandbox was still running after $TimeoutMinutes min." }
        Start-Sleep 15
    }
}
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
Say 'starting Windows Sandbox'
Start-Process -FilePath 'WindowsSandbox.exe' -ArgumentList "`"$wsb`""

# ---------------------------------------------------------------------------
# Wait for done-roundtrip.txt (written last inside the Sandbox).
$done = Join-Path $Out 'done-roundtrip.txt'
$progress = Join-Path $Out 'progress-roundtrip.txt'
$shown = 0
while (-not (Test-Path -LiteralPath $done)) {
    if ((Get-Date) -gt $deadline) { break }
    if (Test-Path -LiteralPath $progress) {
        $lines = @(Get-Content -LiteralPath $progress -ErrorAction SilentlyContinue)
        if ($lines.Count -gt $shown) { foreach ($l in $lines[$shown..($lines.Count - 1)]) { if ($l) { Say "  sandbox: $l" } } }
        $shown = $lines.Count
    }
    Start-Sleep 10
}
$results = Join-Path $Out 'results-roundtrip.md'
if (-not (Test-Path -LiteralPath $done)) {
    Quit 2 "GATE FAILED: no result after $TimeoutMinutes min (the run didn't finish). Partial output: $Out"
}
Start-Sleep 2
$verdict = (Get-Content -Raw -LiteralPath $done).Trim()

# The Sandbox shuts itself down; say so if it doesn't.
$closeBy = (Get-Date).AddMinutes(3)
while ((Running).Count -and (Get-Date) -lt $closeBy) { Start-Sleep 5 }
$lingering = (Running).Count -gt 0

Write-Host ''
Get-Content -LiteralPath $results | Where-Object { $_ -match '^- (PASS|FAIL|SKIP) ' } | ForEach-Object { Write-Host $_ }
Write-Host ''
Write-Host "Commit:  $commit$(if ($dirty.Count) { ' (uncommitted changes: does not count for a release)' })"
Write-Host "Results: $results"
Write-Host "Log:     $(Join-Path $Out 'admin-test-log.txt')"
if ($lingering) { Write-Host 'Note: Windows Sandbox is still running 3 minutes after the run finished. Close its window (if a VM lingers, it needs an administrator to stop).' }
if ($verdict -match 'verdict=PASS failures=0') {
    Quit 0 'RELEASE GATE: PASS'
}
Quit 1 "RELEASE GATE: FAIL ($verdict)"
