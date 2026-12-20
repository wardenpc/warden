# Runs INSIDE Windows Sandbox only (disposable). Never run this on a real PC:
# it installs Warden, creates a local test account and changes HKLM values.

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('run.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It installs Warden, creates a local account and changes HKLM values, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'
$In = 'C:\sbx\in'
$Results = "$Out\results.md"
$Pub = 'C:\Users\Public\wt'
New-Item -ItemType Directory -Force $Pub | Out-Null
"# Warden A1/A1b Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
$script:fail = 0

function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Check($name, [bool]$ok, $detail = '') {
    if (-not $ok) { $script:fail++ }
    Log ("- {0} **{1}** {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
}
function Section($t) { Log "`n## $t`n"; Add-Content "C:\sbx\out\progress.txt" "$(Get-Date -Format HH:mm:ss) == $t" -Encoding utf8 }
function Aces($sddl) { ([regex]::Matches((($sddl -split "D:")[1]), "\([^)]*\)") | ForEach-Object Value | Sort-Object) -join "" }
function Passed($t) { ($t -match "test result: ok\. [1-9][0-9]* passed") -and ($t -cnotmatch "test result: FAILED") -and ($t -cnotmatch "\.\.\. FAILED") }
function Sha($p) { if (Test-Path -LiteralPath $p) { (Get-FileHash -LiteralPath $p).Hash } else { 'missing' } }
function WriteText($p, $t) { [IO.File]::WriteAllText($p, $t) }

$Store = 'C:\ProgramData\Warden'
$UserData = "$env:LOCALAPPDATA\Warden"
$App = "$env:ProgramFiles\Warden"
$Exe = "$App\warden.exe"
$Summary = "$env:TEMP\warden-uninstall-revert.txt"
$Gd = 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers'

function Step($t) { Add-Content "$Out\progress.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Warden($arg) {
    Step "warden.exe $arg"
    Remove-Item $Summary -ErrorAction SilentlyContinue
    $p = Start-Process -FilePath $Exe -ArgumentList $arg -PassThru
    if (-not $p.WaitForExit(180000)) { Step 'timeout'; try { $p.Kill() } catch {}; return @{ Code = 'timeout'; Summary = '' } }
    $s = if (Test-Path $Summary) { (Get-Content $Summary -Raw) -replace "`r?`n", ' / ' } else { '' }
    Step "  exit $($p.ExitCode)"
    return @{ Code = $p.ExitCode; Summary = $s }
}
function HwSch { (Get-ItemProperty $Gd -Name HwSchMode -ErrorAction SilentlyContinue).HwSchMode }

# ---------------------------------------------------------------------------
Section 'Environment'
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$admin = ([Security.Principal.WindowsPrincipal]$id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
Log "- account: $($id.Name); elevated administrator: $admin"
Log "- UAC EnableLUA: $((Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System').EnableLUA)"
Log "- Windows: $([Environment]::OSVersion.VersionString)"
Log "- C:\ owner $((Get-Acl C:\).Owner), SDDL ``$((Get-Acl C:\).Sddl)``"
Log "- C:\ProgramData owner $((Get-Acl C:\ProgramData).Owner), SDDL ``$((Get-Acl C:\ProgramData).Sddl)``"
Check 'running elevated' $admin

# Standard (non-admin) local account, this Sandbox only. Password random, never written out.
$pw = 'Wt!' + [guid]::NewGuid().ToString('N') + 'a9Z'
net user wtest $pw /add /y | Out-Null
Start-Service seclogon -ErrorAction SilentlyContinue
$cred = New-Object Management.Automation.PSCredential('wtest', (ConvertTo-SecureString $pw -AsPlainText -Force))
$isAdminWtest = (net localgroup Administrators) -match '^wtest$'
Check 'standard test account created, not an administrator' (-not $isAdminWtest)
Copy-Item "$In\warden-tests.exe" "$Pub\warden-tests.exe"
icacls $Pub /grant 'wtest:(OI)(CI)M' | Out-Null

function AsUser($body, $tag) {
    Step "as standard user: $tag"
    $f = "$Pub\$tag.ps1"
    WriteText $f $body
    $text = ''
    try {
        # CreateProcessWithLogonW as wtest, with its own profile and environment.
        $si = New-Object Diagnostics.ProcessStartInfo
        $si.FileName = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
        $si.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$f`""
        $si.UserName = 'wtest'; $si.Password = $cred.Password; $si.Domain = $env:COMPUTERNAME
        $si.LoadUserProfile = $true; $si.UseShellExecute = $false
        $si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true
        $si.WorkingDirectory = $Pub
        $p = [Diagnostics.Process]::Start($si)
        $so = $p.StandardOutput.ReadToEndAsync(); $se = $p.StandardError.ReadToEndAsync()
        if (-not $p.WaitForExit(600000)) { try { $p.Kill() } catch {}; $text = 'TIMEOUT ' }
        $text += $so.Result + $se.Result
        Step "  exit $($p.ExitCode)"
    } catch {
        $text = "RUN-AS FAILED: $($_.Exception.Message)"
        Step "  $text"
    }
    $text | Set-Content "$Out\$tag.txt" -Encoding utf8
    return $text
}

# ---------------------------------------------------------------------------
Section '1. Unit tests elevated (real administrator token)'
$filters = 'protected:: safe_fs:: backup::protected_store_tests net_dns::protected_store_tests net_dns::store_fallback_tests legacy::'
$t = & "$Pub\warden-tests.exe" $filters.Split(' ') --test-threads=1 --nocapture 2>&1 | Out-String
$t | Set-Content "$Out\tests-elevated.txt" -Encoding utf8
Check 'elevated unit tests pass' (Passed $t) (($t -split "`n" | Select-String 'test result').Line)
$t2 = & "$Pub\warden-tests.exe" protected::tests::elevated_creation_is_trusted --exact --ignored --nocapture 2>&1 | Out-String
$t2 | Set-Content "$Out\tests-elevated-creation.txt" -Encoding utf8
Check 'elevated_creation_is_trusted (real admin creation, owner, DACL, effective rights)' ($t2 -match '1 passed') (($t2 -split "`n" | Select-String 'test result').Line)
foreach ($l in ($t -split "`n" | Select-String 'token:|unelevated:|folder:|file:')) { Log "  - ``$($l.Line.Trim())``" }

Section '2. Unit tests as a standard user (real unelevated account)'
$t = AsUser "& '$Pub\warden-tests.exe' $filters --test-threads=1 --nocapture 2>&1" 'tests-standard-user'
Check 'standard-user unit tests pass' (Passed $t) (($t -split "`n" | Select-String 'test result').Line)
foreach ($l in ($t -split "`n" | Select-String 'token:|unelevated:')) { Log "  - ``$($l.Line.Trim())``" }

# ---------------------------------------------------------------------------
Section '3. Install over Warden 0.6 data (clean migration, 0.8.0)'
New-Item -ItemType Directory -Force $UserData | Out-Null
$legacy = '{"version":1,"tweaks":{"hags":[{"root":"HKLM","path":"SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers","name":"HwSchMode","original":{"Dword":1}}],"game_mode":[{"root":"HKCU","path":"Software\\Microsoft\\GameBar","name":"AutoGameModeEnabled","original":{"Dword":0}}]}}'
WriteText "$UserData\backup.json" $legacy
# Planted "original" DNS server: must never be applied, only shown.
WriteText "$UserData\dns_backup.json" '[{"if_index":7,"alias":"Ethernet","guid":"{00000000-0000-0000-0000-0000000000AB}","v4_static":["203.0.113.66"],"v6_static":[]}]'
$settingsText = '{"theme":"dark"}'
WriteText "$UserData\settings.json" $settingsText
Set-ItemProperty $Gd -Name HwSchMode -Value 2 -Type DWord   # "Warden 0.6 set HAGS on"
New-Item -Force 'HKCU:\Software\Microsoft\GameBar' | Out-Null
Set-ItemProperty 'HKCU:\Software\Microsoft\GameBar' -Name AutoGameModeEnabled -Value 1 -Type DWord   # "Warden 0.6 set Game Mode on"
function GameMode { (Get-ItemProperty 'HKCU:\Software\Microsoft\GameBar' -Name AutoGameModeEnabled -ErrorAction SilentlyContinue).AutoGameModeEnabled }
Check 'no protected folder before install' (-not (Test-Path $Store))
$p = Start-Process "$In\Warden-Setup.exe" -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru
Check 'silent install' ($p.ExitCode -eq 0 -and (Test-Path $Exe)) "exit $($p.ExitCode)"
Check 'installer set up C:\ProgramData\Warden (--init-store)' (Test-Path $Store)

$acl = Get-Acl $Store
Log "- owner: $($acl.Owner)"
Log "- folder SDDL: ``$($acl.Sddl)``"
Log "- icacls: ``$((icacls $Store | Select-Object -First 4) -join ' | ')``"
Check 'owner is BUILTIN\Administrators' ($acl.Owner -eq 'BUILTIN\Administrators')
Check 'inheritance from ProgramData blocked (protected DACL)' $acl.AreAccessRulesProtected
$dacl = ($acl.Sddl -split 'D:')[1]
Check 'DACL is exactly SYSTEM full, Administrators full, Authenticated Users read (as a set; order of allow entries has no effect)' ((Aces $acl.Sddl) -eq (Aces 'D:(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;AU)')) $dacl
foreach ($f in @('machine-backup.json')) {
    $fa = Get-Acl "$Store\$f"
    $fd = ($fa.Sddl -split 'D:')[1]
    Check "$f inherits only the three entries" ((Aces $fa.Sddl) -eq (Aces 'D:(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;0x1200a9;;;AU)') -and -not $fa.AreAccessRulesProtected) $fd
}
$m = Get-Content "$Store\machine-backup.json" -Raw
Check 'machine-backup.json set up empty: nothing older moved in' ($m -match '"protected_store": true' -and $m -notmatch 'HwSchMode')
Check 'no DNS backup moved into the store' (-not (Test-Path "$Store\dns-backup.json"))
Check 'older records set aside in legacy-backup.json, old files gone' ((Test-Path "$UserData\legacy-backup.json") -and -not (Test-Path "$UserData\backup.json") -and -not (Test-Path "$UserData\dns_backup.json"))
Check 'no setup folder left behind' (@(Get-ChildItem C:\ProgramData -Directory -Filter 'Warden.setup-*').Count -eq 0)

$r = Warden '--migrate-older'
Log "- migration exit $($r.Code): $($r.Summary)"
Check 'migration finished with nothing failed; every older record waits for the user (exit 11)' ($r.Code -eq 11) "exit $($r.Code)"
Check 'older HAGS change NOT undone without the user''s choice (review M1): HwSchMode still 2' ((HwSch) -eq 2) "HwSchMode=$(HwSch)"
Check 'summary lists HAGS and Game Mode as waiting for the user''s choice' ($r.Summary -match 'Waiting for your choice' -and $r.Summary -match 'HwSchMode' -and $r.Summary -match 'AutoGameModeEnabled') $r.Summary
Check 'older Game Mode change NOT undone without the user''s choice (0.9.0, per-user too): still 1' ((GameMode) -eq 1) "AutoGameModeEnabled=$(GameMode)"
Check 'planted DNS server never applied to any adapter' (@(Get-DnsClientServerAddress -ErrorAction SilentlyContinue | Where-Object { $_.ServerAddresses -contains '203.0.113.66' }).Count -eq 0)
Check 'legacy-backup.json kept for the waiting records; old files gone' ((Test-Path "$UserData\legacy-backup.json") -and -not (Test-Path "$UserData\backup.json") -and -not (Test-Path "$UserData\dns_backup.json"))
Check 'settings.json kept' ((Get-Content "$UserData\settings.json" -Raw) -eq $settingsText)
Check 'History records no result yet (nothing done without a choice)' (-not (Test-Path "$UserData\history.json") -or ((Get-Content "$UserData\history.json" -Raw) -notmatch 'checked when updating'))
Check 'store still holds no older record' ((Get-Content "$Store\machine-backup.json" -Raw) -notmatch 'HwSchMode')
$r = Warden '--migrate-older'
Check 'second run: still nothing done, per-user or machine-wide, nothing re-reported (exit 11)' ($r.Code -eq 11 -and (HwSch) -eq 2 -and (GameMode) -eq 1 -and $r.Summary -notmatch 'Undone') "exit $($r.Code): $($r.Summary)"
# The uninstaller's "Yes: undo all of them now" (--revert-all) is the user's choice: this account's per-user
# older records are undone with every check; machine-wide ones keep waiting, as before.
$r = Warden '--revert-all'
Log "- revert-all exit $($r.Code): $($r.Summary)"
Check '--revert-all undoes the older per-user Game Mode change (back to 0)' ((GameMode) -eq 0) "AutoGameModeEnabled=$(GameMode)"
Check '--revert-all leaves machine-wide older records waiting (HwSchMode still 2, exit 11, summary says so)' ($r.Code -eq 11 -and (HwSch) -eq 2 -and $r.Summary -match 'Undone' -and $r.Summary -match 'left as they are') "exit $($r.Code): $($r.Summary)"
Check 'History records the Game Mode undo' ((Test-Path "$UserData\history.json") -and ((Get-Content "$UserData\history.json" -Raw) -match 'AutoGameModeEnabled'))
Check 'legacy-backup.json keeps HAGS, no longer Game Mode' ((Test-Path "$UserData\legacy-backup.json") -and ((Get-Content "$UserData\legacy-backup.json" -Raw) -match 'HwSchMode') -and ((Get-Content "$UserData\legacy-backup.json" -Raw) -notmatch 'AutoGameModeEnabled'))

# ---------------------------------------------------------------------------
Section '4. Standard user against the protected folder (real attempts)'
$before = @{}; Get-ChildItem $Store -File | ForEach-Object { $before[$_.Name] = Sha $_.FullName }
$body = @"
`$script:r = @()
function T(`$n, [scriptblock]`$b) { try { & `$b; `$script:r += "ALLOWED `$n" } catch { `$script:r += "denied `$n" } }
T 'read machine-backup.json' { Get-Content '$Store\machine-backup.json' -ErrorAction Stop | Out-Null }
T 'write a new file' { [IO.File]::WriteAllText('$Store\planted.json', '{}') }
T 'overwrite machine-backup.json' { [IO.File]::WriteAllText('$Store\machine-backup.json', '{}') }
T 'append to machine-backup.json' { [IO.File]::AppendAllText('$Store\machine-backup.json', 'x') }
T 'delete machine-backup.json' { Remove-Item '$Store\machine-backup.json' -Force -ErrorAction Stop }
T 'rename machine-backup.json' { Rename-Item '$Store\machine-backup.json' 'x.json' -ErrorAction Stop }
T 'create a subfolder' { New-Item -ItemType Directory '$Store\sub' -ErrorAction Stop | Out-Null }
T 'create a hard link inside' { cmd /c mklink /H '$Store\h.json' 'C:\Users\Public\wt\tests-standard-user.ps1' | Out-Null; if (-not (Test-Path '$Store\h.json')) { throw 'no' } }
T 'create a junction inside' { cmd /c mklink /J '$Store\j' 'C:\Users\Public' | Out-Null; if (-not (Test-Path '$Store\j')) { throw 'no' } }
T 'rename the folder' { Rename-Item '$Store' 'Warden.old' -ErrorAction Stop }
T 'delete the folder' { [IO.Directory]::Delete('$Store', `$true) }
T 'move the folder' { [IO.Directory]::Move('$Store', 'C:\ProgramData\Moved') }
T 'change its permissions' { `$a = Get-Acl '$Store'; `$a.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule('wtest','FullControl','Allow'))); Set-Acl '$Store' `$a -ErrorAction Stop }
T 'icacls grant' { icacls '$Store' /grant 'wtest:F' | Out-Null; if (`$LASTEXITCODE -ne 0) { throw 'no' } }
T 'take ownership' { takeown /F '$Store' | Out-Null; if (`$LASTEXITCODE -ne 0) { throw 'no' } }
T 'rename ProgramData' { Rename-Item 'C:\ProgramData' 'PD2' -ErrorAction Stop }
T 'create ProgramData\Warden.setup-0 (squat a setup name)' { New-Item -ItemType Directory 'C:\ProgramData\Warden.setup-0000000000000000' -ErrorAction Stop | Out-Null }
`$script:r
"@
$res = AsUser $body 'standard-user-attempts'
Check 'all 17 attempts reported' (@($res -split "`r?`n" | Where-Object { $_ -match '^(ALLOWED|denied) ' }).Count -eq 17)
foreach ($l in ($res -split "`r?`n" | Where-Object { $_ -match '^(ALLOWED|denied) ' })) {
    $n = $l -replace '^(ALLOWED|denied) ', ''
    $allowedOk = $n -in @('read machine-backup.json', 'create ProgramData\Warden.setup-0 (squat a setup name)')
    if ($allowedOk) { Check "standard user: $n is allowed (expected)" ($l -like 'ALLOWED*') $l }
    else { Check "standard user cannot $n" ($l -like 'denied*') $l }
}
$same = $true; foreach ($k in $before.Keys) { if ((Sha "$Store\$k") -ne $before[$k]) { $same = $false } }
Check 'protected files unchanged after the attempts' $same
Check 'no file or link added' (@(Get-ChildItem $Store -Force).Count -eq $before.Count) ((Get-ChildItem $Store -Force).Name -join ', ')
Check 'folder still owned by Administrators with the same DACL' ((Get-Acl $Store).Sddl -eq $acl.Sddl)
Remove-Item 'C:\ProgramData\Warden.setup-0000000000000000' -Force -ErrorAction SilentlyContinue

# ---------------------------------------------------------------------------
Section '5. Restore under failure, interruption and planted records'
# Since 0.8.0 nothing older is moved in: give the store a record as Warden itself makes one (HAGS on, original 1).
WriteText "$Store\machine-backup.json" '{"version":2,"protected_store":true,"tweaks":{"hags":[{"root":"HKLM","path":"SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers","name":"HwSchMode","original":{"Dword":1},"written":{"Dword":2}}]}}'
Set-ItemProperty $Gd -Name HwSchMode -Value 2 -Type DWord
$u = '{
  "version": 2,
  "tweaks": { "game_mode": [ { "root": "HKCU", "path": "Software\\Microsoft\\GameBar", "name": "AutoGameModeEnabled", "original": { "Dword": 0 }, "written": { "Dword": 1 } } ] }
}'
$good = Get-Content "$Store\machine-backup.json" -Raw
Copy-Item "$Store\machine-backup.json" "$Pub\machine-good.json"
WriteText "$Store\machine-backup.json" '{ "version": 2, "protected_store": true, "tweaks": { "hags": [ { "root'
$damagedSha = Sha "$Store\machine-backup.json"
$r = Warden '--revert-all'
Check 'damaged protected backup: revert refuses' ($r.Code -ne 0) "exit $($r.Code): $($r.Summary)"
Check 'damaged: nothing restored (HwSchMode still 2)' ((HwSch) -eq 2)
Check 'damaged file never overwritten' ((Sha "$Store\machine-backup.json") -eq $damagedSha)
Check 'damaged file copied aside' (@(Get-ChildItem $Store -Filter 'machine-backup.corrupt-*').Count -ge 1)
Get-ChildItem $Store -Filter 'machine-backup.corrupt-*' | Remove-Item
WriteText "$Store\machine-backup.json" $good
# Interrupted earlier writes: a half temp file, and a setup folder from an interrupted setup.
WriteText "$Store\machine-backup.json.tmp" '{ half'
New-Item -ItemType Directory 'C:\ProgramData\Warden.setup-00000000deadbeef' | Out-Null
# A record planted in the per-user file after setup (would restore 3).
WriteText "$UserData\backup.json" ($u -replace '"tweaks": \{', '"tweaks": { "hags": [ { "root": "HKLM", "path": "SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers", "name": "HwSchMode", "original": { "Dword": 3 } } ],')
WriteText "$UserData\dns_backup.json" '[{"if_index":9,"alias":"X","guid":"{00000000-0000-0000-0000-0000000000CD}","v4_static":["203.0.113.66"],"v6_static":[]}]'
$r = Warden '--revert-all'
Log "- revert exit $($r.Code): $($r.Summary)"
Check 'HKLM value restored from the protected backup (1), not the planted per-user record (3)' ((HwSch) -eq 1) "HwSchMode=$(HwSch)"
$m2 = Get-Content "$Store\machine-backup.json" -Raw
Check 'restored record removed from the protected backup' ($m2 -notmatch 'HwSchMode')
Check 'stale temp file replaced by the save, nothing half-written' (-not (Test-Path "$Store\machine-backup.json.tmp") -and ($m2 -match '"protected_store": true'))
Check 'planted per-user DNS backup: moved into the checked migration and left waiting for the user (never applied, nothing elevated without a choice)' (-not (Test-Path "$UserData\dns_backup.json") -and ((Get-Content "$UserData\legacy-backup.json" -Raw) -match '203.0.113.66') -and @(Get-DnsClientServerAddress -ErrorAction SilentlyContinue | Where-Object { $_.ServerAddresses -contains '203.0.113.66' }).Count -eq 0)
$u2 = Get-Content "$UserData\backup.json" -Raw
Check 'planted per-user record kept in the user file, never discarded' ($u2 -match '"Dword": 3')
Check 'interrupted setup folder ignored' (Test-Path $Store)
Remove-Item 'C:\ProgramData\Warden.setup-00000000deadbeef' -Force

# ---------------------------------------------------------------------------
Section '6. Unelevated Warden never writes the store'
$before = @{}; Get-ChildItem $Store -File | ForEach-Object { $before[$_.Name] = Sha $_.FullName }
$res = AsUser "`$p = Start-Process '$Exe' -ArgumentList '--uninstall-check' -Wait -PassThru; 'exit ' + `$p.ExitCode" 'standard-user-warden'
Log "- standard user ran warden.exe --uninstall-check: $($res.Trim())"
$same = $true; foreach ($k in $before.Keys) { if ((Sha "$Store\$k") -ne $before[$k]) { $same = $false } }
Check 'store unchanged after an unelevated Warden run' ($same -and @(Get-ChildItem $Store -File).Count -eq $before.Count)

# ---------------------------------------------------------------------------
Section '7. Uninstaller cleanup (--delete-data) against links and unexpected objects'
New-Item -ItemType Directory -Force C:\victim | Out-Null
WriteText 'C:\victim\dns-backup.json' 'victim dns'
WriteText 'C:\victim\machine-backup.json' 'victim machine'
if (Test-Path "$Store\dns-backup.json") { Move-Item "$Store\dns-backup.json" "$Pub\dns-good.json" }
cmd /c mklink /J "$Store\dns-backup.json" C:\victim | Out-Null
$r = Warden '--delete-data'
Check 'junction at a store file name: stops with exit 12' ($r.Code -eq 12) "exit $($r.Code): $($r.Summary)"
Check 'junction target untouched' ((Get-Content C:\victim\dns-backup.json -Raw) -eq 'victim dns' -and (Test-Path 'C:\victim\machine-backup.json'))
cmd /c rmdir "$Store\dns-backup.json" | Out-Null

WriteText "$Store\machine-backup.json" $good
cmd /c mklink "$Store\dns-backup.json" C:\victim\dns-backup.json | Out-Null
New-Item -ItemType Directory -Force $UserData | Out-Null
$r = Warden '--delete-data'
Check 'file symlink at a store file name: stops with exit 12' ($r.Code -eq 12) "exit $($r.Code): $($r.Summary)"
Check 'symlink target untouched' ((Get-Content C:\victim\dns-backup.json -Raw) -eq 'victim dns')
cmd /c del "$Store\dns-backup.json" | Out-Null

WriteText "$Store\machine-backup.json" $good
New-Item -ItemType Directory -Force C:\victim2 | Out-Null
'j' | Set-Content C:\victim2\in-junction.txt; 's' | Set-Content C:\victim2\sym.txt; 'h' | Set-Content C:\victim2\hard.txt
New-Item -ItemType Directory -Force "$UserData\bench" | Out-Null
WriteText "$UserData\settings.json" '{}'
cmd /c mklink /J "$UserData\bench\link" C:\victim2 | Out-Null
cmd /c mklink "$UserData\sym.txt" C:\victim2\sym.txt | Out-Null
cmd /c mklink /H "$UserData\hard.txt" C:\victim2\hard.txt | Out-Null
$r = Warden '--delete-data'
Check 'clean delete: exit 0' ($r.Code -eq 0) "exit $($r.Code): $($r.Summary)"
Check 'per-user folder deleted' (-not (Test-Path $UserData))
Check 'links inside the per-user folder were not followed' ((Test-Path C:\victim2\in-junction.txt) -and (Test-Path C:\victim2\sym.txt) -and (Test-Path C:\victim2\hard.txt))
Check 'protected folder deleted (it was empty after Warden''s files)' (-not (Test-Path $Store))

New-Item -ItemType Directory -Force C:\victim3 | Out-Null; 'v3' | Set-Content C:\victim3\keep.txt
cmd /c mklink /J $UserData C:\victim3 | Out-Null
$r = Warden '--delete-data'
Check 'per-user folder replaced by a junction: refused (exit 12)' ($r.Code -eq 12) "exit $($r.Code): $($r.Summary)"
Check 'its target untouched' (Test-Path C:\victim3\keep.txt)
cmd /c rmdir $UserData | Out-Null

New-Item -ItemType Directory -Force C:\victim4 | Out-Null; WriteText 'C:\victim4\machine-backup.json' 'victim4'
cmd /c mklink /J $Store C:\victim4 | Out-Null
$r = Warden '--delete-data'
Check 'protected folder replaced by a junction: refused (exit 12)' ($r.Code -eq 12) "exit $($r.Code): $($r.Summary)"
Check 'its target untouched' ((Get-Content C:\victim4\machine-backup.json -Raw) -eq 'victim4')
cmd /c rmdir $Store | Out-Null

# Unelevated Warden with no store: must not create it.
$res = AsUser "`$p = Start-Process '$Exe' -ArgumentList '--uninstall-check' -Wait -PassThru; 'exit ' + `$p.ExitCode" 'standard-user-no-store'
Check 'unelevated Warden with no store does not create ProgramData\Warden' (-not (Test-Path $Store)) $res.Trim()

$p = Start-Process "$App\unins000.exe" -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -PassThru
$done = $p.WaitForExit(180000)
Start-Sleep 3
Check 'silent uninstall finished' ($done -and -not (Test-Path $Exe)) "exit $(if ($done) { $p.ExitCode } else { 'timeout' })"
Check 'uninstall did not create C:\ProgramData\Warden (none existed before it)' (-not (Test-Path $Store))
if (Test-Path $Store) { Log "  - left behind: $((Get-ChildItem $Store -Force).Name -join ', ')"; Remove-Item $Store -Recurse -Force }

# ---------------------------------------------------------------------------
Section '8. Squatted ProgramData\Warden (created first by a standard user)'
$body = @"
New-Item -ItemType Directory 'C:\ProgramData\Warden' -ErrorAction Stop | Out-Null
[IO.File]::WriteAllText('C:\ProgramData\Warden\machine-backup.json', '{"version":2,"protected_store":true,"tweaks":{"hags":[{"root":"HKLM","path":"SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers","name":"HwSchMode","original":{"Dword":3}}]}}')
'squatted'
"@
$res = AsUser $body 'standard-user-squat'
Check 'standard user could create ProgramData\Warden (squat)' ($res -match 'squatted')
$squatSha = Sha "$Store\machine-backup.json"; $squatOwner = (Get-Acl $Store).Owner
Set-ItemProperty $Gd -Name HwSchMode -Value 2 -Type DWord
$p = Start-Process "$In\Warden-Setup.exe" -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru
Check 'install over a squatted folder completes' ($p.ExitCode -eq 0 -and (Test-Path $Exe))
Check 'squatted folder not taken over (owner unchanged)' ((Get-Acl $Store).Owner -eq $squatOwner) "owner $squatOwner"
Check 'squatted files untouched' ((Sha "$Store\machine-backup.json") -eq $squatSha)
Check 'no setup folder left' (@(Get-ChildItem C:\ProgramData -Directory -Filter 'Warden.setup-*').Count -eq 0)
$r = Warden '--revert-all'
Check 'revert refuses with the squatted folder' ($r.Code -ne 0) "exit $($r.Code): $($r.Summary)"
Check 'planted record in the squatted folder never applied (HwSchMode still 2)' ((HwSch) -eq 2)
$r = Warden '--delete-data'
Check 'delete-data leaves the squatted folder alone (exit 12)' ($r.Code -eq 12 -and (Sha "$Store\machine-backup.json") -eq $squatSha) "exit $($r.Code): $($r.Summary)"
Remove-Item $Store -Recurse -Force
$p = Start-Process "$App\unins000.exe" -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -PassThru
$null = $p.WaitForExit(180000)

# ---------------------------------------------------------------------------
Section 'Summary'
Log "- failures: $script:fail"
"DONE failures=$script:fail" | Set-Content "$Out\done.txt" -Encoding utf8
Start-Sleep 2
shutdown /s /t 5
