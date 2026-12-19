# DLL planting check. Runs INSIDE Windows Sandbox only (started by
# dll-planting-host.ps1 with dll-planting.wsb).
#
# For each candidate DLL name, copies one exe into a fresh folder under
# Downloads together with marker.dll renamed to that name, starts the exe from
# there (working directory = that folder too) and looks for signs the planted
# copy was used:
#   - marker.dll's DllMain wrote C:\Users\Public\dllplant\loaded-<name>-by-<exe>.txt
#     (a DLL loaded at run time by name, or one the loader mapped and initialised);
#   - the process ended with a loader status (entry point / DLL not found,
#     bad image, DLL init failed): the loader picked the planted copy for a
#     static import, found none of the functions it needed and gave up before
#     any DllMain ran;
#   - the planted file shows in the running process's module list.
# Each exe runs twice: the hardened build (warden.exe, warden-setup.exe) and
# the control built from the commit before the hardening (warden-base.exe,
# warden-setup-base.exe). The control shows the test can see a planted DLL at
# all; the hardened build must never use one. Last, each hardened exe runs once
# with every candidate planted at the same time (warden.exe also with
# --helper, which exits at once without its pipe arguments).
#
# In (C:\sbx\in): the four exes, marker.dll, this script.
# Out (C:\sbx\out): results-dll-planting.md, progress-dll-planting.txt,
# done-dll-planting.txt last.

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('dll-planting.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It plants DLLs and runs Warden elevated, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$In = 'C:\sbx\in'
$Out = 'C:\sbx\out'
$Results = "$Out\results-dll-planting.md"
$Markers = 'C:\Users\Public\dllplant'
$Root = 'C:\Users\WDAGUtilityAccount\Downloads\plant'
New-Item -ItemType Directory -Force $Markers, $Root | Out-Null
"# Warden DLL planting Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
$script:fail = 0

function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress-dll-planting.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }

# Loader failures must end the process with a status code instead of a
# "System Error" box that waits for a click; child processes inherit this.
Add-Type -Namespace Plant -Name Native -MemberDefinition '[DllImport("kernel32.dll")] public static extern uint SetErrorMode(uint mode);'
[void][Plant.Native]::SetErrorMode(0x0001 -bor 0x0002)  # SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX

# Static imports of warden.exe / warden-setup.exe that are not KnownDLLs
# (objdump -p, 2026-12-19), then names commonly loaded at run time by name
# (by Windows itself or by eframe/winit/glutin/accesskit). The control run
# shows which of them a planted copy actually reaches.
$Candidates = @(
    'opengl32.dll', 'dwmapi.dll', 'uxtheme.dll',
    'uiautomationcore.dll', 'wevtapi.dll', 'wlanapi.dll', 'pdh.dll', 'powrprof.dll', 'iphlpapi.dll',
    'cfgmgr32.dll', 'userenv.dll', 'bcrypt.dll', 'comctl32.dll',
    'version.dll', 'cryptsp.dll', 'cryptbase.dll', 'winmm.dll', 'dxgi.dll', 'd3d11.dll',
    'textinputframework.dll', 'propsys.dll', 'profapi.dll', 'dbghelp.dll', 'windows.storage.dll'
)
# Loader statuses that mean "the planted copy was chosen for a static import".
$LoaderStatus = @{
    0xC0000139 = 'STATUS_ENTRYPOINT_NOT_FOUND'; 0xC0000135 = 'STATUS_DLL_NOT_FOUND'
    0xC000007B = 'STATUS_INVALID_IMAGE_FORMAT'; 0xC0000142 = 'STATUS_DLL_INIT_FAILED'
    0xC0000138 = 'STATUS_ORDINAL_NOT_FOUND'
}

function Stop-Plant {
    Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($Root, 'OrdinalIgnoreCase') } |
        ForEach-Object { Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 500
}

