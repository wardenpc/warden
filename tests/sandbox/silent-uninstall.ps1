# Silent uninstall check: Warden's uninstaller run with /VERYSILENT
# /SUPPRESSMSGBOXES or /SILENT, with and without changes in effect, with
# Warden open, and once interactively. Each check is PASS or FAIL.
# Runs INSIDE Windows Sandbox only (silent-uninstall.wsb): it installs and
# uninstalls Warden and changes HKCU values. Never run it on a real PC.
#
# In (C:\sbx\in):
#   Warden-Setup.exe     plain Inno installer of the version under test
#   warden-e2e.exe       the same code built with --features e2e-window and
#                        upgrade084-e2e.patch applied (written over the
#                        installed warden.exe only for the seeding session)
#   silent-uninstall.ps1
# Out (C:\sbx\out): results-silent-uninstall.md, uninstall-*.log (Inno's own
# logs), progress-silent-uninstall.txt and done-silent-uninstall.txt LAST.
#
# Expected behaviour (installer/warden.iss, UninstallSilent()):
#   - changes in effect: no box, nothing undone, both data folders kept as
#     they are, a log line, and a new notice file in %LOCALAPPDATA%\Warden;
#   - Warden open: no box, the uninstall stops (exit code not 0), nothing
#     removed;
#   - nothing in effect: as before (no box, exit 0, data kept);
#   - interactive: the undo prompt is unchanged.
# Cases: E (Warden open), F (interactive), A (/VERYSILENT /SUPPRESSMSGBOXES),
# B (/SILENT), C (reinstall, then undo all), D (nothing in effect), G (run as
# another administrator), H (warden.exe replaced since the install).

