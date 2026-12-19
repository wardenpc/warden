# Upgrade from Warden 0.8.4, with changes 0.8.4 itself made, to this version.
# Runs INSIDE Windows Sandbox only (upgrade084.wsb): it installs, upgrades
# and uninstalls Warden, creates a local account and changes HKLM and HKCU
# values. Never run it on a real PC.
#
# In (C:\sbx\in):
#   Warden-Setup-0.8.4.exe    plain Inno installer built from public/v0.8.4
#                             (installer\build-installer.ps1 in that checkout)
#   Warden-Setup.exe          plain Inno installer of the version under test
#   warden-e2e-084.exe        0.8.4 built with --features e2e-window and
#                             upgrade084-e2e.patch applied (never installed:
#                             written over the installed warden.exe for the
#                             seeding session only, as a2.ps1 does)
#   warden-e2e-new.exe        the same for the version under test
#   warden-new.exe            the release warden.exe inside Warden-Setup.exe
#                             (to check the upgrade put it in place)
#   upgrade084.ps1, upgrade084-snap.ps1
#   (cmd.exe is copied to C:\Users\Public\wt\wardenupg.exe as the program for
#   the game priority and the throwaway startup entries)
# Out (C:\sbx\out): results-upgrade084.md (PASS/FAIL per check), snap-*.txt
#   (exact values at each stage), *.txt raw output, progress-upgrade084.txt,
#   and done-upgrade084.txt written LAST.
#
# What drives Warden: no clicks (the Sandbox window can't be driven or seen
# by tools). The changes are made and undone by `warden.exe --e2e-window
# upgrade-seed|upgrade-verify` running as a standard account (wtest), calling the
# window's own functions (crate::elevated, crate::history, Settings), with
# the real administrator helper (`warden.exe --helper`, the installed file)
# started elevated by this script in place of the UAC prompt. The uninstall
# is the real uninstaller with its real message boxes, answered by this script.
# Per-user changes are made and undone by the signed-in account (Warden
# refuses them from any other account, audit C9): `upgrade-seed-user` and
# `upgrade-verify-user`, run by this script directly.

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('upgrade084.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It installs and uninstalls Warden, creates a local account and changes HKLM/HKCU values, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'; $In = 'C:\sbx\in'; $Pub = 'C:\Users\Public\wt'; $E2E = "$Pub\e2e"
New-Item -ItemType Directory -Force $Pub, $E2E | Out-Null
$Results = "$Out\results-upgrade084.md"
"# Warden upgrade from 0.8.4 (changes made by 0.8.4) Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
$script:fail = 0
function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress-upgrade084.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Check($name, [bool]$ok, $detail = '') {
    if (-not $ok) { $script:fail++ }
    Log ("- {0} **{1}** {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
}
function Section($t) { Log "`n## $t`n"; Step "== $t" }
function E2EOk($t) { ($t -match '(?m)^E2E RESULT ok') -and ($t -cnotmatch '(?m)^E2E FAIL ') }
function E2ELines($text, $prefix) {
    foreach ($l in ($text -split "`r?`n" | Where-Object { $_ -match '^E2E (PASS|FAIL) ' })) {
        $ok = $l -match '^E2E PASS '
        Check ($prefix + ($l -replace '^E2E (PASS|FAIL) ', '' -replace ':.*$', '')) $ok ("``" + ($l -replace '^E2E (PASS|FAIL) [^:]*: ?', '') + "``")
    }
}
function Finish-All {
    Section 'Summary'
    Log "- failures: $script:fail"
    "DONE verdict=$(if ($script:fail -eq 0) { 'PASS' } else { 'FAIL' }) failures=$script:fail" | Set-Content "$Out\done-upgrade084.txt" -Encoding utf8
    Start-Sleep 2
    shutdown /s /t 5
    exit
}

$App = "$env:ProgramFiles\Warden"
$Exe = "$App\warden.exe"
$Store = 'C:\ProgramData\Warden'
function Write-ExeBytes([string]$Path, [byte[]]$Bytes) {
    Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Path } | Stop-Process -Force -ErrorAction SilentlyContinue
    for ($i = 0; $i -lt 20; $i++) {
        try { [IO.File]::WriteAllBytes($Path, $Bytes); return } catch { Start-Sleep -Milliseconds 500 }
    }
    [IO.File]::WriteAllBytes($Path, $Bytes)
}
function UninstallEntries {
    @(Get-ChildItem 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall' -ErrorAction SilentlyContinue |
        ForEach-Object { Get-ItemProperty $_.PSPath } | Where-Object { $_.DisplayName -like 'Warden*' })
}
function Install($setup) {
    $p = Start-Process $setup -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$Out\install-$([IO.Path]::GetFileNameWithoutExtension($setup)).log`"" -PassThru
    if (-not $p.WaitForExit(180000)) {
        # Record what is on screen and running before giving up, to show why.
        $leaf = [IO.Path]::GetFileNameWithoutExtension($setup)
        $since = (Get-Date).AddMinutes(-4)
        Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.StartTime -gt $since } |
            Select-Object Id, Name, StartTime, MainWindowTitle | Format-Table -AutoSize | Out-String -Width 300 |
            Set-Content "$Out\hang-$leaf-processes.txt"
        Add-Type -TypeDefinition @'
using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;
namespace HangDiag { public static class W {
    delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr p, EnumProc f, IntPtr l);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    static string T(IntPtr h) { var s = new StringBuilder(2048); GetWindowTextW(h, s, 2048); return s.ToString(); }
    static string C(IntPtr h) { var s = new StringBuilder(256); GetClassNameW(h, s, 256); return s.ToString(); }
    public static string Dump() {
        var sb = new StringBuilder();
        EnumWindows((h, l) => {
            if (!IsWindowVisible(h)) return true;
            uint pid; GetWindowThreadProcessId(h, out pid);
            sb.AppendFormat("pid {0} class {1} title '{2}'\n", pid, C(h), T(h));
            EnumChildWindows(h, (c, l2) => { var t = T(c); if (t.Length > 0) sb.AppendFormat("    {0}: {1}\n", C(c), t.Replace("\r", " ").Replace("\n", " ")); return true; }, IntPtr.Zero);
            return true; }, IntPtr.Zero);
        return sb.ToString(); } } }
'@ -ErrorAction SilentlyContinue
        try { [HangDiag.W]::Dump() | Set-Content "$Out\hang-$leaf-windows.txt" } catch { "window dump failed: $_" | Set-Content "$Out\hang-$leaf-windows.txt" }
        try { $p.Kill() } catch {}; return 'hung'
    }
    $p.ExitCode
}

# ---------------------------------------------------------------------------
# Two accounts, as Warden is used:
# - the signed-in account (WDAGUtilityAccount: an administrator, UAC off in
#   Sandbox) makes the per-user changes. Warden refuses per-user changes from
#   any other account than the signed-in one (audit C9), so they can't come
#   from wtest here. They run in the window's process either way.
# - the standard account wtest runs the window for machine-wide changes; the
#   real helper runs elevated as the administrator (a standard user typing an
#   administrator's password).
$pw = 'Wt!' + [guid]::NewGuid().ToString('N') + 'a9Z'
net user wtest $pw /add /y | Out-Null
Start-Service seclogon -ErrorAction SilentlyContinue
$sec = ConvertTo-SecureString $pw -AsPlainText -Force
icacls $Pub /grant 'wtest:(OI)(CI)M' | Out-Null
Copy-Item "$In\upgrade084-snap.ps1" $Pub -Force
# A plain 64-bit program for the game priority and the startup entries
# (Sandbox has no notepad.exe in System32).
Copy-Item "$env:windir\System32\cmd.exe" "$Pub\wardenupg.exe" -Force
$script:wtestEnv = @{}
function StartAs($file, $arguments, $envs = @{}) {
    $si = New-Object Diagnostics.ProcessStartInfo
    $si.FileName = $file; $si.Arguments = $arguments
    $si.UserName = 'wtest'; $si.Password = $sec; $si.Domain = $env:COMPUTERNAME
    $si.LoadUserProfile = $true; $si.UseShellExecute = $false
    $si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true
    $si.WorkingDirectory = $Pub
    # Any variable set here makes .NET pass this (the administrator's)
    # environment, so wtest's own folders are set too.
    foreach ($k in $script:wtestEnv.Keys) { $si.EnvironmentVariables[$k] = $script:wtestEnv[$k] }
    foreach ($k in $envs.Keys) { $si.EnvironmentVariables[$k] = $envs[$k] }
    $p = [Diagnostics.Process]::Start($si)
    return @{ P = $p; O = $p.StandardOutput.ReadToEndAsync(); E = $p.StandardError.ReadToEndAsync() }
}
function StartHere($file, $arguments) {
    $si = New-Object Diagnostics.ProcessStartInfo
    $si.FileName = $file; $si.Arguments = $arguments; $si.UseShellExecute = $false
    $si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true
    $p = [Diagnostics.Process]::Start($si)
    return @{ P = $p; O = $p.StandardOutput.ReadToEndAsync(); E = $p.StandardError.ReadToEndAsync() }
}
function Finish($h, $ms, $tag) {
    if (-not $h.P.WaitForExit($ms)) { try { $h.P.Kill() } catch {}; $t = 'TIMEOUT ' } else { $t = '' }
    $t += $h.O.Result + $h.E.Result
    $t | Set-Content "$Out\$tag.txt" -Encoding utf8
    return @{ Text = $t; Code = $(if ($h.P.HasExited) { $h.P.ExitCode } else { 'killed' }) }
}
$PS = "$env:windir\System32\WindowsPowerShell\v1.0\powershell.exe"
function ReadSnap($f) {
    $m = [ordered]@{}
    if (Test-Path $f) {
        Copy-Item $f $Out -Force
        foreach ($l in Get-Content $f) { $i = $l.IndexOf(' = '); if ($i -gt 0) { $m[$l.Substring(0, $i)] = $l.Substring($i + 3) } }
    }
    $m
}
# Snapshot of every touched value, read by the signed-in account (its HKCU
# holds the per-user changes). Returns item -> value.
function Snap($tag, [switch]$Setup) {
    $f = "$Pub\snap-$tag.txt"
    Remove-Item $f -ErrorAction SilentlyContinue
    $null = Finish (StartHere $PS "-NoProfile -ExecutionPolicy Bypass -File `"$Pub\upgrade084-snap.ps1`" -OutFile `"$f`"$(if ($Setup) { ' -Setup' })") 120000 "snap-$tag-run"
    ReadSnap $f
}
function SnapItems($s) { @($s.Keys | Where-Object { $_ -notlike 'env.*' }) }
# Exact comparison, except two differences Warden's undo leaves that don't
# change any setting (reported separately as raw differences): a key that
# didn't exist and now exists without the value (StartupApproved\Run), and
# a DNS NameServer value that didn't exist and is now empty (automatic).
function Norm($k, $v) {
    if ($v -eq 'nokey') { return 'absent' }
    if ($k -like 'dns.*' -and $v -eq 'String:') { return 'absent' }
    $v
}
function Same($k, $a, $b) { (Norm $k $a) -eq (Norm $k $b) }
# A window-side session: warden.exe --e2e-window <check> as wtest, the
# installed warden.exe as its helper, elevated (this script's account).
function Session($check, $tag) {
    Remove-Item "$E2E\*" -Force -ErrorAction SilentlyContinue
    $win = StartAs $Exe "--e2e-window $check" @{ WARDEN_E2E_DIR = $E2E }
    $deadline = (Get-Date).AddSeconds(90)
    while (-not (Test-Path "$E2E\window.txt") -and -not $win.P.HasExited -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
    $tok, $wpid = (Get-Content "$E2E\window.txt" -ErrorAction SilentlyContinue) -split ' '
    $helper = $null
    if ($tok -match '^[0-9a-f]{32}$') {
        $helper = Start-Process $Exe -ArgumentList "--helper $tok $wpid" -PassThru
        "$($helper.Id)" | Set-Content "$E2E\helper.pid" -Encoding ascii
    }
    $r = Finish $win 600000 $tag
    $hd = if ($helper) { $helper.WaitForExit(30000) } else { $false }
    $r.HelperExited = $hd
    $r
}
function E2ESummary($r) { (($r.Text -split "`n" | Select-String 'E2E RESULT|panicked').Line -join ' / ') }
# Warden's data files: parse as JSON, no damaged copies, nothing read-only.
function DataFiles($dir, $label) {
    $files = @(Get-ChildItem -LiteralPath $dir -File -Force -ErrorAction SilentlyContinue)
    Log "- $label files: $(($files | ForEach-Object { "$($_.Name) ($($_.Length) B, $($_.Attributes))" }) -join ', ')"
    $corrupt = @($files | Where-Object { $_.Name -match '\.corrupt' })
    Check "$label`: no damaged (.corrupt) copies" ($corrupt.Count -eq 0) (($corrupt.Name) -join ', ')
    $ro = @($files | Where-Object { $_.Attributes -band [IO.FileAttributes]::ReadOnly })
    Check "$label`: no file is read-only" ($ro.Count -eq 0) (($ro.Name) -join ', ')
    foreach ($f in $files | Where-Object { $_.Extension -eq '.json' }) {
        $ok = $true; try { $null = (Get-Content -Raw -LiteralPath $f.FullName) | ConvertFrom-Json } catch { $ok = $false }
        Check "$label`: $($f.Name) parses as JSON" $ok
    }
}
function Hashes($dir) {
    $h = [ordered]@{}
    foreach ($f in Get-ChildItem -LiteralPath $dir -File -Force -ErrorAction SilentlyContinue | Sort-Object Name) { $h[$f.Name] = (Get-FileHash $f.FullName).Hash }
    ($h | ConvertTo-Json -Compress)
}

# Group A is undone in the app (History, one entry at a time), group B by
# the uninstaller's "undo all".
$GroupA = @('user.gamebar.AutoGameModeEnabled', 'user.gamebar.AllowAutoGameMode', 'user.approved.WardenUpgU',
    'machine.NetworkThrottlingIndex', 'machine.approved.WardenUpgM', 'machine.ifeo.key', 'machine.ifeo.CpuPriorityClass',
    'power.active', 'power.schemes')
$GroupB = @('machine.wisvc.Start', 'machine.dsh.AllowNewsAndInterests')

# ---------------------------------------------------------------------------
Section '1. Install Warden 0.8.4'
$c = Install "$In\Warden-Setup-0.8.4.exe"
Check '0.8.4 silent install' ($c -eq 0 -and (Test-Path $Exe)) "exit $c"
$e = @(UninstallEntries)
Check 'one uninstall entry, version 0.8.4' ($e.Count -eq 1 -and $e[0].DisplayVersion -eq '0.8.4') (($e | ForEach-Object { $_.DisplayVersion }) -join ',')
Check '0.8.4 set up the protected store' (Test-Path "$Store\machine-backup.json")
$rel084 = [IO.File]::ReadAllBytes($Exe)
$hash084 = (Get-FileHash $Exe).Hash
Log "- installed 0.8.4 warden.exe SHA-256 $hash084"
# Throwaway startup entries for the startup switches.
Set-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run' -Name WardenUpgM -Value "$Pub\wardenupg.exe" -Type String
$s0 = Snap 'S0-before' -Setup
Check '(set-up) snapshot taken' ($s0.Count -gt 10) "$($s0.Count) items"
# wtest's own folders (its first start also creates its profile).
$null = Finish (StartAs $PS "-NoProfile -ExecutionPolicy Bypass -File `"$Pub\upgrade084-snap.ps1`" -OutFile `"$Pub\snap-wtest-env.txt`"") 120000 'snap-wtest-env-run'
$we = ReadSnap "$Pub\snap-wtest-env.txt"
Check '(set-up) wtest profile ready' ([bool]$we['env.LOCALAPPDATA'] -and $we['env.LOCALAPPDATA'] -like '*wtest*') "$($we['env.LOCALAPPDATA'])"
if ($s0.Count -le 10 -or -not $we['env.LOCALAPPDATA']) { Finish-All }
foreach ($k in 'LOCALAPPDATA', 'APPDATA', 'USERPROFILE', 'TEMP') { $script:wtestEnv[$k] = $we["env.$k"] }
$script:wtestEnv['TMP'] = $we['env.TEMP']; $script:wtestEnv['USERNAME'] = 'wtest'
$UserData = Join-Path $we['env.LOCALAPPDATA'] 'Warden'
$AdminData = "$env:LOCALAPPDATA\Warden"
Log "- data folders: wtest $UserData; signed-in account $AdminData"
Log "- network adapters: $((Get-NetAdapter -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Name) $($_.Status)" }) -join ', ')"

