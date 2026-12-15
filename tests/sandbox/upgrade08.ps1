# Upgrade from an installed Warden 0.8.0 to this version. Runs INSIDE Windows
# Sandbox only: it installs and uninstalls Warden and changes HKLM/HKCU values.
# Never run this on a real PC. Needs in\Warden-Setup-0.8.0.exe (plain Inno
# installer built from the 0.8.0 commit) and in\Warden-Setup.exe (this version).

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('upgrade08.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It installs and uninstalls Warden and changes HKLM/HKCU values, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'; $In = 'C:\sbx\in'
$Results = "$Out\results.md"
"# Warden upgrade-from-0.8.0 Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
$script:fail = 0
function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Check($name, [bool]$ok, $detail = '') {
    if (-not $ok) { $script:fail++ }
    Log ("- {0} **{1}** {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
}
function Section($t) { Log "`n## $t`n"; Step "== $t" }
function WriteText($p, $t) { [IO.File]::WriteAllText($p, $t, (New-Object Text.UTF8Encoding($false))) }
$Exe = "$env:ProgramFiles\Warden\warden.exe"
$Store = 'C:\ProgramData\Warden'
$UserData = "$env:LOCALAPPDATA\Warden"
$Summary = "$env:TEMP\warden-uninstall-revert.txt"
$Gd = 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers'
$Gb = 'HKCU:\Software\Microsoft\GameBar'
function HwSch { (Get-ItemProperty $Gd -Name HwSchMode -ErrorAction SilentlyContinue).HwSchMode }
function GameMode { (Get-ItemProperty $Gb -Name AutoGameModeEnabled -ErrorAction SilentlyContinue).AutoGameModeEnabled }
function UninstallEntries {
    @(Get-ChildItem 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall' -ErrorAction SilentlyContinue |
        ForEach-Object { Get-ItemProperty $_.PSPath } | Where-Object { $_.DisplayName -like 'Warden*' })
}
function Install($setup) {
    $p = Start-Process $setup -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -PassThru
    if (-not $p.WaitForExit(120000)) { try { $p.Kill() } catch {}; return 'hung' }
    $p.ExitCode
}
function Warden($arg) {
    Step "warden.exe $arg"
    Remove-Item $Summary -ErrorAction SilentlyContinue
    $p = Start-Process -FilePath $Exe -ArgumentList $arg -PassThru
    if (-not $p.WaitForExit(180000)) { try { $p.Kill() } catch {}; return @{ Code = 'timeout'; Summary = '' } }
    $s = if (Test-Path $Summary) { (Get-Content $Summary -Raw) -replace "`r?`n", ' / ' } else { '' }
    @{ Code = $p.ExitCode; Summary = $s }
}

Section '1. Install Warden 0.8.0'
$c = Install "$In\Warden-Setup-0.8.0.exe"
Check '0.8.0 silent install' ($c -eq 0 -and (Test-Path $Exe)) "exit $c"
$e = @(UninstallEntries)
Check 'one uninstall entry, version 0.8.0' ($e.Count -eq 1 -and $e[0].DisplayVersion -eq '0.8.0') (($e | ForEach-Object { $_.DisplayVersion }) -join ',')
Check '0.8.0 set up the protected store' (Test-Path "$Store\machine-backup.json")

Section '2. State as Warden 0.8.0 leaves it'
# Settings saved by 0.8.0 (format 2, a 0.8 theme, Performance Mode on, tour seen).
New-Item -ItemType Directory -Force $UserData | Out-Null
$settings = '{"version":2,"theme":"graphite","accent":"#B58AFF","glass":false,"motion":"on","performance_mode":true,"tour_seen":9}'
WriteText "$UserData\settings.json" $settings
# A per-user change 0.8.0 made and recorded (with the value it wrote).
New-Item -Force $Gb | Out-Null
Set-ItemProperty $Gb -Name AutoGameModeEnabled -Value 1 -Type DWord
WriteText "$UserData\backup.json" '{"version":2,"tweaks":{"game_mode":[{"root":"HKCU","path":"Software\\Microsoft\\GameBar","name":"AutoGameModeEnabled","original":{"Dword":0},"written":{"Dword":1},"origin":"current"}]}}'
# A machine-wide change 0.8.0 made, recorded in the protected store.
Set-ItemProperty $Gd -Name HwSchMode -Value 2 -Type DWord
$m = Get-Content "$Store\machine-backup.json" -Raw
$hags = '"hags": [ { "root": "HKLM", "path": "SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers", "name": "HwSchMode", "original": { "Dword": 1 }, "written": { "Dword": 2 }, "origin": "current" } ]'
$m = if ($m -match '"tweaks":\s*\{\s*\}') { $m -replace '"tweaks":\s*\{\s*\}', ('"tweaks": { ' + $hags + ' }') } else { $m -replace '"tweaks":\s*\{', ('"tweaks": { ' + $hags + ',') }
Step "store: $m"
WriteText "$Store\machine-backup.json" $m
$m07 = Get-Content "$Store\machine-backup.json" -Raw
Check 'protected store holds the 0.8.0 HAGS record' ($m07 -match 'HwSchMode')
Log "- 0.8.0 machine-backup.json: ``$($m07 -replace "`r?`n", ' ')``"

Section '3. Install this version over 0.8.0'
$c = Install "$In\Warden-Setup.exe"
Check 'silent upgrade install' ($c -eq 0 -and (Test-Path $Exe)) "exit $c"
$e = @(UninstallEntries)
Check 'still exactly one uninstall entry, now this version (not 0.8.0)' ($e.Count -eq 1 -and $e[0].DisplayVersion -ne '0.8.0' -and $e[0].DisplayVersion -match '^\d+\.\d+\.\d+$') (($e | ForEach-Object { $_.DisplayVersion }) -join ',')
$v = (Get-Item $Exe).VersionInfo
Log "- warden.exe FileVersion $($v.FileVersion), ProductVersion $($v.ProductVersion)"
$m08 = Get-Content "$Store\machine-backup.json" -Raw
Check 'the 0.8.0 HAGS record is still in the protected store (not dropped, not moved aside)' ($m08 -match 'HwSchMode')
Check 'settings.json kept as 0.8.0 saved it' ((Get-Content "$UserData\settings.json" -Raw) -eq $settings)
Check 'no change undone by the install itself' ((HwSch) -eq 2 -and (GameMode) -eq 1) "HwSchMode=$(HwSch) AutoGameModeEnabled=$(GameMode)"
Log "- legacy-backup.json present after upgrade: $(Test-Path "$UserData\legacy-backup.json")"
Log "- files in data folder: $((Get-ChildItem $UserData -Name) -join ', ')"

Section '4. Revert everything with this version (0.8.0 records)'
$r = Warden '--revert-all'
Log "- revert exit $($r.Code): $($r.Summary)"
Check 'machine-wide 0.8.0 change restored exactly (HwSchMode 2 -> 1)' ((HwSch) -eq 1) "HwSchMode=$(HwSch)"
Check 'per-user 0.8.0 change restored exactly (AutoGameModeEnabled 1 -> 0)' ((GameMode) -eq 0) "AutoGameModeEnabled=$(GameMode)"
Check 'revert reports success (exit 0)' ($r.Code -eq 0) "exit $($r.Code)"
Check 'restored record removed from the protected store' ((Get-Content "$Store\machine-backup.json" -Raw) -notmatch 'HwSchMode')

Section '5. Uninstall'
$u = Join-Path (Split-Path $Exe) 'unins000.exe'
$p = Start-Process $u -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -PassThru
$ok = $p.WaitForExit(120000)
Start-Sleep -Seconds 3
Check 'silent uninstall finished' ($ok -and $p.ExitCode -eq 0) "exit $($p.ExitCode)"
Check 'program files removed' (-not (Test-Path $Exe))
Check 'uninstall entry removed' (@(UninstallEntries).Count -eq 0)
Check 'settings kept after uninstall (data kept by default)' (Test-Path "$UserData\settings.json")

Section 'Summary'
Log "Failures: $script:fail"
"DONE failures=$script:fail" | Set-Content "$Out\done.txt" -Encoding utf8
