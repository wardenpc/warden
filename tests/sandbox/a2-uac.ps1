# UAC-on checks. Phase 1 (LogonCommand, elevated, UAC still off): install,
# create the standard account, register the phase-2 task, turn UAC on, restart.
# Phase 2 (task at sign-in, run with highest rights): an unelevated
# administrator window (prompt auto-approved) and a standard user (prompt
# auto-refused, or recorded if Windows shows it anyway).
# Runs INSIDE Windows Sandbox only. Never run this on a real PC.
#
# Scored like the other Sandbox scripts: every check is PASS or FAIL in
# results-uac.md, phase-1 failures carry over to phase 2 (C:\uac-phase1-failures.txt),
# and phase 2 writes "DONE failures=N" to done.txt. No done.txt means the run did
# not finish (count it as failed). A test run with "0 passed" is a FAIL.
param([switch]$Phase2)

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('a2-uac.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It installs Warden, creates a local account, turns UAC on and restarts the PC, so it only runs inside Windows Sandbox. Nothing was changed.')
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
$Out = 'C:\sbx\out'; $Pub = 'C:\Users\Public\wt'
$Results = "$Out\results-uac.md"
$CarryFile = 'C:\uac-phase1-failures.txt'
function Step($t) { Add-Content "$Out\uac.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Log($t) { Add-Content $Results $t -Encoding utf8; Step $t }
$script:fail = 0
function Check($name, [bool]$ok, $detail = '') {
    if (-not $ok) { $script:fail++ }
    Log ("- {0} **{1}** {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
}
function Section($t) { Log "`n## $t`n" }
# At least one test ran and none failed: "0 passed" is not a pass.
function Passed($t) { ($t -match "test result: ok\. [1-9][0-9]* passed") -and ($t -cnotmatch "test result: FAILED") -and ($t -cnotmatch "\.\.\. FAILED") }
# A window-side check run by warden.exe --e2e-window: finished and no step failed.
function E2EOk($t) { ($t -match '(?m)^E2E RESULT ok') -and ($t -cnotmatch '(?m)^E2E FAIL ') }
function E2ELines($text) {
    foreach ($l in ($text -split "`r?`n" | Where-Object { $_ -match '^E2E (PASS|FAIL) ' })) {
        $ok = $l -match '^E2E PASS '
        Check ($l -replace '^E2E (PASS|FAIL) ', '' -replace ':.*$', '') $ok ("``" + ($l -replace '^E2E (PASS|FAIL) [^:]*: ?', '') + "``")
    }
}
# A check line the test must have printed as PASS (a missing line is a failure,
# so a test that stopped early or was skipped can't pass by saying nothing).
function Required($text, $label) {
    Check "reported: $label" ($text -match ('(?m)^E2E PASS ' + [regex]::Escape($label) + ':'))
}
$Sys = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'
$Gd = 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers'
$Exe = "$env:ProgramFiles\Warden\warden.exe"
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$elev = ([Security.Principal.WindowsPrincipal]$id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

if (-not $Phase2) {
    if (Test-Path 'C:\uac-phase1.done') { Step "logon command after restart (elevated=$elev): nothing to do"; exit }
    Remove-Item "$Out\done.txt" -Force -ErrorAction SilentlyContinue
    "# Warden UAC-on Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
    Section 'Phase 1 (UAC off, elevated)'
    Check 'phase 1 runs elevated' $elev "account $($id.Name)"
    $p = Start-Process 'C:\sbx\in\Warden-Setup.exe' -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru
    Check 'silent install' ($p.ExitCode -eq 0 -and (Test-Path $Exe)) "exit $($p.ExitCode)"
    # The helper serves only a window running its own program file, so the
    # administrator's window must be warden.exe itself: the Sandbox-only build
    # (`--features e2e-window`) goes in place of the installed one.
    Write-ExeBytes $Exe ([IO.File]::ReadAllBytes('C:\sbx\in\warden-e2e.exe'))
    Check 'Sandbox build of warden.exe in place' ((Get-FileHash $Exe).Hash -eq (Get-FileHash 'C:\sbx\in\warden-e2e.exe').Hash)
    New-Item -ItemType Directory -Force $Pub | Out-Null
    Copy-Item 'C:\sbx\in\warden-tests.exe' "$Pub\warden-tests.exe"
    Check 'test binary copied' (Test-Path "$Pub\warden-tests.exe")
    Copy-Item 'C:\sbx\in\a2-uac.ps1' "C:\uac.ps1"
    $pw = 'Wt!' + [guid]::NewGuid().ToString('N') + 'a9Z'
    net user wtest $pw /add /y | Out-Null
    $netCode = $LASTEXITCODE
    Check 'standard account wtest created' ($netCode -eq 0) "net user exit $netCode"
    Check 'standard account wtest is not an administrator' (-not ((net localgroup Administrators) -match '^wtest$'))
    $pw | Set-Content 'C:\uac-pw.txt'
    icacls $Pub /grant 'wtest:(OI)(CI)M' | Out-Null
    $a = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument '-NoProfile -ExecutionPolicy Bypass -File C:\uac.ps1 -Phase2'
    $p = New-ScheduledTaskPrincipal -UserId $id.Name -LogonType Interactive -RunLevel Highest
    Register-ScheduledTask -TaskName WardenUacPhase2 -Action $a -Principal $p -Trigger (New-ScheduledTaskTrigger -AtLogOn -User $id.Name) -Force | Out-Null
    Check 'phase-2 task registered' ($null -ne (Get-ScheduledTask -TaskName WardenUacPhase2 -ErrorAction SilentlyContinue))
    Set-ItemProperty $Sys -Name EnableLUA -Value 1 -Type DWord
    Set-ItemProperty $Sys -Name ConsentPromptBehaviorAdmin -Value 0 -Type DWord   # approve silently
    Set-ItemProperty $Sys -Name ConsentPromptBehaviorUser -Value 0 -Type DWord    # refuse automatically
    Set-ItemProperty $Gd -Name HwSchMode -Value 1 -Type DWord
    $s = Get-ItemProperty $Sys
    Check 'UAC policy written (EnableLUA 1, admin 0, user 0)' ($s.EnableLUA -eq 1 -and $s.ConsentPromptBehaviorAdmin -eq 0 -and $s.ConsentPromptBehaviorUser -eq 0)
    "$script:fail" | Set-Content $CarryFile -Encoding ascii
    'x' | Set-Content 'C:\uac-phase1.done'
    Log "- phase 1 failures: $script:fail; restarting"
    Restart-Computer -Force
    exit
}

# Phase 2: carry the phase-1 failures over. A missing or unreadable count is a failure itself.
$carry = (Get-Content $CarryFile -ErrorAction SilentlyContinue | Select-Object -First 1)
if ("$carry" -match '^\s*([0-9]+)\s*$') { $script:fail = [int]$Matches[1] } else { $script:fail = 0 }
Section 'Phase 2 (UAC on, after restart)'
Check 'phase-1 failure count found' ("$carry" -match '^\s*[0-9]+\s*$') "phase 1 failures: $carry"
$s = Get-ItemProperty $Sys
Check 'UAC is on after the restart (EnableLUA 1)' ($s.EnableLUA -eq 1) "ConsentPromptBehaviorUser=$($s.ConsentPromptBehaviorUser)"
Check 'phase-2 task runs elevated' $elev "account $($id.Name)"
Check 'Warden installed' (Test-Path $Exe)
Check 'HwSchMode starts at 1' ((Get-ItemProperty $Gd).HwSchMode -eq 1)

# 1. Administrator, unelevated window (task with RunLevel Limited), prompt auto-approved.
Section '1. Administrator, unelevated window, prompt approved'
Remove-Item "$Pub\admin-limited.txt" -Force -ErrorAction SilentlyContinue
$cmd = "/c set WARDEN_E2E_UNELEVATED=1&& `"$Exe`" --e2e-window client-launch > `"$Pub\admin-limited.txt`" 2>&1"
$a = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument $cmd
$p = New-ScheduledTaskPrincipal -UserId $id.Name -LogonType Interactive -RunLevel Limited
Register-ScheduledTask -TaskName WardenUacTest -Action $a -Principal $p -Force | Out-Null
Start-ScheduledTask -TaskName WardenUacTest
$deadline = (Get-Date).AddMinutes(4)
do { Start-Sleep 2; $st = (Get-ScheduledTask -TaskName WardenUacTest).State } while ($st -eq 'Running' -and (Get-Date) -lt $deadline)
Copy-Item "$Pub\admin-limited.txt" "$Out\uac-admin-limited.txt" -ErrorAction SilentlyContinue
$txt = Get-Content "$Pub\admin-limited.txt" -Raw -ErrorAction SilentlyContinue
if ($null -eq $txt) { $txt = '' }
Check 'administrator test finished within 4 minutes' ($st -ne 'Running') "task state $st"
E2ELines $txt
foreach ($l in @('window runs unelevated (UAC on)', 'launched helper applied hags', 'the helper stays for the next request', 'same helper reverted it', 'ending the session ends the helper')) { Required $txt $l }
Check 'administrator test passed' (E2EOk $txt) (($txt -split "`n" | Select-String 'E2E RESULT').Line)
Check 'HwSchMode back to 1 after the administrator test' ((Get-ItemProperty $Gd).HwSchMode -eq 1)

# 2. Standard user. Output goes to a file (not a pipe), so a stuck child can't block this script.
Section '2. Standard user, elevation refused by policy'
$o = "$Pub\standard.txt"
Remove-Item $o -Force -ErrorAction SilentlyContinue
$fin = $false; $code = 'none'
try {
    $cmd = "set WARDEN_E2E_EXE=$Exe&& set WARDEN_E2E_EXPECT_CANCEL=1&& `"$Pub\warden-tests.exe`" helper::tests::e2e_client_launch_unelevated_fails_cleanly --exact --ignored --nocapture > `"$o`" 2>&1"
    $si = New-Object Diagnostics.ProcessStartInfo
    $si.FileName = 'cmd.exe'; $si.Arguments = "/c $cmd"
    $si.UserName = 'wtest'; $si.Password = (ConvertTo-SecureString (Get-Content 'C:\uac-pw.txt') -AsPlainText -Force); $si.Domain = $env:COMPUTERNAME
    $si.LoadUserProfile = $true; $si.UseShellExecute = $false; $si.WorkingDirectory = $Pub
    $pr = [Diagnostics.Process]::Start($si)
    # With elevation refused by policy, Windows shows "Your system administrator
    # has blocked this program" and waits for OK. Press OK the way a user would.
    Add-Type -Namespace W -Name U -MemberDefinition @'
[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
[DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
'@
    $box = [IntPtr]::Zero
    for ($i = 0; $i -lt 60 -and -not $pr.HasExited; $i++) {
        $box = [W.U]::FindWindowW('#32770', $Exe)
        if ($box -ne [IntPtr]::Zero) { break }
        Start-Sleep 1
    }
    if ($box -ne [IntPtr]::Zero) {
        Log "- standard user: Windows showed its 'blocked' message for warden.exe; pressing OK"
        [void][W.U]::PostMessageW($box, 0x0111, [IntPtr]1, [IntPtr]::Zero)   # WM_COMMAND IDOK
    } else { Log "- standard user: no Windows message box seen (exited=$($pr.HasExited))" }
    $fin = $pr.WaitForExit(120000)
    if (-not $fin) {
        $c = @(Get-Process consent -ErrorAction SilentlyContinue)
        $w = @(Get-Process warden -ErrorAction SilentlyContinue)
        Log "- standard user: still waiting after 2 min; consent.exe (Windows prompt) running: $($c.Count); warden.exe processes: $($w.Count)"
        Get-Process warden-tests -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        try { $pr.Kill() } catch {}
        $c | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep 3
    } else { $code = $pr.ExitCode }
    Check 'standard user: test started' $true
} catch { Check 'standard user: test started' $false $_.Exception.Message }
Copy-Item $o "$Out\uac-standard.txt" -ErrorAction SilentlyContinue
$txt = Get-Content $o -Raw -ErrorAction SilentlyContinue
if ($null -eq $txt) { $txt = '' }
Check 'standard user: launch returns (no hang)' $fin "exit $code"
E2ELines $txt
foreach ($l in @('prompt refused', 'standard user')) { Required $txt $l }
Check 'standard user test passed' ((Passed $txt) -and $code -eq 0) (($txt -split "`n" | Select-String 'test result').Line)

Section 'After'
Start-Sleep 2
$left = @(Get-Process warden -ErrorAction SilentlyContinue)
Check 'no helper left running' ($left.Count -eq 0) (($left | ForEach-Object { $_.Id }) -join ',')
Check 'HwSchMode back to its original value' ((Get-ItemProperty $Gd).HwSchMode -eq 1)

Section 'Summary'
Log "- failures: $script:fail"
"DONE failures=$script:fail" | Set-Content "$Out\done.txt" -Encoding utf8
Start-Sleep 2
shutdown /s /t 5