# One run: $exe copied as its own name into a fresh folder with $names planted.
# Returns a hashtable: used (bool), why (text), alive, exit.
$script:n = 0
function Invoke-Trial([string]$exe, [string]$runAs, [string[]]$names, [string]$argline) {
    Stop-Plant
    $script:n++
    $dir = Join-Path $Root ("{0:D3}" -f $script:n)
    New-Item -ItemType Directory -Force $dir | Out-Null
    $target = Join-Path $dir $runAs
    Copy-Item -LiteralPath (Join-Path $In $exe) $target
    foreach ($nm in $names) { Copy-Item -LiteralPath "$In\marker.dll" (Join-Path $dir $nm) }
    Get-ChildItem $Markers -Filter "loaded-*-by-$runAs.txt" -ErrorAction SilentlyContinue | Remove-Item -Force
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = $target; $psi.Arguments = $argline; $psi.WorkingDirectory = $dir; $psi.UseShellExecute = $false
    $p = [Diagnostics.Process]::Start($psi)
    $deadline = (Get-Date).AddSeconds(8)
    while (-not $p.HasExited -and (Get-Date) -lt $deadline) {
        if (Get-ChildItem $Markers -Filter "loaded-*-by-$runAs.txt" -ErrorAction SilentlyContinue) { break }
        Start-Sleep -Milliseconds 250
    }
    $why = @()
    $alive = -not $p.HasExited
    $exit = $null
    if ($alive) {
        $planted = @($p.Modules | Where-Object { $_.FileName -and $_.FileName.StartsWith($dir, 'OrdinalIgnoreCase') -and $_.FileName -ne $target })
        foreach ($m in $planted) { $why += "module $($m.FileName)" }
    } else {
        $exit = $p.ExitCode  # NTSTATUS as a signed int, like the keys below
        if ($LoaderStatus.ContainsKey($exit)) { $why += "exit {0:X8} {1}" -f $exit, $LoaderStatus[$exit] }
    }
    Start-Sleep -Milliseconds 300
    foreach ($f in @(Get-ChildItem $Markers -Filter "loaded-*-by-$runAs.txt" -ErrorAction SilentlyContinue)) { $why += "marker $($f.Name)" }
    Stop-Plant
    @{ used = ($why.Count -gt 0); why = ($why -join '; '); alive = $alive; exit = $exit }
}

function State($r) { if ($r.alive) { 'running' } else { 'exit {0:X8}' -f $r.exit } }

$pairs = @(
    @{ hard = 'warden.exe'; base = 'warden-base.exe'; runAs = 'warden.exe' },
    @{ hard = 'warden-setup.exe'; base = 'warden-setup-base.exe'; runAs = 'Warden-Setup-0.8.4.exe' }
)
foreach ($f in 'warden.exe', 'warden-base.exe', 'warden-setup.exe', 'warden-setup-base.exe', 'marker.dll') {
    Log ("- in: {0} {1}" -f $f, (Get-FileHash "$In\$f").Hash)
}

$controlSeen = 0
foreach ($pair in $pairs) {
    Log "`n## $($pair.hard) (control: $($pair.base)), run as $($pair.runAs) from Downloads`n"
    Log '| planted | control (no hardening) | hardened | result |'
    Log '|---|---|---|---|'
    foreach ($nm in $Candidates) {
        Step "$($pair.hard) $nm"
        $c = Invoke-Trial $pair.base $pair.runAs @($nm) ''
        $h = Invoke-Trial $pair.hard $pair.runAs @($nm) ''
        if ($c.used) { $controlSeen++ }
        $res = if ($h.used) { $script:fail++; 'FAIL' } elseif ($c.used) { 'PASS (blocked)' } else { 'pass (not reached by control either)' }
        $cs = if ($c.used) { "USED: $($c.why)" } else { "not used ($(State $c))" }
        $hs = if ($h.used) { "USED: $($h.why)" } else { "not used ($(State $h))" }
        Log "| $nm | $cs | $hs | $res |"
    }
}

Log "`n## Every candidate planted at once (hardened builds)`n"
foreach ($t in @(@{ exe = 'warden.exe'; runAs = 'warden.exe'; argline = '' }, @{ exe = 'warden.exe'; runAs = 'warden.exe'; argline = '--helper' },
                 @{ exe = 'warden-setup.exe'; runAs = 'Warden-Setup-0.8.4.exe'; argline = '' })) {
    Step "all at once: $($t.exe) $($t.argline)"
    $r = Invoke-Trial $t.exe $t.runAs $Candidates $t.argline
    if ($r.used) { $script:fail++ }
    Log ("- {0} **{1} {2}** {3}" -f $(if ($r.used) { 'FAIL' } else { 'PASS' }), $t.exe, $t.argline, $(if ($r.used) { "USED: $($r.why)" } else { "no planted DLL used ($(State $r))" }))
}

Log "`n## Summary`n"
if ($controlSeen -eq 0) {
    Log "- INCONCLUSIVE: the control builds never used a planted DLL, so this run can't show the hardening works."
    $script:fail++
}
Log "- control runs that used a planted DLL: $controlSeen"
Log "- failures: $script:fail"
Log ("- overall: **{0}**" -f $(if ($script:fail -eq 0) { 'PASS' } else { 'FAIL' }))
Step 'done'
Set-Content "$Out\done-dll-planting.txt" 'done' -Encoding utf8
