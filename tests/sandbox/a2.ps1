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
# Overwrite an installed warden.exe in place (keeps its place and permissions).
# Any Warden still running from that file (a helper or window left from an
# earlier step) is stopped first, and a briefly locked file is retried.
function Write-ExeBytes([string]$Path, [byte[]]$Bytes) {
    Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Path } | Stop-Process -Force -ErrorAction SilentlyContinue
    for ($i = 0; $i -lt 20; $i++) {
        try { [IO.File]::WriteAllBytes($Path, $Bytes); return } catch { Start-Sleep -Milliseconds 500 }
    }
    [IO.File]::WriteAllBytes($Path, $Bytes)
}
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
# A window-side check run by warden.exe --e2e-window: finished and no step failed.
function E2EOk($t) { ($t -match '(?m)^E2E RESULT ok') -and ($t -cnotmatch '(?m)^E2E FAIL ') }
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
# Sandbox-only build of warden.exe (`cargo build --release --features e2e-window
# --target-dir target/e2e`), put in place of the installed one for the working
# sessions; see section 3a.
$Release = "$Pub\warden-release.exe"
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
Section '3a. A window that isn''t warden.exe is refused by the installed helper'
# The helper serves only a window running its own program file (0.8.2). The
# unit-test executable plays a program that made its own pipe and named
# itself on the helper's command line; the release helper must exit 22
# without reading a request.
Remove-Item "$E2E\*" -Force -ErrorAction SilentlyContinue
$win = StartAs $Tests 'helper::tests::e2e_foreign_window_refused --exact --ignored --nocapture --test-threads=1' @{ WARDEN_E2E_DIR = $E2E }
$deadline = (Get-Date).AddSeconds(60)
while (-not (Test-Path "$E2E\window.txt") -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
$tok, $wpid = (Get-Content "$E2E\window.txt" -ErrorAction SilentlyContinue) -split ' '
Check 'foreign window created its pipe and named it' ($tok -match '^[0-9a-f]{32}$') "$tok $wpid"
$helper = Start-Process $Exe -ArgumentList "--helper $tok $wpid" -PassThru
$helperDone = $helper.WaitForExit(30000)
Check 'release helper refuses a window that isn''t warden.exe (exit 22)' ($helperDone -and $helper.ExitCode -eq 22) "exit $(if ($helperDone) { $helper.ExitCode })"
$r = Finish $win 120000 'a2-e2e-foreign'
E2ELines $r.Text
Check 'foreign window test passed' (Passed $r.Text) (($r.Text -split "`n" | Select-String 'test result').Line)
$r = RunAdmin $Tests 'helper::tests::e2e_client_launch --exact --ignored --nocapture' @{ WARDEN_E2E_EXE = $Exe } 300000 'a2-e2e-launch-foreign'
Check 'release helper launched by the test executable serves nothing' (-not (Passed $r.Text) -and ($r.Text -notmatch '(?m)^E2E PASS launched helper applied hags')) "``$(($r.Text -split "`n" | Select-String 'launched helper|test result').Line -join ' / ')``"
Check 'HwSchMode unchanged by the refused windows' ((Get-ItemProperty $Gd -Name HwSchMode).HwSchMode -eq 1)

# The working sessions need a window that is warden.exe itself: the
# Sandbox-only build (`--features e2e-window`, window-side checks only) is
# put in place of the installed warden.exe, so window and helper are the same
# file, as in normal use. The release warden.exe is put back for section 4.
Copy-Item $Exe $Release -Force
# Written into the existing file, so it keeps its place and permissions.
Write-ExeBytes $Exe ([IO.File]::ReadAllBytes("$In\warden-e2e.exe"))
Check '(set-up) Sandbox build of warden.exe in place' ((Get-FileHash $Exe).Hash -eq (Get-FileHash "$In\warden-e2e.exe").Hash)


# ---------------------------------------------------------------------------
Section '3. Window (warden.exe) as a standard user, real helper elevated as the administrator'
Remove-Item "$E2E\*" -Force -ErrorAction SilentlyContinue
$win = StartAs $Exe '--e2e-window window-as-standard-user' @{ WARDEN_E2E_DIR = $E2E }
$deadline = (Get-Date).AddSeconds(60)
while (-not (Test-Path "$E2E\window.txt") -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
$tok, $wpid = (Get-Content "$E2E\window.txt" -ErrorAction SilentlyContinue) -split ' '
Check 'window created its pipe and named it' ($tok -match '^[0-9a-f]{32}$') "$tok $wpid"
$helper = Start-Process $Exe -ArgumentList "--helper $tok $wpid" -PassThru
"$($helper.Id)" | Set-Content "$E2E\helper.pid" -Encoding ascii
$r = Finish $win 300000 'a2-e2e-window'
E2ELines $r.Text
Check 'window check passed' (E2EOk $r.Text) (($r.Text -split "`n" | Select-String 'E2E RESULT').Line)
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
    $win = StartAs $Exe '--e2e-window window-more-operations' @{ WARDEN_E2E_DIR = $E2E }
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
    Check 'T-06 window check passed' (E2EOk $r.Text) (($r.Text -split "`n" | Select-String 'E2E RESULT').Line)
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
Section '3c. Real launch path (ShellExecuteEx runas), from warden.exe'
$r = RunAdmin $Exe '--e2e-window client-launch' @{} 300000 'a2-e2e-launch'
E2ELines $r.Text
Check 'launch check passed' (E2EOk $r.Text)
$h = StartAs $Exe '--e2e-window client-launch-unelevated-fails-cleanly'
$r = Finish $h 180000 'a2-e2e-launch-standard'
E2ELines $r.Text
Check 'standard user: launch returns (no hang)' ($r.Text -notmatch '^TIMEOUT') "exit $($r.Code)"
Start-Sleep 2
$left = @(Get-Process warden -ErrorAction SilentlyContinue)
Check 'no helper left running' ($left.Count -eq 0) (($left | ForEach-Object { $_.Id }) -join ',')
Check 'HwSchMode back to its original value' ((Get-ItemProperty $Gd -Name HwSchMode).HwSchMode -eq 1)
Write-ExeBytes $Exe ([IO.File]::ReadAllBytes($Release))
Check '(clean-up) release warden.exe back in place' ((Get-FileHash $Exe).Hash -eq (Get-FileHash $Release).Hash)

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
Section '6. Uninstall'
$p = Start-Process "$App\unins000.exe" -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -PassThru
$done = $p.WaitForExit(180000)
Check 'silent uninstall finished' ($done -and -not (Test-Path $Exe))

Section 'Summary'
Log "- failures: $script:fail"
"DONE failures=$script:fail" | Set-Content "$Out\done.txt" -Encoding utf8
Start-Sleep 2
shutdown /s /t 5