# ---------------------------------------------------------------------------
Section '2. Changes made by Warden 0.8.4'
Write-ExeBytes $Exe ([IO.File]::ReadAllBytes("$In\warden-e2e-084.exe"))
$r = Finish (StartHere $Exe '--e2e-window upgrade-seed-user') 300000 'e2e-seed-user'
E2ELines $r.Text '0.8.4, signed-in account: '
Check '0.8.4 per-user session finished' (E2EOk $r.Text) (E2ESummary $r)
$r = Session 'upgrade-seed' 'e2e-seed'
E2ELines $r.Text '0.8.4, wtest + helper: '
Check '0.8.4 machine-wide session finished' (E2EOk $r.Text) (E2ESummary $r)
Check '0.8.4 helper exited when the session ended' $r.HelperExited
Write-ExeBytes $Exe $rel084
Check '(set-up) the release 0.8.4 warden.exe back in place' ((Get-FileHash $Exe).Hash -eq $hash084)
$s1 = Snap 'S1-seeded'
# The plan list changes only if Warden had to add a plan; AllowAutoGameMode
# only if it wasn't 1 already: both are noted, the rest must change.
$mayStay = @('power.schemes', 'user.gamebar.AllowAutoGameMode')
foreach ($k in $GroupA + $GroupB) {
    if ($mayStay -contains $k) { Log "- 0.8.4 changed $k`: $($s1[$k] -ne $s0[$k]) (``$($s0[$k])`` -> ``$($s1[$k])``)"; continue }
    Check "0.8.4 changed $k" ($s1[$k] -ne $s0[$k]) "``$($s0[$k])`` -> ``$($s1[$k])``"
}
$dnsKeys = @($s0.Keys | Where-Object { $_ -like 'dns.*' })
$dnsChanged = @($dnsKeys | Where-Object { $s1[$_] -ne $s0[$_] })
Check '0.8.4 changed DNS' ($dnsChanged.Count -gt 0) (($dnsChanged | ForEach-Object { "$_`: ``$($s0[$_])`` -> ``$($s1[$_])``" }) -join '; ')
# wtest made only machine-wide changes: their backups are in the protected
# store, so it has no backup.json.
Check "0.8.4 left history.json and settings.json (wtest)" ((Test-Path "$UserData\history.json") -and (Test-Path "$UserData\settings.json")) ((Get-ChildItem $UserData -Name -ErrorAction SilentlyContinue) -join ', ')
foreach ($d in @(,@($AdminData, 'signed-in account'))) {
    Check "0.8.4 left backup.json, history.json and settings.json ($($d[1]))" ((Test-Path "$($d[0])\backup.json") -and (Test-Path "$($d[0])\history.json") -and (Test-Path "$($d[0])\settings.json")) ((Get-ChildItem $d[0] -Name -ErrorAction SilentlyContinue) -join ', ')
}
$m084 = Get-Content -Raw "$Store\machine-backup.json"
Check '0.8.4 protected store holds the machine-wide records' (($m084 -match 'network_throttling') -and ($m084 -match 'svc_insider') -and ($m084 -match 'policy_widgets')) ''
Copy-Item $Store "$Out\store-0.8.4" -Recurse -Force
Copy-Item $UserData "$Out\userdata-wtest-0.8.4" -Recurse -Force
Copy-Item $AdminData "$Out\userdata-admin-0.8.4" -Recurse -Force
$h1 = @{ U = (Hashes $UserData); A = (Hashes $AdminData); S = (Hashes $Store) }