$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('silent-uninstall.ps1: this is not Windows Sandbox. It installs and uninstalls Warden and changes HKCU values, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'; $In = 'C:\sbx\in'; $Pub = 'C:\Users\Public\wt'
New-Item -ItemType Directory -Force $Pub | Out-Null
$Results = "$Out\results-silent-uninstall.md"
"# Warden silent uninstall check, Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress-silent-uninstall.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
$script:case = 'set-up'
$script:tally = [ordered]@{}
function Section($case, $t) { $script:case = $case; if (-not $script:tally.Contains($case)) { $script:tally[$case] = @{ Pass = 0; Fail = 0 } }; Log "`n## $t`n"; Step "== $t" }
function Check($name, $ok, $detail = '') {
    $ok = [bool]$ok
    if ($ok) { $script:tally[$script:case].Pass++ } else { $script:tally[$script:case].Fail++ }
    Log "- **$(if ($ok) { 'PASS' } else { 'FAIL' })** $name$(if ($detail) { ": $detail" })"
}
function Finish-All {
    Log "`n## Summary`n"
    foreach ($k in $script:tally.Keys) {
        $t = $script:tally[$k]
        Log "- $k`: $(if ($t.Fail) { 'FAIL' } else { 'PASS' }) ($($t.Pass) passed, $($t.Fail) failed)"
    }
    "DONE" | Set-Content "$Out\done-silent-uninstall.txt" -Encoding utf8
    Start-Sleep 2
    shutdown /s /t 5
    exit
}

$App = "$env:ProgramFiles\Warden"
$Exe = "$App\warden.exe"
$Store = 'C:\ProgramData\Warden'
$Data = "$env:LOCALAPPDATA\Warden"
$NoticeName = 'Warden was uninstalled - changes still in effect.txt'
$Notice = Join-Path $Data $NoticeName
$KeptLine = 'Silent uninstall: Warden''s changes to Windows were NOT undone and are still in effect'
function UninstallEntries {
    @(Get-ChildItem 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall' -ErrorAction SilentlyContinue |
        ForEach-Object { Get-ItemProperty $_.PSPath } | Where-Object { $_.DisplayName -like 'Warden*' })
}
function Installed { (Test-Path $Exe) -and (Test-Path "$App\unins000.exe") -and @(UninstallEntries).Count -gt 0 }
function Install {
    $p = Start-Process "$In\Warden-Setup.exe" -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -PassThru
    if (-not $p.WaitForExit(180000)) { try { $p.Kill() } catch {}; return 'hung' }
    $p.ExitCode
}
function Write-ExeBytes([string]$Path, [byte[]]$Bytes) {
    for ($i = 0; $i -lt 20; $i++) { try { [IO.File]::WriteAllBytes($Path, $Bytes); return } catch { Start-Sleep -Milliseconds 500 } }
    [IO.File]::WriteAllBytes($Path, $Bytes)
}
function RegV($path, $name) {
    $k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($path)
    if (-not $k) { return 'nokey' }
    try {
        if ($k.GetValueNames() -notcontains $name) { return 'absent' }
        $v = $k.GetValue($name, $null, 'DoNotExpandEnvironmentNames')
        if ($v -is [byte[]]) { $v = [BitConverter]::ToString($v) }
        return "$($k.GetValueKind($name)):$v"
    } finally { $k.Close() }
}
function Values {
    [ordered]@{
        'GameBar.AutoGameModeEnabled' = RegV 'Software\Microsoft\GameBar' 'AutoGameModeEnabled'
        'GameBar.AllowAutoGameMode'   = RegV 'Software\Microsoft\GameBar' 'AllowAutoGameMode'
        'StartupApproved.WardenUpgU'  = RegV 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run' 'WardenUpgU'
        'Run.WardenUpgU'              = RegV 'Software\Microsoft\Windows\CurrentVersion\Run' 'WardenUpgU'
    }
}
function ValuesText($v) { ($v.Keys | ForEach-Object { "$_=``$($v[$_])``" }) -join ', ' }
# Exact comparison (value and type), except the one difference Warden's undo
# leaves that changes no setting (owner decision, out of scope here): the
# StartupApproved\Run key that didn't exist now exists without the value.
function Norm($v) { if ($v -eq 'nokey') { 'absent' } else { $v } }
function ValuesDiff($now, $want) { @($want.Keys | Where-Object { (Norm $now[$_]) -ne (Norm $want[$_]) } | ForEach-Object { "$_ now ``$($now[$_])``, expected ``$($want[$_])``" }) }
function UninstallCheck {
    if (-not (Test-Path $Exe)) { return 'not installed' }
    $p = Start-Process $Exe -ArgumentList '--uninstall-check' -PassThru -WindowStyle Hidden
    if (-not $p.WaitForExit(60000)) { try { $p.Kill() } catch {}; return 'hung' }
    "exit $($p.ExitCode)"
}
# SHA-256 of every file in both data folders: relative name -> hash.
function Hashes {
    $h = [ordered]@{}
    foreach ($root in $Data, $Store) {
        if (-not (Test-Path $root)) { continue }
        foreach ($f in Get-ChildItem $root -Recurse -File -Force -ErrorAction SilentlyContinue) {
            $h["$root|$($f.FullName.Substring($root.Length))"] = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash
        }
    }
    $h
}
function HashesDiff($before, $after) {
    $missing = @($before.Keys | Where-Object { -not $after.Contains($_) })
    $changed = @($before.Keys | Where-Object { $after.Contains($_) -and $after[$_] -ne $before[$_] })
    $added = @($after.Keys | Where-Object { -not $before.Contains($_) })
    @{ Missing = $missing; Changed = $changed; Added = $added }
}
function InnoLog($tag) { $f = "$Out\uninstall-$tag.log"; if (Test-Path $f) { Get-Content -Raw $f } else { '' } }

Add-Type -TypeDefinition @'
using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;
namespace SilDlg {
public static class D {
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr p, EnumProc f, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr h);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
    public static string Cls(IntPtr h) { var s = new StringBuilder(256); GetClassNameW(h, s, 256); return s.ToString(); }
    public static string Txt(IntPtr h) { var s = new StringBuilder(8192); GetWindowTextW(h, s, 8192); return s.ToString(); }
    // Visible top-level windows of the given processes.
    public static IntPtr[] Windows(int[] pids) {
        var set = new HashSet<int>(pids); var r = new List<IntPtr>();
        EnumWindows((h, l) => { uint pid; GetWindowThreadProcessId(h, out pid); if (IsWindowVisible(h) && set.Contains((int)pid)) r.Add(h); return true; }, IntPtr.Zero);
        return r.ToArray();
    }
    public static int[] AllDialogPids() {
        var r = new List<int>();
        EnumWindows((h, l) => { if (IsWindowVisible(h) && Cls(h) == "#32770") { uint pid; GetWindowThreadProcessId(h, out pid); r.Add((int)pid); } return true; }, IntPtr.Zero);
        return r.ToArray();
    }
    public static int Pid(IntPtr h) { uint pid; GetWindowThreadProcessId(h, out pid); return (int)pid; }
    public static string Body(IntPtr b) {
        var sb = new StringBuilder();
        EnumChildWindows(b, (h, l) => { if (Cls(h) == "Static") { var t = Txt(h); if (t.Length > 0) sb.Append(t).Append(' '); } return true; }, IntPtr.Zero);
        return sb.ToString().Replace("\r", " ").Replace("\n", " ");
    }
    public static int[] ButtonIds(IntPtr b) {
        var r = new List<int>();
        EnumChildWindows(b, (h, l) => { if (Cls(h) == "Button") r.Add(GetDlgCtrlID(h)); return true; }, IntPtr.Zero);
        return r.ToArray();
    }
}}
'@
$IDOK = 1; $IDCANCEL = 2; $IDYES = 6; $IDNO = 7
# The uninstaller's processes: unins000.exe and the copy it starts from a
# temporary folder (Inno 6.7: %TEMP%\is-*-uninstall.tmp\_unins.tmp; %TEMP%
# may be an 8.3 path in Sandbox, so folders are matched by name).
$script:baseline = @{}
function Procs {
    @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
        -not $script:baseline.ContainsKey($_.Id) -and (
            $_.Name -like 'unins*' -or $_.Name -like '_iu*' -or $_.Name -like '_unins*' -or
            ($_.Path -and ($_.Path -like "*\Warden\*" -or $_.Path -like '*\Temp\*')))
    })
}

