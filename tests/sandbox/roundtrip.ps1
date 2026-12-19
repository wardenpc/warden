# Release gate, inside Windows Sandbox: the admin round trip (every change
# Warden can make: change -> verify -> undo -> verify) on a disposable PC.
# Started by release-gate.ps1 through roundtrip.wsb; never run it yourself.
# Builds nothing: it runs the prebuilt unit-test executable staged in C:\sbx\in.
# In: warden-tests.exe. Out: results-roundtrip.md (per-item PASS/FAIL/SKIP),
# admin-test-log.txt (the test's full log), roundtrip-*.txt (raw output),
# progress-roundtrip.txt, and done-roundtrip.txt written LAST:
# "DONE verdict=PASS failures=0" or "DONE verdict=FAIL failures=N".
# No done file means the run didn't finish: the gate counts that as failed.

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('roundtrip.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It changes system settings, restarts a network adapter and turns services off and on, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'; $In = 'C:\sbx\in'; $Pub = 'C:\Users\Public\wt'
$Results = "$Out\results-roundtrip.md"
New-Item -ItemType Directory -Force $Pub | Out-Null
$script:fail = 0
$script:rows = @()
function Step($t) { Add-Content "$Out\progress-roundtrip.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Row($verdict, $name, $detail) {
    if ($verdict -eq 'FAIL') { $script:fail++ }
    $script:rows += ('- {0} **{1}** {2}' -f $verdict, $name, $detail)
}
function Passed($t) {
    ($t -match 'test result: ok\. 1 passed') -and ($t -match 'PROCESS EXIT CODE 0\b') -and ($t -notmatch 'test result: FAILED') -and ($t -notmatch '\.\.\. FAILED')
}
function Finish {
    $verdict = if ($script:fail -eq 0) { 'PASS' } else { 'FAIL' }
    $head = @(
        "# Warden release gate: admin round trip in Windows Sandbox",
        '',
        "- verdict: **$verdict** ($script:fail failed item(s))",
        "- finished: $(Get-Date -Format s)",
        "- Windows: $([Environment]::OSVersion.VersionString)",
        "- test executable SHA-256: $script:sha",
        '',
        '## Items',
        ''
    )
    ($head + $script:rows + @('', 'Full log: admin-test-log.txt (same folder).')) | Set-Content $Results -Encoding utf8
    "DONE verdict=$verdict failures=$script:fail" | Set-Content "$Out\done-roundtrip.txt" -Encoding utf8
    Step "done: $verdict"
    Start-Sleep 2
    shutdown /s /t 5
    exit
}

Step 'start'
$script:sha = 'missing'
if (-not (Test-Path "$In\warden-tests.exe")) { Row 'FAIL' 'test executable staged' 'C:\sbx\in\warden-tests.exe not found'; Finish }
$Tests = "$Pub\warden-tests.exe"
Copy-Item "$In\warden-tests.exe" $Tests -Force
$script:sha = (Get-FileHash $Tests).Hash

# ---------------------------------------------------------------------------
Step '== environment'
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$admin = ([Security.Principal.WindowsPrincipal]$id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { Row 'FAIL' 'running elevated' "$($id.Name) is not an elevated administrator"; Finish }
# The network items need the Hyper-V adapter up with a default route.
$deadline = (Get-Date).AddSeconds(120); $net = $null
while (-not $net -and (Get-Date) -lt $deadline) {
    $r = Get-NetRoute -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue | Sort-Object RouteMetric | Select-Object -First 1
    if ($r) {
        $a = Get-NetAdapter -InterfaceIndex $r.ifIndex -ErrorAction SilentlyContinue
        if ($a -and $a.Status -eq 'Up') { $net = $a }
    }
    if (-not $net) { Start-Sleep 2 }
}
if (-not $net) { Row 'FAIL' 'network adapter up' 'no adapter with a default route within 120 s (is Networking enabled in the .wsb?)'; Finish }
Step "adapter: $($net.Name) / $($net.InterfaceDescription)"

# ---------------------------------------------------------------------------
# One test from the executable, with a time limit. Returns its output.
function Run-Test($name, $exact, [int]$minutes, [hashtable]$envs) {
    Step "run $name"
    foreach ($k in $envs.Keys) { Set-Item "env:$k" $envs[$k] }
    $o = "$Out\roundtrip-$name.txt"; $e = "$Out\roundtrip-$name-err.txt"
    $p = Start-Process -FilePath $Tests -ArgumentList $exact, '--exact', '--ignored', '--nocapture', '--test-threads=1' `
        -RedirectStandardOutput $o -RedirectStandardError $e -PassThru -NoNewWindow
    $null = $p.Handle  # without this, ExitCode stays empty
    if (-not $p.WaitForExit($minutes * 60000)) { try { $p.Kill() } catch {}; Step "  timeout"; return "TIMEOUT after $minutes min" }
    foreach ($k in $envs.Keys) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
    Step "  exit $($p.ExitCode)"
    return ((Get-Content $o -Raw) + (Get-Content $e -Raw) + "`nPROCESS EXIT CODE $($p.ExitCode)")
}

# 1. The admin round trip: one row per feature from its ITEM lines.
$t = Run-Test 'admin' 'admin_roundtrip::admin_roundtrip' 30 @{
    WARDEN_SBX_ROUNDTRIP = '1'; WARDEN_ROLLBACK_TEST = '1'; WARDEN_ROUNDTRIP_LOG = "$Out\admin-test-log.txt"
}
$items = @($t -split "`r?`n" | Where-Object { $_ -match '^ITEM\|' })
foreach ($l in $items) {
    $f = $l -split '\|', 4
    Row $f[1] $f[2] $f[3]
}
if ($items.Count -lt 30) { Row 'FAIL' 'admin round trip finished' "only $($items.Count) item lines (expected every feature); see roundtrip-admin.txt" }
$done = ($t -split "`r?`n" | Where-Object { $_ -match '^DONE: ' } | Select-Object -Last 1)
Row ($(if (Passed $t) { 'PASS' } else { 'FAIL' })) 'admin round trip test result' "$done $(($t -split "`r?`n" | Where-Object { $_ -match '^test result|panicked' }) -join ' / ')"

# 2. Earlier Sandbox round trips of changes the admin test doesn't make:
# a change made after Warden's is kept by the undo (security audit C3).
$c3 = @(
    @{ Name = 'startup-c3'; Test = 'startup::tests::e2e_startup_undo_keeps_a_later_switch'; Label = 'startup entry (current user): undo keeps a later switch, then disable and undo' },
    @{ Name = 'powerplan-c3'; Test = 'tweaks::tests::e2e_power_plan_revert_keeps_a_later_choice'; Label = 'power plan: revert keeps a later plan choice' }
)
foreach ($c in $c3) {
    $t = Run-Test $c.Name $c.Test 10 @{}
    Row ($(if (Passed $t) { 'PASS' } else { 'FAIL' })) $c.Label (($t -split "`r?`n" | Where-Object { $_ -match '^test result|panicked' }) -join ' / ')
}

Finish