# ---------------------------------------------------------------------------
Section '3. Install this version over 0.8.4'
$c = Install "$In\Warden-Setup.exe"
Check 'silent upgrade install' ($c -eq 0 -and (Test-Path $Exe)) "exit $c"
$e = @(UninstallEntries)
Check 'still exactly one uninstall entry' ($e.Count -eq 1) (($e | ForEach-Object { "$($_.DisplayName) $($_.DisplayVersion)" }) -join ',')
$hashNew = (Get-FileHash $Exe).Hash
Check 'warden.exe replaced by this version' ($hashNew -ne $hash084 -and $hashNew -eq (Get-FileHash "$In\warden-new.exe").Hash) "SHA-256 $hashNew"
$relNew = [IO.File]::ReadAllBytes($Exe)
$s2 = Snap 'S2-upgraded'
$diff = @(SnapItems $s1 | Where-Object { $s2[$_] -ne $s1[$_] })
Check 'the install changed none of the values (every change still in effect)' ($diff.Count -eq 0) (($diff | ForEach-Object { "$_`: ``$($s1[$_])`` -> ``$($s2[$_])``" }) -join '; ')
Check "the install didn't change wtest's data files" ((Hashes $UserData) -eq $h1.U)
Check "the install didn't change the signed-in account's data files" ((Hashes $AdminData) -eq $h1.A)
Log "- protected store files unchanged by the install: $((Hashes $Store) -eq $h1.S)"
Check 'protected store still holds the 0.8.4 records' ((Get-Content -Raw "$Store\machine-backup.json") -match 'network_throttling') ''
DataFiles $UserData 'wtest data after upgrade'
DataFiles $AdminData 'signed-in account data after upgrade'
DataFiles $Store 'protected store after upgrade'