# Runs the uninstaller with $switches. $answer: body -> button id to press
# at once, or $null to leave the box alone for $observe seconds, after
# which $fallback (body -> id) answers it. Sets $script:run: Code, Seconds,
# Finished (exited by itself, no fallback answer needed), Boxes (bodies and
# button ids).
function RunUninstall($tag, $switches, [scriptblock]$answer, [scriptblock]$fallback, [int]$observe = 90) {
    $logFile = "$Out\uninstall-$tag.log"
    Log "- command: ``unins000.exe $switches /LOG=...``; uninstall-check before: $(UninstallCheck)"
    $script:baseline = @{}; foreach ($x in Get-Process) { $script:baseline[$x.Id] = 1 }
    $t0 = Get-Date
    $as = if ($script:cred) { @{ Credential = $script:cred; LoadUserProfile = $true; WorkingDirectory = 'C:\' } } else { @{} }
    $p = Start-Process "$App\unins000.exe" -ArgumentList "$switches /LOG=`"$logFile`"" -PassThru @as
    $null = $p.Handle   # keeps the exit code readable after exit
    $seen = @{}; $boxes = @(); $named = @{}; $fallbackUsed = $false
    $deadline = $t0.AddMinutes(6)
    while ((Get-Date) -lt $deadline) {
        $procs = Procs
        foreach ($x in $procs) { if (-not $named.ContainsKey($x.Id)) { $named[$x.Id] = 1; Log "- t+$([int]((Get-Date) - $t0).TotalSeconds)s uninstaller process ``$($x.Name)`` pid $($x.Id)" } }
        $pids = [int[]]@(@($procs | ForEach-Object { $_.Id }) + @([SilDlg.D]::AllDialogPids()))
        foreach ($w in [SilDlg.D]::Windows($pids)) {
            $cls = [SilDlg.D]::Cls($w)
            $key = "$w"
            if (-not $seen.ContainsKey($key)) {
                $seen[$key] = @{ At = Get-Date; Answered = $false }
                $el = [int]((Get-Date) - $t0).TotalSeconds
                if ($cls -eq '#32770') {
                    $body = [SilDlg.D]::Body($w); $ids = @([SilDlg.D]::ButtonIds($w))
                    $boxes += , @{ Body = $body; Buttons = ($ids -join ','); Title = [SilDlg.D]::Txt($w) }
                    Log "- t+${el}s message box ``$([SilDlg.D]::Txt($w))``: ``$body`` (buttons $($ids -join ','))"
                } else {
                    Log "- t+${el}s window class ``$cls`` title ``$([SilDlg.D]::Txt($w))``"
                }
            }
            if ($cls -ne '#32770' -or $seen[$key].Answered) { continue }
            $body = [SilDlg.D]::Body($w)
            $id = & $answer $body
            $waited = ((Get-Date) - $seen[$key].At).TotalSeconds
            if ($null -eq $id -and $waited -ge $observe) {
                $id = & $fallback $body
                $fallbackUsed = $true
                Log "  - left alone for $([int]$waited) s: the uninstaller was still waiting on it; answered $id (fallback)"
            } elseif ($null -ne $id) {
                Log "  - answered $id"
            }
            if ($null -ne $id) {
                # A one-button (OK) box's button has control id 2, not IDOK.
                $ids = @([SilDlg.D]::ButtonIds($w))
                if ($ids.Count -eq 1 -and $ids -notcontains $id) { $id = $ids[0] }
                $seen[$key].Answered = $true
                [void][SilDlg.D]::PostMessageW($w, 0x0111, [IntPtr]$id, [IntPtr]::Zero)   # WM_COMMAND
            }
        }
        if ($p.HasExited -and (Procs).Count -eq 0) { break }
        Start-Sleep -Milliseconds 500
    }
    $el = [int]((Get-Date) - $t0).TotalSeconds
    $exited = $p.HasExited
    if (-not $exited) { Log "- DID NOT FINISH in 6 min"; foreach ($x in Procs) { try { $x.Kill() } catch {} } }
    Start-Sleep 3
    $code = if ($exited) { $p.ExitCode } else { 'killed' }
    Log "- uninstaller exit code: $code; elapsed $el s; message boxes seen: $($boxes.Count); Inno log: ``uninstall-$tag.log``"
    $script:run = @{ Code = $code; Seconds = $el; Finished = ($exited -and -not $fallbackUsed); Boxes = $boxes; Log = (InnoLog $tag) }
}
$none = { param($b) $null }
$cancel = { param($b) $IDCANCEL }

# The checks shared by A and B: a silent uninstall with changes in effect.
function CheckKept($applied, $h0) {
    Check 'finished on its own (no box, nothing answered) within 6 min' ($script:run.Finished -and $script:run.Boxes.Count -eq 0) "exit $($script:run.Code), $($script:run.Seconds) s, boxes $($script:run.Boxes.Count)"
    Check 'exit code 0' ($script:run.Code -eq 0) "$($script:run.Code)"
    Check 'Warden uninstalled (program files and uninstall entry gone)' (-not (Test-Path $Exe) -and @(UninstallEntries).Count -eq 0)
    $diff = ValuesDiff (Values) $applied
    Check 'every applied Windows value is still the changed value (value and type)' ($diff.Count -eq 0) $(if ($diff.Count) { $diff -join '; ' } else { ValuesText (Values) })
    $d = HashesDiff $h0 (Hashes)
    Check "every file in both data folders still present and byte-identical (SHA-256, $($h0.Count) files)" ($d.Missing.Count -eq 0 -and $d.Changed.Count -eq 0) "missing: $($d.Missing -join ', '); changed: $($d.Changed -join ', ')"
    Check 'the only new file is the notice' (($d.Added.Count -eq 1) -and ($d.Added[0] -like "*\$NoticeName")) "added: $($d.Added -join ', ')"
    $text = if (Test-Path -LiteralPath $Notice) { [IO.File]::ReadAllText($Notice) } else { '' }
    Check 'the notice file exists and says the changes remain and how to put them back' ($text -match 'still in effect' -and $text -match 'install Warden again' -and $text -match 'Revert everything') ("``" + ($text -replace "`r`n", ' / ') + "``")
    Check 'the uninstall log says the changes were not undone and remain' ($script:run.Log -match [regex]::Escape($KeptLine))
    Check 'the uninstall log says the notice was written' ($script:run.Log -match 'Notice written: ')
    Check 'the data prompt was not reached (data kept without asking)' ($script:run.Log -match 'Warden''s data was kept' -and $script:run.Log -notmatch 'Also delete')
    Check 'nothing was undone (--revert-all not run)' ($script:run.Log -notmatch 'revert-all')
}

# ---------------------------------------------------------------------------
Section 'set-up' 'Set-up: install, make two per-user changes through Warden'
$c = Install
Check 'silent install' ($c -eq 0 -and (Installed)) "exit $c"
$rel = [IO.File]::ReadAllBytes($Exe); $relHash = (Get-FileHash $Exe).Hash
Copy-Item "$env:windir\System32\cmd.exe" "$Pub\wardenupg.exe" -Force
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
New-Item -Force $run -ErrorAction SilentlyContinue | Out-Null
Set-ItemProperty $run -Name WardenUpgU -Value "$Pub\wardenupg.exe" -Type String
$script:before = Values
Log "- values before Warden changed anything: $(ValuesText $script:before)"
function Seed {
    Write-ExeBytes $Exe ([IO.File]::ReadAllBytes("$In\warden-e2e.exe"))
    $si = New-Object Diagnostics.ProcessStartInfo
    $si.FileName = $Exe; $si.Arguments = '--e2e-window upgrade-seed-user'; $si.UseShellExecute = $false
    $si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true
    $sp = [Diagnostics.Process]::Start($si)
    $o = $sp.StandardOutput.ReadToEndAsync(); $e = $sp.StandardError.ReadToEndAsync()
    if (-not $sp.WaitForExit(300000)) { try { $sp.Kill() } catch {} }
    ($o.Result + $e.Result) | Set-Content "$Out\e2e-seed-user.txt" -Encoding utf8
    Write-ExeBytes $Exe $rel
    ($o.Result -match '(?m)^E2E RESULT ok') -and ((Get-FileHash $Exe).Hash -eq $relHash)
}
$seeded = Seed
$applied = Values
Log "- values after Warden's changes: $(ValuesText $applied)"
Check 'Warden (e2e build) applied game_mode and switched off startup entry WardenUpgU; release warden.exe back in place' $seeded
Check 'the changes are visible in the registry' ((ValuesDiff $applied $script:before).Count -ge 3) ((ValuesDiff $applied $script:before) -join '; ')
Check 'uninstall-check reports changes in effect' ((UninstallCheck) -eq 'exit 10')
if (-not $seeded) { Log '- seeding failed, stopping'; Finish-All }

# ---------------------------------------------------------------------------
Section 'E' 'Case E: Warden open, changes in effect, silent uninstall'
$gui = Start-Process $Exe -PassThru
Start-Sleep 20
$holder = $null
$how = 'Warden''s window'
# Without a GPU Warden can't open its window and says so in a message box
# (0.9.0), staying alive until it is closed. That box is not the
# uninstaller's: close Warden and use the stand-in below.
$startBox = (-not $gui.HasExited) -and (@([SilDlg.D]::AllDialogPids()) -contains $gui.Id)
if ($startBox) {
    $boxText = (@([SilDlg.D]::Windows([int[]]@($gui.Id))) | ForEach-Object { [SilDlg.D]::Body($_) }) -join ' '
    Log "- Warden's window couldn't open in Sandbox and showed its start-failure message (closed by the test): ``$boxText``"
}
if ($startBox -or $gui.HasExited -or (UninstallCheck) -ne 'exit 3') {
    # Sandbox has no GPU for Warden's OpenGL window: hold Warden's
    # single-instance mutex instead, which is what "open" means to both the
    # uninstaller (AppMutex) and warden.exe --uninstall-check.
    if (-not $gui.HasExited) { try { $gui.Kill() } catch {} }
    $how = "a stand-in holding Warden's single-instance mutex (Warden's window exited: $($gui.HasExited), exit $(if ($gui.HasExited) { $gui.ExitCode }))"
    $holder = Start-Process powershell -ArgumentList '-NoProfile -Command "$m = New-Object Threading.Mutex($false, ''Local\Warden.SingleInstance''); Start-Sleep 1800"' -PassThru -WindowStyle Hidden
    Start-Sleep 5
}
Log "- Warden open: $how; uninstall-check: $(UninstallCheck)"
foreach ($sw in '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART', '/SILENT /NORESTART') {
    $tag = if ($sw -like '/VERYSILENT*') { 'e1' } else { 'e2' }
    Log "`n### $tag`: ``$sw```n"
    $h0 = Hashes
    RunUninstall $tag $sw $none $cancel 60
    Check "$tag finished on its own (no box) within 6 min" ($script:run.Finished -and $script:run.Boxes.Count -eq 0) "exit $($script:run.Code), $($script:run.Seconds) s, boxes: $(($script:run.Boxes | ForEach-Object { $_.Body }) -join ' | ')"
    Check "$tag exit code not 0" ($script:run.Code -ne 0 -and $script:run.Code -ne 'killed') "$($script:run.Code)"
    Check "$tag Warden still installed (program files, uninstaller, uninstall entry)" (Installed)
    Check "$tag the warden.exe is unchanged" ((Get-FileHash $Exe -ErrorAction SilentlyContinue).Hash -eq $relHash)
    $diff = ValuesDiff (Values) $applied
    Check "$tag Windows values unchanged" ($diff.Count -eq 0) ($diff -join '; ')
    $d = HashesDiff $h0 (Hashes)
    Check "$tag data folders unchanged ($($h0.Count) files)" ($d.Missing.Count + $d.Changed.Count + $d.Added.Count -eq 0) "missing: $($d.Missing -join ', '); changed: $($d.Changed -join ', '); added: $($d.Added -join ', ')"
    $why = if ($script:run.Log -match 'Warden is still open, so this silent uninstall stopped') { "Warden's own check (log: Warden is still open, so this silent uninstall stopped)" } elseif ($script:run.Log -match '(?i)running') { "Inno's AppMutex check" } else { 'not found in the log' }
    Check "$tag the log says why it stopped" ($why -ne 'not found in the log') $why
    Check "$tag Warden (or the stand-in) still running" ($(if ($holder) { -not $holder.HasExited } else { -not $gui.HasExited }))
}
if ($holder) { try { $holder.Kill() } catch {} } else { try { $gui.Kill() } catch {} }
Start-Sleep 3
Check 'Warden closed again for the next cases' ((UninstallCheck) -eq 'exit 10')

# ---------------------------------------------------------------------------
Section 'F' 'Case F: interactive uninstall (no switches), the undo prompt is unchanged'
$UndoText = ('Warden still has changes or records on this PC (for example tweaks, DNS, game priorities or startup apps). ' +
    'Game priorities Warden can''t confirm as its own are listed, never changed.  ' +
    'Yes: undo all of them now, then uninstall (recommended). ' +
    'No: keep them and uninstall. They stay as they are, and you can change them back in Windows yourself. ' +
    'Cancel: don''t uninstall. ')
$h0 = Hashes
# Inno's own "Are you sure...?" gets Yes; Warden's undo prompt gets Cancel.
RunUninstall 'f' '/NORESTART' { param($b) if ($b -match 'still has changes or records') { $IDCANCEL } elseif ($b -match '(?i)are you sure') { $IDYES } else { $null } } $cancel 60
$undo = @($script:run.Boxes | Where-Object { $_.Body -match 'still has changes or records' })
$norm = { param($s) ($s -replace '\s+', ' ').Trim() }
Check 'the undo prompt appeared' ($undo.Count -eq 1)
Check 'its text is the same as before' ($undo.Count -eq 1 -and (& $norm $undo[0].Body) -eq (& $norm $UndoText)) $(if ($undo.Count) { "``$($undo[0].Body)``" })
Check 'its buttons are Yes, No, Cancel' ($undo.Count -eq 1 -and $undo[0].Buttons -eq '6,7,2') $(if ($undo.Count) { $undo[0].Buttons })
Check 'Cancel stopped the uninstall (exit code not 0), Warden still installed' ($script:run.Code -ne 0 -and (Installed)) "exit $($script:run.Code)"
Check 'no silent-uninstall line or notice' ($script:run.Log -notmatch [regex]::Escape($KeptLine) -and -not (Test-Path -LiteralPath $Notice))
$diff = ValuesDiff (Values) $applied
Check 'Windows values unchanged' ($diff.Count -eq 0) ($diff -join '; ')
$d = HashesDiff $h0 (Hashes)
Check "data folders unchanged ($($h0.Count) files)" ($d.Missing.Count + $d.Changed.Count + $d.Added.Count -eq 0) "missing: $($d.Missing -join ', '); changed: $($d.Changed -join ', '); added: $($d.Added -join ', ')"

# ---------------------------------------------------------------------------
Section 'A' 'Case A: changes in effect, /VERYSILENT /SUPPRESSMSGBOXES'
$h0 = Hashes
Log "- files in both data folders before: $($h0.Count) ($(($h0.Keys | ForEach-Object { $_ -replace '^.*\|', '' }) -join ', '))"
Check 'no notice before the uninstall' (-not (Test-Path -LiteralPath $Notice))
RunUninstall 'a' '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' $none $cancel 90
CheckKept $applied $h0
if (Test-Path -LiteralPath $Notice) { Copy-Item -LiteralPath $Notice "$Out\notice-after-A.txt" -Force }

# ---------------------------------------------------------------------------
Section 'B' 'Case B: changes in effect (reinstalled over the kept data), /SILENT'
$c = Install
Check 'silent reinstall over the kept data' ($c -eq 0 -and (Installed) -and (Get-FileHash $Exe).Hash -eq $relHash) "exit $c"
Check 'uninstall-check still reports changes in effect' ((UninstallCheck) -eq 'exit 10')
# Case A's notice is moved aside (test only) so this run writes its own.
Move-Item -LiteralPath $Notice "$Pub\notice-from-A.txt" -Force -ErrorAction SilentlyContinue
$h0 = Hashes
RunUninstall 'b' '/SILENT /NORESTART' $none $cancel 90
CheckKept $applied $h0

# ---------------------------------------------------------------------------
Section 'C' 'Case C: reinstall after the silent uninstall, then undo all'
$c = Install
Check 'silent reinstall over the kept data' ($c -eq 0 -and (Installed)) "exit $c"
Check 'the reinstalled Warden sees the changes (uninstall-check exit 10)' ((UninstallCheck) -eq 'exit 10')
# Overview's Revert everything and the uninstaller's "undo all" run the same
# revert::revert_everything; --revert-all is its command-line path.
$sum = "$env:TEMP\warden-uninstall-revert.txt"
Remove-Item $sum -ErrorAction SilentlyContinue
$p = Start-Process $Exe -ArgumentList '--revert-all' -PassThru -WindowStyle Hidden
$ok = $p.WaitForExit(180000)
$summary = if (Test-Path $sum) { Get-Content -Raw $sum } else { '' }
Check 'undo all (warden.exe --revert-all) succeeded' ($ok -and $p.ExitCode -eq 0) "exit $(if ($ok) { $p.ExitCode } else { 'hung' }); ``$summary``"
$now = Values
foreach ($k in $script:before.Keys) {
    Check "$k restored to its value before Warden (value and type)" ((Norm $now[$k]) -eq (Norm $script:before[$k])) "now ``$($now[$k])``, before ``$($script:before[$k])``"
}
Log "- raw values now: $(ValuesText $now) (before: $(ValuesText $script:before))"
Check 'nothing in effect any more (uninstall-check exit 0)' ((UninstallCheck) -eq 'exit 0')

# ---------------------------------------------------------------------------
Section 'D' 'Case D: nothing in effect, data present, /VERYSILENT /SUPPRESSMSGBOXES'
Move-Item -LiteralPath $Notice "$Pub\notice-from-B.txt" -Force -ErrorAction SilentlyContinue
$h0 = Hashes
RunUninstall 'd' '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' $none $cancel 90
Check 'finished on its own (no box) within 6 min' ($script:run.Finished -and $script:run.Boxes.Count -eq 0) "exit $($script:run.Code), $($script:run.Seconds) s"
Check 'exit code 0' ($script:run.Code -eq 0) "$($script:run.Code)"
Check 'Warden uninstalled' (-not (Test-Path $Exe) -and @(UninstallEntries).Count -eq 0)
$d = HashesDiff $h0 (Hashes)
Check "data kept, unchanged ($($h0.Count) files)" ($h0.Count -gt 0 -and $d.Missing.Count + $d.Changed.Count + $d.Added.Count -eq 0) "missing: $($d.Missing -join ', '); changed: $($d.Changed -join ', '); added: $($d.Added -join ', ')"
Check 'no notice and no "changes kept" log line (nothing was in effect)' (-not (Test-Path -LiteralPath $Notice) -and $script:run.Log -notmatch [regex]::Escape($KeptLine))
Check 'the log says the data was kept' ($script:run.Log -match 'Warden''s data was kept\. No changes were in effect')

# ---------------------------------------------------------------------------
Section 'G' 'Case G: changes in effect, uninstaller run as another administrator (interactive, then /SILENT)'
$c = Install
$seeded = Seed
$applied = Values
Check 'installed again, changes made again' ($c -eq 0 -and $seeded -and (UninstallCheck) -eq 'exit 10')
Move-Item -LiteralPath $Notice "$Pub\notice-from-D.txt" -Force -ErrorAction SilentlyContinue
$pw = ConvertTo-SecureString ('Wt!' + [guid]::NewGuid().ToString('N').Substring(0, 12)) -AsPlainText -Force
New-LocalUser -Name 'wtest' -Password $pw -PasswordNeverExpires | Out-Null
Add-LocalGroupMember -Group 'Administrators' -Member 'wtest'
$script:cred = New-Object System.Management.Automation.PSCredential ('wtest', $pw)
$p = Start-Process $Exe -ArgumentList '--uninstall-check' -Credential $script:cred -LoadUserProfile -WorkingDirectory 'C:\' -Wait -PassThru -WindowStyle Hidden
Check 'uninstall-check as the other administrator answers 13' ($p.ExitCode -eq 13) "exit $($p.ExitCode)"
$h0 = Hashes
RunUninstall 'g1' '/NORESTART' { param($b) if ($b -match 'different administrator account') { $IDNO } elseif ($b -match '(?i)are you sure') { $IDYES } else { $null } } $cancel 60
$other = @($script:run.Boxes | Where-Object { $_.Body -match 'different administrator account' })
Check 'it says the signed-in account has changes it can''t undo' ($other.Count -eq 1) $(if ($other.Count) { "``$($other[0].Body)``" })
Check 'No stopped it, Warden still installed' ($script:run.Code -ne 0 -and (Installed)) "exit $($script:run.Code)"
$d = HashesDiff $h0 (Hashes)
Check 'data folders unchanged' ($d.Missing.Count + $d.Changed.Count + $d.Added.Count -eq 0) "changed: $($d.Changed -join ', '); added: $($d.Added -join ', ')"
RunUninstall 'g2' '/SILENT /NORESTART' $none $cancel 60
CheckKept $applied $h0
$script:cred = $null

# ---------------------------------------------------------------------------
Section 'H' 'Case H: warden.exe is not the one setup installed (/SILENT)'
$c = Install
Check 'installed again' ($c -eq 0 -and (Installed)) "exit $c"
Move-Item -LiteralPath $Notice "$Pub\notice-from-G.txt" -Force -ErrorAction SilentlyContinue
Write-ExeBytes $Exe ($rel + [byte[]](0))
$h0 = Hashes
RunUninstall 'h' '/SILENT /NORESTART' $none $cancel 60
Check 'finished on its own (no box) within 6 min' ($script:run.Finished -and $script:run.Boxes.Count -eq 0) "exit $($script:run.Code), $($script:run.Seconds) s"
Check 'Warden uninstalled' ($script:run.Code -eq 0 -and @(UninstallEntries).Count -eq 0) "exit $($script:run.Code)"
$d = HashesDiff $h0 (Hashes)
Check 'data kept, unchanged' ($h0.Count -gt 0 -and $d.Missing.Count + $d.Changed.Count + $d.Added.Count -eq 0) "changed: $($d.Changed -join ', '); added: $($d.Added -join ', ')"
Check 'the log says nothing was undone' ($script:run.Log -match 'isn''t the one setup installed')

# ---------------------------------------------------------------------------
Section 'I' 'Case I: warden.exe is missing (interactive, then /SILENT)'
$c = Install
Check 'installed again' ($c -eq 0 -and (Installed)) "exit $c"
Remove-Item -LiteralPath $Exe -Force
$h0 = Hashes
RunUninstall 'i1' '/NORESTART' { param($b) if ($b -match 'is missing') { $IDNO } elseif ($b -match '(?i)are you sure') { $IDYES } else { $null } } $cancel 60
$miss = @($script:run.Boxes | Where-Object { $_.Body -match 'is missing' })
Check 'it says nothing can be checked, and where the records stay' ($miss.Count -eq 1 -and $miss[0].Body -match 'ProgramData') $(if ($miss.Count) { "``$($miss[0].Body)``" })
Check 'No stopped it, still installed' ($script:run.Code -ne 0 -and @(UninstallEntries).Count -eq 1) "exit $($script:run.Code)"
RunUninstall 'i2' '/SILENT /NORESTART' $none $cancel 60
Check 'finished on its own (no box) within 6 min' ($script:run.Finished -and $script:run.Boxes.Count -eq 0) "exit $($script:run.Code), $($script:run.Seconds) s"
Check 'Warden uninstalled' ($script:run.Code -eq 0 -and @(UninstallEntries).Count -eq 0) "exit $($script:run.Code)"
$d = HashesDiff $h0 (Hashes)
Check 'data kept, unchanged' ($h0.Count -gt 0 -and $d.Missing.Count + $d.Changed.Count + $d.Added.Count -eq 0) "changed: $($d.Changed -join ', '); added: $($d.Added -join ', ')"
Check 'the log says nothing was checked or undone' ($script:run.Log -match 'warden\.exe is missing')

Finish-All
