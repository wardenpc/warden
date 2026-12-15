# A2 (administrator helper) checks. Runs INSIDE Windows Sandbox only: it
# installs Warden, creates a local account and changes HKLM values.
# Never run this on a real PC.

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('a2.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It installs Warden, creates a local account and changes HKLM values, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'
$In = 'C:\sbx\in'
$Results = "$Out\results-a2.md"
$Pub = 'C:\Users\Public\wt'
$E2E = "$Pub\e2e"
New-Item -ItemType Directory -Force $Pub, $E2E | Out-Null
"# Warden A2 Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
$script:fail = 0

function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress-a2.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Check($name, [bool]$ok, $detail = '') {
    if (-not $ok) { $script:fail++ }
    Log ("- {0} **{1}** {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
}
function Section($t) { Log "`n## $t`n"; Step "== $t" }
function Passed($t) { ($t -match "test result: ok\. [1-9][0-9]* passed") -and ($t -cnotmatch "test result: FAILED") -and ($t -cnotmatch "\.\.\. FAILED") }
function E2ELines($text) {
    foreach ($l in ($text -split "`r?`n" | Where-Object { $_ -match '^E2E (PASS|FAIL) ' })) {
        $ok = $l -match '^E2E PASS '
        Check ($l -replace '^E2E (PASS|FAIL) ', '' -replace ':.*$', '') $ok ("``" + ($l -replace '^E2E (PASS|FAIL) [^:]*: ?', '') + "``")
    }
}
function TreeHash($dir) {
    if (-not (Test-Path $dir)) { return 'absent' }
    ((Get-ChildItem $dir -Recurse -Force -File | Sort-Object FullName | ForEach-Object { $_.FullName + '=' + (Get-FileHash $_.FullName).Hash }) -join ';')
}

$App = "$env:ProgramFiles\Warden"
$Exe = "$App\warden.exe"
$Tests = "$Pub\warden-tests.exe"
$Gd = 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers'

# ---------------------------------------------------------------------------
Section 'Environment'
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$admin = ([Security.Principal.WindowsPrincipal]$id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
Log "- account: $($id.Name); elevated administrator: $admin; UAC EnableLUA: $((Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System').EnableLUA)"
Log "- Windows: $([Environment]::OSVersion.VersionString)"
$pw = 'Wt!' + [guid]::NewGuid().ToString('N') + 'a9Z'
net user wtest $pw /add /y | Out-Null
Start-Service seclogon -ErrorAction SilentlyContinue
$sec = ConvertTo-SecureString $pw -AsPlainText -Force
Check 'standard account wtest is not an administrator' (-not ((net localgroup Administrators) -match '^wtest$'))
Copy-Item "$In\warden-tests.exe" $Tests
icacls $Pub /grant 'wtest:(OI)(CI)M' | Out-Null

function StartAs($file, $arguments, $envs = @{}) {
    $si = New-Object Diagnostics.ProcessStartInfo
    $si.FileName = $file; $si.Arguments = $arguments
    $si.UserName = 'wtest'; $si.Password = $sec; $si.Domain = $env:COMPUTERNAME
    $si.LoadUserProfile = $true; $si.UseShellExecute = $false
    $si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true
    $si.WorkingDirectory = $Pub
    foreach ($k in $envs.Keys) { $si.EnvironmentVariables[$k] = $envs[$k] }
    $p = [Diagnostics.Process]::Start($si)
    return @{ P = $p; O = $p.StandardOutput.ReadToEndAsync(); E = $p.StandardError.ReadToEndAsync() }
}
function Finish($h, $ms, $tag) {
    if (-not $h.P.WaitForExit($ms)) { try { $h.P.Kill() } catch {}; $t = 'TIMEOUT ' } else { $t = '' }
    $t += $h.O.Result + $h.E.Result
    $t | Set-Content "$Out\$tag.txt" -Encoding utf8
    return @{ Text = $t; Code = $(if ($h.P.HasExited) { $h.P.ExitCode } else { 'killed' }) }
}
function RunAdmin($file, $arguments, $envs = @{}, $ms = 300000, $tag) {
    $si = New-Object Diagnostics.ProcessStartInfo
    $si.FileName = $file; $si.Arguments = $arguments; $si.UseShellExecute = $false
    $si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true
    foreach ($k in $envs.Keys) { $si.EnvironmentVariables[$k] = $envs[$k] }
    $p = [Diagnostics.Process]::Start($si)
    return Finish @{ P = $p; O = $p.StandardOutput.ReadToEndAsync(); E = $p.StandardError.ReadToEndAsync() } $ms $tag
}

# ---------------------------------------------------------------------------
Section '1. Helper and pipe unit tests, administrator and standard user'
$r = RunAdmin $Tests 'helper:: elevated:: --test-threads=1 --nocapture' @{} 300000 'a2-tests-admin'
Check 'administrator: helper/elevated tests pass' (Passed $r.Text) (($r.Text -split "`n" | Select-String 'test result').Line)
Check 'administrator: the production pipe access list admits an elevated process' ($r.Text -match 'elevated: connected')
$h = StartAs $Tests 'helper:: elevated:: --test-threads=1 --nocapture'
$r = Finish $h 300000 'a2-tests-standard'
Check 'standard user: helper/elevated tests pass' (Passed $r.Text) (($r.Text -split "`n" | Select-String 'test result').Line)
Check 'standard user: denied by the production pipe access list' ($r.Text -match 'unelevated: .*error 5')
Check 'standard user: the pipe owner is denied WRITE_DAC (OW entry)' ($r.Text -match 'owner rights: WRITE_DAC denied')

# ---------------------------------------------------------------------------
Section '2. Install'
$p = Start-Process "$In\Warden-Setup.exe" -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru
Check 'silent install' ($p.ExitCode -eq 0 -and (Test-Path $Exe)) "exit $($p.ExitCode)"
Check 'protected store set up' (Test-Path 'C:\ProgramData\Warden\machine-backup.json')
Set-ItemProperty $Gd -Name HwSchMode -Value 1 -Type DWord
$adminData = "$env:LOCALAPPDATA\Warden"
$adminBefore = TreeHash $adminData
Log "- administrator's per-user Warden folder before: $(if ($adminBefore -eq 'absent') { 'absent' } else { 'present' })"

# ---------------------------------------------------------------------------
Section '3. Window as a standard user, real helper elevated as the administrator'
Remove-Item "$E2E\*" -Force -ErrorAction SilentlyContinue
$win = StartAs $Tests 'helper::tests::e2e_window_as_standard_user --exact --ignored --nocapture --test-threads=1' @{ WARDEN_E2E_DIR = $E2E }
$deadline = (Get-Date).AddSeconds(60)
while (-not (Test-Path "$E2E\window.txt") -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
$tok, $wpid = (Get-Content "$E2E\window.txt" -ErrorAction SilentlyContinue) -split ' '
Check 'window created its pipe and named it' ($tok -match '^[0-9a-f]{32}$') "$tok $wpid"
$helper = Start-Process $Exe -ArgumentList "--helper $tok $wpid" -PassThru
"$($helper.Id)" | Set-Content "$E2E\helper.pid" -Encoding ascii
$r = Finish $win 300000 'a2-e2e-window'
E2ELines $r.Text
Check 'window test passed' (Passed $r.Text) (($r.Text -split "`n" | Select-String 'test result').Line)
$helperDone = $helper.WaitForExit(30000)
Check 'helper exited when the session ended' $helperDone "exit $(if ($helperDone) { $helper.ExitCode })"
Check "administrator's per-user Warden files unchanged by the helper" ((TreeHash $adminData) -eq $adminBefore)
$wtestData = 'C:\Users\wtest\AppData\Local\Warden'
Check "standard user's Warden folder not created by the helper" (-not (Test-Path "$wtestData\history.json") -and -not (Test-Path "$wtestData\backup.json"))

# ---------------------------------------------------------------------------
Section '3b. More helper operations end to end (audit T-06)'
# Same set-up as section 3, second session: the Widgets policy, a second
# debloat service, game priority (both levels, Forget, Remove), an all-users
# startup entry, DNS and the read-only component store check. The test
# applies each, reads the machine state, restores it and reads it again; this
# script checks the same state independently before and after.
$Dsh = 'HKLM:\SOFTWARE\Policies\Microsoft\Dsh'
$Wisvc = 'HKLM:\SYSTEM\CurrentControlSet\Services\wisvc'
$RunM = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run'
$ApprM = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$Ifeo = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\wardene2e-t06.exe'
function T06State {
    $w = (Get-ItemProperty $Dsh -Name AllowNewsAndInterests -ErrorAction SilentlyContinue).AllowNewsAndInterests
    $s = Get-ItemProperty $Wisvc -ErrorAction SilentlyContinue
    $a = (Get-ItemProperty $ApprM -Name WardenE2E -ErrorAction SilentlyContinue).WardenE2E
    $d = @(Get-DnsClientServerAddress -ErrorAction SilentlyContinue | ForEach-Object { "$($_.InterfaceIndex)/$($_.AddressFamily)=$($_.ServerAddresses -join ',')" }) -join ' '
    "widgets=$w; wisvc=$($s.Start)/$($s.DelayedAutostart); approved=$(if ($null -eq $a) { 'absent' } else { [BitConverter]::ToString($a) }); ifeo=$(Test-Path $Ifeo); dns=$d"
}
$runHad = $null -ne (Get-ItemProperty $RunM -Name WardenE2E -ErrorAction SilentlyContinue)
$apprHad = $null -ne (Get-ItemProperty $ApprM -Name WardenE2E -ErrorAction SilentlyContinue)
Check '(set-up) no WardenE2E startup entry before' (-not $runHad -and -not $apprHad)
try {
    Set-ItemProperty $RunM -Name WardenE2E -Value "$env:windir\System32\notepad.exe" -Type String
    $t06Before = T06State
    Log "- machine state before: ``$t06Before``"
    Remove-Item "$E2E\*" -Force -ErrorAction SilentlyContinue
    $win = StartAs $Tests 'helper::tests::e2e_window_more_operations --exact --ignored --nocapture --test-threads=1' @{ WARDEN_E2E_DIR = $E2E }
    $deadline = (Get-Date).AddSeconds(60)
    while (-not (Test-Path "$E2E\window.txt") -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
    $tok, $wpid = (Get-Content "$E2E\window.txt" -ErrorAction SilentlyContinue) -split ' '
    Check 'T-06 window created its pipe and named it' ($tok -match '^[0-9a-f]{32}$') "$tok $wpid"
    $helper = Start-Process $Exe -ArgumentList "--helper $tok $wpid" -PassThru
    "$($helper.Id)" | Set-Content "$E2E\helper.pid" -Encoding ascii
    $r = Finish $win 600000 'a2-e2e-t06'
    E2ELines $r.Text
    # Every expected step must have reported PASS: a test that stops early
    # (panic, timeout) can't pass by printing fewer lines.
    foreach ($want in @(
            'debloat, Widgets policy set (AllowNewsAndInterests = 0) through the helper',
            'debloat, Widgets policy restored exactly',
            'debloat, Windows Insider Service set to Disabled through the helper',
            'debloat, Windows Insider Service restored exactly',
            'debloat, a service that isn''t installed is refused, no key created',
            'priority, High set through the helper (CpuPriorityClass = 3)',
            'priority, changed to Above normal (CpuPriorityClass = 6)',
            'priority, Forget refused while Warden''s setting is in place',
            'priority, removed, value and the keys Warden created gone',
            'priority, Forget after Remove finds nothing to forget',
            'startup, all-users entry disabled through the helper',
            'startup, enabling it again puts the original switch back exactly',
            'startup, Restore puts the original switch back exactly',
            'repair, component store check ran in the helper, result came back')) {
        Check "T-06 step reported PASS: $want" ($r.Text -match ('(?m)^E2E PASS ' + [regex]::Escape($want) + ':'))
    }
    Check 'T-06 DNS step reported PASS (changed and restored, or refused cleanly without a network)' ($r.Text -match '(?m)^E2E PASS DNS, (restored exactly|no network adapter, refused cleanly, nothing changed):')
    Check 'T-06 window test passed' (Passed $r.Text) (($r.Text -split "`n" | Select-String 'test result').Line)
    $helperDone = $helper.WaitForExit(30000)
    Check 'T-06 helper exited when the session ended' $helperDone "exit $(if ($helperDone) { $helper.ExitCode })"
    $t06After = T06State
    Check 'T-06 machine state after exactly as before (checked by PowerShell)' ($t06After -eq $t06Before) "``$t06After``"
} finally {
    Remove-ItemProperty $RunM -Name WardenE2E -ErrorAction SilentlyContinue
    if (-not $apprHad) { Remove-ItemProperty $ApprM -Name WardenE2E -ErrorAction SilentlyContinue }
    Check '(clean-up) WardenE2E startup entry removed' ($null -eq (Get-ItemProperty $RunM -Name WardenE2E -ErrorAction SilentlyContinue))
}

# ---------------------------------------------------------------------------
Section '4. Helper started wrongly'
$h = StartAs $Exe "--helper $tok $wpid"
$r = Finish $h 30000 'a2-helper-as-standard'
Check 'started unelevated: refuses (exit 20)' ($r.Code -eq 20) "exit $($r.Code)"
foreach ($c in @(
        @('--helper', 21, 'no token'),
        @('--helper xyz 1', 21, 'bad token'),
        @('--helper ../../x 1', 21, 'path as token'),
        @('--helper 0123456789abcdef0123456789abcdef notapid', 21, 'bad pid'),
        @('--helper 0123456789abcdef0123456789abcdef 4 extra', 21, 'extra argument'),
        @('--helper 0123456789abcdef0123456789abcdef 4', 22, 'no such pipe'))) {
    $r = RunAdmin $Exe $c[0] @{} 30000 'a2-helper-args'
    Check "elevated with $($c[2]): exits $($c[1])" ($r.Code -eq $c[1]) "exit $($r.Code)"
}
$r = RunAdmin $Exe "--helper 0123456789abcdef0123456789abcdef 4" @{ WARDEN_TEST_INSTANCE = '1' } 30000 'a2-helper-testenv'
Check 'elevated with the test-store override set: refuses (exit 21)' ($r.Code -eq 21) "exit $($r.Code)"

# ---------------------------------------------------------------------------
Section '5. Real launch path (ShellExecuteEx runas)'
$r = RunAdmin $Tests 'helper::tests::e2e_client_launch --exact --ignored --nocapture' @{ WARDEN_E2E_EXE = $Exe } 300000 'a2-e2e-launch'
E2ELines $r.Text
Check 'launch test passed' (Passed $r.Text)
$h = StartAs $Tests 'helper::tests::e2e_client_launch_unelevated_fails_cleanly --exact --ignored --nocapture' @{ WARDEN_E2E_EXE = $Exe }
$r = Finish $h 180000 'a2-e2e-launch-standard'
E2ELines $r.Text
Check 'standard user: launch returns (no hang)' ($r.Text -notmatch '^TIMEOUT') "exit $($r.Code)"
Start-Sleep 2
$left = @(Get-Process warden -ErrorAction SilentlyContinue)
Check 'no helper left running' ($left.Count -eq 0) (($left | ForEach-Object { $_.Id }) -join ',')
Check 'HwSchMode back to its original value' ((Get-ItemProperty $Gd -Name HwSchMode).HwSchMode -eq 1)

# ---------------------------------------------------------------------------
Section '6. Uninstall'
$p = Start-Process "$App\unins000.exe" -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -PassThru
$done = $p.WaitForExit(180000)
Check 'silent uninstall finished' ($done -and -not (Test-Path $Exe))

Section 'Summary'
Log "- failures: $script:fail"
"DONE failures=$script:fail" | Set-Content "$Out\done.txt" -Encoding utf8
Start-Sleep 2
shutdown /s /t 5