# The real window of this version, started once by the signed-in account
# over 0.8.4's files (its start-up migrations run). Sandbox has no GPU for
# its OpenGL window, so whether the window stays up is only noted.
$hA = Hashes $AdminData
$gui = Start-Process $Exe -PassThru
Start-Sleep 25
$alive = -not $gui.HasExited
Log "- this version's window started by the signed-in account: running after 25 s: $alive$(if (-not $alive) { " (exit $($gui.ExitCode))" })"
if ($alive) { try { $gui.Kill() } catch {} }
Start-Sleep 2
DataFiles $AdminData 'signed-in account data after this version started'
Log "- data files changed by that start: $((Hashes $AdminData) -ne $hA)"

# ---------------------------------------------------------------------------
Section '4. This version reads 0.8.4''s records and undoes group A'
Write-ExeBytes $Exe ([IO.File]::ReadAllBytes("$In\warden-e2e-new.exe"))
$r = Finish (StartHere $Exe '--e2e-window upgrade-verify-user') 300000 'e2e-verify-user'
E2ELines $r.Text 'this version, signed-in account: '
Check 'per-user verify session finished' (E2EOk $r.Text) (E2ESummary $r)
$r = Session 'upgrade-verify' 'e2e-verify'
E2ELines $r.Text 'this version, wtest + helper: '
Check 'machine-wide verify session finished' (E2EOk $r.Text) (E2ESummary $r)
Check 'helper exited when the session ended' $r.HelperExited
Write-ExeBytes $Exe $relNew
Check '(set-up) the release warden.exe of this version back in place' ((Get-FileHash $Exe).Hash -eq $hashNew)
$s3 = Snap 'S3-undone'
foreach ($k in $GroupA) { Check "undo restored $k exactly (value and type)" (Same $k $s3[$k] $s0[$k]) "now ``$($s3[$k])``, before 0.8.4 ``$($s0[$k])``" }
$dnsBad = @($dnsKeys | Where-Object { -not (Same $_ $s3[$_] $s0[$_]) })
Check 'undo restored DNS (every interface, v4 and v6)' ($dnsBad.Count -eq 0) (($dnsBad | ForEach-Object { "$_`: ``$($s3[$_])`` (before ``$($s0[$_])``)" }) -join '; ')
$raw = @(SnapItems $s0 | Where-Object { $GroupB -notcontains $_ -and $s3[$_] -ne $s0[$_] })
$rawText = if ($raw.Count) { ($raw | ForEach-Object { "$_`: ``$($s0[$_])`` -> ``$($s3[$_])``" }) -join '; ' } else { 'none' }
Log "- raw differences from before 0.8.4 (no setting differs): $rawText"
foreach ($k in $GroupB) { Check "group B $k still changed (left for the uninstaller)" ($s3[$k] -eq $s1[$k]) "``$($s3[$k])``" }
DataFiles $UserData 'wtest data after undo'
DataFiles $AdminData 'signed-in account data after undo'
DataFiles $Store 'protected store after undo'
Copy-Item $UserData "$Out\userdata-wtest-after-undo" -Recurse -Force
Copy-Item $AdminData "$Out\userdata-admin-after-undo" -Recurse -Force
Copy-Item $Store "$Out\store-after-undo" -Recurse -Force

