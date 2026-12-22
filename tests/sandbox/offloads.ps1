# "Restore offload defaults" (0.9.0). Runs INSIDE Windows Sandbox only: it
# turns offloads off on the Sandbox's network adapter, restarts it, and lets
# Warden's correction put them back and undo that. Never run this on a real PC.
# Needs networking on (offloads.wsb), so the Sandbox has its Hyper-V adapter.
# In: warden-tests.exe (the unit-test executable). Out: results-offloads.md.

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('offloads.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It changes and restarts a network adapter, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'; $In = 'C:\sbx\in'; $Pub = 'C:\Users\Public\wt'
$Results = "$Out\results-offloads.md"
New-Item -ItemType Directory -Force $Pub | Out-Null
"# Warden offloads Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
$script:fail = 0
function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress-offloads.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Check($name, [bool]$ok, $detail = '') {
    if (-not $ok) { $script:fail++ }
    Log ("- {0} **{1}** {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
}
function Section($t) { Log "`n## $t`n"; Step "== $t" }
function Finish {
    Section 'Summary'
    Log "- failures: $script:fail"
    "DONE failures=$script:fail" | Set-Content "$Out\done-offloads.txt" -Encoding utf8
    Start-Sleep 2
    shutdown /s /t 5
    exit
}
$Tests = "$Pub\warden-tests.exe"
Copy-Item "$In\warden-tests.exe" $Tests

$Class = 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}'
$Keys = '*IPChecksumOffloadIPv4', '*TCPChecksumOffloadIPv4', '*TCPChecksumOffloadIPv6', '*UDPChecksumOffloadIPv4', '*UDPChecksumOffloadIPv6', '*LsoV2IPv4', '*LsoV2IPv6'

# The adapter carrying the default route, and its driver key.
function Online {
    $deadline = (Get-Date).AddSeconds(120)
    while ((Get-Date) -lt $deadline) {
        $r = Get-NetRoute -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue | Sort-Object RouteMetric | Select-Object -First 1
        if ($r) {
            $a = Get-NetAdapter -InterfaceIndex $r.ifIndex -ErrorAction SilentlyContinue
            $ip = Get-NetIPAddress -InterfaceIndex $r.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue | Where-Object { $_.AddressState -eq 'Preferred' }
            if ($a -and $a.Status -eq 'Up' -and $ip) { return $a }
        }
        Start-Sleep 1
    }
    return $null
}
# "TYPE:value" for each keyword in the driver key ("absent" when not set).
function Raw($path) {
    $k = Get-Item -LiteralPath $path
    ($Keys | ForEach-Object {
        $names = $k.GetValueNames()
        if ($names -contains $_) { "$_=$($k.GetValueKind($_)):$($k.GetValue($_))" } else { "$_=absent" }
    }) -join '; '
}
function Value($path, $kw) {
    $k = Get-Item -LiteralPath $path
    if ($k.GetValueNames() -contains $kw) { "$($k.GetValueKind($kw)):$($k.GetValue($kw))" } else { 'absent' }
}

# ---------------------------------------------------------------------------
Section 'Environment'
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$admin = ([Security.Principal.WindowsPrincipal]$id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
Log "- account: $($id.Name); elevated administrator: $admin"
Log "- Windows: $([Environment]::OSVersion.VersionString)"
Check 'running elevated' $admin
$a = Online
Check 'network adapter up with a default route' ($null -ne $a) "$($a.Name) / $($a.InterfaceDescription) / $($a.InterfaceGuid)"
if (-not $a) { Finish }
$Key = (Get-ChildItem -LiteralPath $Class -ErrorAction SilentlyContinue | Where-Object {
        $_.PSChildName -match '^\d{4}$' -and (Get-ItemProperty -LiteralPath $_.PSPath -Name NetCfgInstanceId -ErrorAction SilentlyContinue).NetCfgInstanceId -eq $a.InterfaceGuid
    } | Select-Object -First 1).PSPath
Check 'driver key found' ($null -ne $Key) "$Key"
if (-not $Key) { Finish }
$defaults = @{}
foreach ($kw in $Keys) {
    $p = Get-ItemProperty -LiteralPath "$Key\Ndi\Params\$kw" -ErrorAction SilentlyContinue
    if ($p) { $defaults[$kw] = "$($p.default)"; Log "- $kw driver default: $($p.default)" } else { Log "- $kw not offered by this driver" }
}
Log "- driver key values at start: $(Raw $Key)"
Log "- Advanced properties: $((Get-NetAdapterAdvancedProperty -Name $a.Name -AllProperties -ErrorAction SilentlyContinue | Where-Object { $Keys -contains $_.RegistryKeyword } | ForEach-Object { "$($_.RegistryKeyword)=$($_.RegistryValue -join ',')" }) -join '; ')"

# ---------------------------------------------------------------------------
Section '1. Turn some offloads off (as a tweak pack would)'
# Only keywords whose driver default is on. One as REG_DWORD, to check that
# Warden keeps the type, the others as REG_SZ like Device Manager writes.
$on = @($Keys | Where-Object { $defaults.ContainsKey($_) -and $defaults[$_] -ne '' -and $defaults[$_] -ne '0' })
Check 'the driver has offloads that are on by default' ($on.Count -ge 2) ($on -join ', ')
if ($on.Count -lt 2) { Finish }
$offSz = @($on | Select-Object -First 2)
$offDw = @($on | Select-Object -Skip 2 -First 1)
# .NET, not Set-ItemProperty: the names start with "*".
$rk = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(($Key -replace '^.*HKEY_LOCAL_MACHINE\\', ''), $true)
foreach ($kw in $offSz) { $rk.SetValue($kw, '0', [Microsoft.Win32.RegistryValueKind]::String) }
foreach ($kw in $offDw) { $rk.SetValue($kw, 0, [Microsoft.Win32.RegistryValueKind]::DWord) }
$rk.Close()
Restart-NetAdapter -Name $a.Name -Confirm:$false
$a = Online
Check 'adapter back up after turning them off' ($null -ne $a)
if (-not $a) { Finish }
$before = Raw $Key
Log "- before Warden: $before"
foreach ($kw in $offSz) { Check "$kw off as text" ((Value $Key $kw) -eq 'String:0') (Value $Key $kw) }
foreach ($kw in $offDw) { Check "$kw off as a number" ((Value $Key $kw) -eq 'DWord:0') (Value $Key $kw) }
$untouched = @($Keys | Where-Object { $offSz -notcontains $_ -and $offDw -notcontains $_ })
$stats0 = Get-NetAdapterStatistics -Name $a.Name -ErrorAction SilentlyContinue

# ---------------------------------------------------------------------------
Section '2. Warden: apply (tweaks::apply), checked here, then revert (tweaks::revert)'
Remove-Item "$Pub\applied.txt", "$Pub\continue.txt" -ErrorAction SilentlyContinue
$env:WARDEN_SBX_OFFLOADS = '1'
$env:WARDEN_SBX_SYNC = $Pub
$p = Start-Process -FilePath $Tests -ArgumentList 'corrections::offload_tests::e2e_offloads_in_sandbox', '--exact', '--ignored', '--nocapture', '--test-threads=1' `
    -RedirectStandardOutput "$Out\offloads-e2e.txt" -RedirectStandardError "$Out\offloads-e2e-err.txt" -PassThru -NoNewWindow
$deadline = (Get-Date).AddSeconds(240)
while (-not (Test-Path "$Pub\applied.txt") -and -not $p.HasExited -and (Get-Date) -lt $deadline) { Start-Sleep 1 }
$applied = Test-Path "$Pub\applied.txt"
Check 'Warden applied the correction' $applied
if ($applied) {
    $a = Online
    Check 'adapter up again after Warden restarted it' ($null -ne $a)
    $mid = Raw $Key
    Log "- after apply: $mid"
    foreach ($kw in $offSz) { Check "$kw back to the driver default $($defaults[$kw]), still text" ((Value $Key $kw) -eq "String:$($defaults[$kw])") (Value $Key $kw) }
    foreach ($kw in $offDw) { Check "$kw back to the driver default $($defaults[$kw]), still a number" ((Value $Key $kw) -eq "DWord:$($defaults[$kw])") (Value $Key $kw) }
    $b0 = ($before -split '; '); $m0 = ($mid -split '; ')
    foreach ($kw in $untouched) {
        $x = $b0 | Where-Object { $_ -like "$kw=*" }; $y = $m0 | Where-Object { $_ -like "$kw=*" }
        Check "$kw untouched" ($x -eq $y) "$y"
    }
    $props = Get-NetAdapterAdvancedProperty -Name $a.Name -AllProperties -ErrorAction SilentlyContinue | Where-Object { ($offSz + $offDw) -contains $_.RegistryKeyword }
    Log "- Windows now shows: $(($props | ForEach-Object { "$($_.RegistryKeyword)=$($_.DisplayValue)" }) -join '; ')"
    $stats1 = Get-NetAdapterStatistics -Name $a.Name -ErrorAction SilentlyContinue
    Log "- received unicast packets before/after apply (a restart resets the counter): $($stats0.ReceivedUnicastPackets) / $($stats1.ReceivedUnicastPackets)"
    'go' | Set-Content "$Pub\continue.txt"
}
if (-not $p.WaitForExit(300000)) { try { $p.Kill() } catch {}; Log '- test process timed out' }
$t = (Get-Content "$Out\offloads-e2e.txt" -Raw) + (Get-Content "$Out\offloads-e2e-err.txt" -Raw)
Check 'e2e test passed' (($t -match 'test result: ok\. 1 passed') -and ($t -match 'E2E OFFLOADS PASS')) (($t -split "`n" | Where-Object { $_ -match '^test result|panicked' }) -join ' / ')
foreach ($l in ($t -split "`r?`n" | Where-Object { $_ -match '^(ADAPTER|BEFORE|APPLY|APPLIED|REVERT|REVERTED) ' })) { Log "  - ``$($l.Trim())``" }

# ---------------------------------------------------------------------------
Section '3. After the revert'
$a = Online
Check 'adapter up after the revert' ($null -ne $a)
$end = Raw $Key
Log "- after revert: $end"
Check 'every value and type exactly as before Warden' ($end -eq $before) $end

# ---------------------------------------------------------------------------
Section '4. A failed adapter restart is rolled back (apply, then revert)'
# The test binary makes the first restart of each step report a failure
# (test-only stand-in); the rollback writes and the second restart are real.
# Then again with the adapter really turned off by the failed restart: Warden
# has to turn it on again.
if ($end -eq $before) {
    $p = Start-Process -FilePath $Tests -ArgumentList 'corrections::offload_tests::e2e_offloads_restart_failure_in_sandbox', '--exact', '--ignored', '--nocapture', '--test-threads=1' `
        -RedirectStandardOutput "$Out\offloads-rollback.txt" -RedirectStandardError "$Out\offloads-rollback-err.txt" -PassThru -NoNewWindow
    if (-not $p.WaitForExit(900000)) { try { $p.Kill() } catch {}; Log '- rollback test process timed out' }
    $t = (Get-Content "$Out\offloads-rollback.txt" -Raw) + (Get-Content "$Out\offloads-rollback-err.txt" -Raw)
    Check 'rollback e2e test passed' (($t -match 'test result: ok\. 1 passed') -and ($t -match 'E2E OFFLOADS ROLLBACK PASS')) (($t -split "`n" | Where-Object { $_ -match '^test result|panicked' }) -join ' / ')
    # The first line follows libtest's "test <name> ... " on the same line.
    foreach ($l in ($t -split "`r?`n" | Where-Object { $_ -match '(^|\.\.\. )(RBAPPLY|RBREVERT|RBLINK|RBOFFAPPLY|RBOFFREVERT) ' })) { Log "  - ``$(($l -replace '^.*?\.\.\. ', '').Trim())``" }
    $a = Online
    Check 'adapter up after the rollback steps' ($null -ne $a)
    $end2 = Raw $Key
    Log "- after the rollback steps: $end2"
    Check 'every value and type exactly as before Warden (after the rollback steps)' ($end2 -eq $before) $end2
} else {
    Check 'rollback step skipped: the round trip did not end as it began' $false
}

Finish