# ---------------------------------------------------------------------------
Section '5. Uninstall: undo offered, then data deletion'
Add-Type -TypeDefinition @'
using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;
namespace UpgDlg {
public static class D {
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr p, EnumProc f, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
    static string Cls(IntPtr h) { var s = new StringBuilder(256); GetClassNameW(h, s, 256); return s.ToString(); }
    static string Txt(IntPtr h) { var s = new StringBuilder(8192); GetWindowTextW(h, s, 8192); return s.ToString(); }
    public static IntPtr[] Boxes() {
        var r = new List<IntPtr>();
        EnumWindows((h, l) => { if (IsWindowVisible(h) && Cls(h) == "#32770") r.Add(h); return true; }, IntPtr.Zero);
        return r.ToArray();
    }
    public static string Body(IntPtr b) {
        var sb = new StringBuilder();
        EnumChildWindows(b, (h, l) => { if (Cls(h) == "Static") { var t = Txt(h); if (t.Length > 0) sb.Append(t).Append(' '); } return true; }, IntPtr.Zero);
        return Txt(b) + ": " + sb.ToString().Replace("\r", " ").Replace("\n", " ");
    }
    public static int[] ButtonIds(IntPtr b) {
        var r = new List<int>();
        EnumChildWindows(b, (h, l) => { if (Cls(h) == "Button") r.Add(GetDlgCtrlID(h)); return true; }, IntPtr.Zero);
        return r.ToArray();
    }
}}
'@
$IDYES = 6
# Interactive, as a person runs it: since 0.9.0 a /SILENT or /VERYSILENT
# uninstall never undoes anything (nobody to ask; silent-uninstall.ps1 covers
# that), so only an interactive one offers the undo this step checks.
$p = Start-Process "$App\unins000.exe" -ArgumentList "/NORESTART /LOG=`"$Out\uninstall.log`"" -PassThru
$offeredUndo = $false; $undone = $null; $offeredDelete = $false; $other = @(); $seen = @{}
$deadline = (Get-Date).AddMinutes(6)
while ((Get-Date) -lt $deadline) {
    foreach ($b in [UpgDlg.D]::Boxes()) {
        $body = [UpgDlg.D]::Body($b)
        $ids = @([UpgDlg.D]::ButtonIds($b))
        if (-not $seen.ContainsKey("$b")) {
            $seen["$b"] = 1
            Log "- uninstaller message: ``$body`` (buttons $($ids -join ','))"
            if ($body -match 'still has changes or records') { $offeredUndo = $true }
            elseif ($body -match 'changes were undone') { $undone = 'all' }
            elseif ($body -match 'Also delete Warden') { $offeredDelete = $true }
            elseif ($body -match '(?i)are you sure you want to completely remove|was successfully removed') { }   # Inno's own
            else { if ($body -match 'undid the changes it could confirm|could not be undone') { $undone = 'partly' }; $other += $body }
        }
        # Yes where offered (undo all, delete data), otherwise the only button.
        $press = if ($ids -contains $IDYES) { $IDYES } elseif ($ids.Count) { $ids[0] } else { 1 }
        [void][UpgDlg.D]::PostMessageW($b, 0x0111, [IntPtr]$press, [IntPtr]::Zero)   # WM_COMMAND
        Start-Sleep -Milliseconds 800
    }
    $running = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'unins*' -or $_.Name -like '_iu*' })
    if ($p.HasExited -and $running.Count -eq 0 -and -not (Test-Path $Exe)) { break }
    Start-Sleep -Milliseconds 500
}
Start-Sleep 3
Check 'uninstaller offered to undo the changes still in effect' $offeredUndo
Check 'uninstaller reported every change undone' ($undone -eq 'all') "$undone"
Check 'uninstaller offered to delete Warden''s data' $offeredDelete
Check 'no other uninstaller messages' ($other.Count -eq 0) (($other | ForEach-Object { "``$_``" }) -join ' / ')
Check 'uninstall finished: program files and uninstall entry removed' (-not (Test-Path $Exe) -and @(UninstallEntries).Count -eq 0)
Check 'data deletion: protected store deleted' (-not (Test-Path $Store))
Check "data deletion: the signed-in account's Warden folder deleted" (-not (Test-Path $AdminData))
Log "- wtest's Warden folder after uninstall (another account's; the uninstaller deletes only its own account's): $(Test-Path $UserData)"
$s4 = Snap 'S4-uninstalled'
foreach ($k in $GroupB) { Check "uninstaller's undo restored $k exactly (value and type)" (Same $k $s4[$k] $s0[$k]) "now ``$($s4[$k])``, before 0.8.4 ``$($s0[$k])``" }
$left = @(SnapItems $s0 | Where-Object { -not (Same $_ $s4[$_] $s0[$_]) })
Check 'after uninstall every value is as before 0.8.4' ($left.Count -eq 0) (($left | ForEach-Object { "$_`: ``$($s4[$_])`` (before ``$($s0[$_])``)" }) -join '; ')

Finish-All
