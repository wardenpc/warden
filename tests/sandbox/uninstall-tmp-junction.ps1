# Two uninstaller checks owed by the threat model (B6 residual risks).
# Runs INSIDE Windows Sandbox only (uninstall-tmp-junction.wsb): it installs
# and uninstalls Warden and creates folders and junctions under C:\. Never run
# it on a real PC.
#
# 1. Temporary folder. The uninstaller copies warden.exe into its private
#    {tmp}, checks the copy's SHA-256 and then runs it (warden.iss,
#    CheckedWarden). Between the check and the run, nobody but an
#    administrator may be able to change that copy. Checked on the folder
#    Inno actually creates, both by setup (held open at its first page) and
#    by the uninstaller (caught while it runs): its permissions must give
#    write access to no one but SYSTEM, Administrators and TrustedInstaller,
#    unless a High mandatory label with no-write-up keeps unelevated
#    processes of the same user out.
# 2. Junction at {app}\presentmon. [UninstallDelete] removes that folder.
#    A junction at that name, or one inside a real folder there, must never
#    lead the uninstaller to delete what it points to.
#
# In (C:\sbx\in): Warden-Setup.exe, this script.
# Out (C:\sbx\out): results-uninstall-tmp-junction.md, the uninstall logs,
# progress-uninstall-tmp-junction.txt and done-uninstall-tmp-junction.txt LAST.

$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('uninstall-tmp-junction.ps1: this is not Windows Sandbox. It installs and uninstalls Warden and creates junctions, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'; $In = 'C:\sbx\in'
$Results = "$Out\results-uninstall-tmp-junction.md"
$App = 'C:\Program Files\Warden'
"# Warden uninstaller temp folder and junction checks, Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress-uninstall-tmp-junction.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
$script:fail = 0; $script:pass = 0
function Check($name, [bool]$ok, $detail = '') {
    if ($ok) { $script:pass++ } else { $script:fail++ }
    Log ("- **{0}** {1} {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
    Step ("{0} {1}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name)
}

function Install {
    $p = Start-Process "$In\Warden-Setup.exe" -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -PassThru
    $p.WaitForExit(300000) | Out-Null
    (Test-Path "$App\warden.exe") -and (Test-Path "$App\unins000.exe")
}
function Uninstall($tag) {
    $log = "$Out\uninstall-$tag.log"
    $p = Start-Process "$App\unins000.exe" -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$log`"" -PassThru
    $p.WaitForExit(300000) | Out-Null
    # unins000.exe hands over to a copy of itself in %TEMP%: wait for that too.
    for ($i = 0; $i -lt 120 -and (Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like '_iu*' -or $_.Name -like 'unins000*' }); $i++) { Start-Sleep 1 }
    -not (Test-Path "$App\unins000.exe")
}

# Who may write to a folder: identities with a write-capable Allow ACE.
$WriteRights = [Security.AccessControl.FileSystemRights]'WriteData, AppendData, WriteExtendedAttributes, WriteAttributes, Delete, DeleteSubdirectoriesAndFiles, ChangePermissions, TakeOwnership'
$Trusted = @('S-1-5-18', 'S-1-5-32-544', 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
function Writers($path) {
    $acl = Get-Acl -LiteralPath $path
    foreach ($ace in $acl.Access) {
        if ($ace.AccessControlType -ne 'Allow' -or -not ($ace.FileSystemRights -band $WriteRights)) { continue }
        try { $sid = $ace.IdentityReference.Translate([Security.Principal.SecurityIdentifier]).Value } catch { $sid = "$($ace.IdentityReference)" }
        [pscustomobject]@{ Name = "$($ace.IdentityReference)"; Sid = $sid }
    }
}
function JudgeTmp($label, $dir) {
    $icacls = (& icacls $dir 2>&1 | Out-String).Trim()
    Log "`n``````text`n$icacls`n``````"
    $others = @(Writers $dir | Where-Object { $Trusted -notcontains $_.Sid })
    $highNoWriteUp = $icacls -match 'High Mandatory Level:\(.*NW'
    $detail = if ($others.Count) { 'write access also for: ' + (($others | ForEach-Object Name | Sort-Object -Unique) -join ', ') } else { 'write access only for SYSTEM, Administrators, TrustedInstaller' }
    if ($others.Count -and $highNoWriteUp) {
        # The user's own SID may write, but only from a High-integrity (elevated) process.
        $userOnly = @($others | Where-Object { $_.Sid -ne ([Security.Principal.WindowsIdentity]::GetCurrent().User.Value) }).Count -eq 0
        Check "$label temp folder: unelevated processes can't change it" $userOnly "$detail; High label with no-write-up"
    } else {
        Check "$label temp folder: unelevated processes can't change it" ($others.Count -eq 0) $detail
    }
}
function NewTmpDirs($before) { @(Get-ChildItem $env:TEMP -Directory -Filter 'is-*.tmp' -ErrorAction SilentlyContinue | Where-Object { $before -notcontains $_.FullName }) }

Step 'start'
Log "Windows $([Environment]::OSVersion.Version), user $env:USERNAME, elevated: $(([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator))"
Log "Installer SHA-256: $((Get-FileHash "$In\Warden-Setup.exe").Hash)"

# --- 1a. Setup's temporary folder, held open at its first page -------------
Log "`n## 1a. Setup's temporary folder`n"
$before = @(Get-ChildItem $env:TEMP -Directory -Filter 'is-*.tmp' -ErrorAction SilentlyContinue | ForEach-Object FullName)
$setup = Start-Process "$In\Warden-Setup.exe" -PassThru
$dir = $null
for ($i = 0; $i -lt 120 -and -not $dir; $i++) { Start-Sleep -Milliseconds 500; $dir = NewTmpDirs $before | Select-Object -First 1 }
if ($dir) { JudgeTmp 'setup' $dir.FullName } else { Check 'setup temp folder found' $false 'no is-*.tmp folder appeared in 60 s' }
Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'Warden-Setup*' -or $_.Name -like 'is-*' -or $_.Path -like "$env:TEMP\is-*" } | Stop-Process -Force -ErrorAction SilentlyContinue
$setup | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2

# --- 1b. The uninstaller's temporary folder, caught while it runs ----------
Log "`n## 1b. The uninstaller's temporary folder`n"
Check 'install' (Install)
$before = @(Get-ChildItem $env:TEMP -Directory -Filter 'is-*.tmp' -ErrorAction SilentlyContinue | ForEach-Object FullName)
$log = "$Out\uninstall-tmp.log"
$u = Start-Process "$App\unins000.exe" -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$log`"" -PassThru
$seen = $null; $copySeen = $false
$sw = [Diagnostics.Stopwatch]::StartNew()
while ($sw.Elapsed.TotalSeconds -lt 120 -and -not $copySeen) {
    foreach ($d in (NewTmpDirs $before)) {
        if (Test-Path -LiteralPath (Join-Path $d.FullName 'warden.exe')) {
            $seen = $d.FullName; $copySeen = $true
            # Read while the copy is there: the uninstaller is between its check and its run.
            JudgeTmp 'uninstaller' $seen
            $f = Join-Path $seen 'warden.exe'
            $fileIcacls = (& icacls $f 2>&1 | Out-String).Trim()
            Log "`n``````text`n$fileIcacls`n``````"
            $others = @(Writers $f | Where-Object { $Trusted -notcontains $_.Sid -and $_.Sid -ne ([Security.Principal.WindowsIdentity]::GetCurrent().User.Value) })
            Check "uninstaller's copy of warden.exe: no write access for other accounts" ($others.Count -eq 0) (($others | ForEach-Object Name) -join ', ')
            break
        }
    }
    if (-not $copySeen) { Start-Sleep -Milliseconds 20 }
}
if (-not $copySeen) { Check "uninstaller's temp folder found with the copy of warden.exe" $false 'not seen in 120 s' }
$u.WaitForExit(300000) | Out-Null
for ($i = 0; $i -lt 120 -and (Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like '_iu*' }); $i++) { Start-Sleep 1 }
$logText = if (Test-Path $log) { Get-Content -Raw $log } else { '' }
Check 'uninstaller ran the checked copy' ($logText -match 'Running the checked copy of warden\.exe') ''

# --- 1c. A changed installed warden.exe is never run ------------------------
Log "`n## 1c. A changed warden.exe is refused`n"
Check 'install' (Install)
$marker = 'C:\sbx-changed-exe-ran.txt'; Remove-Item $marker -ErrorAction SilentlyContinue
# A different, valid program in its place: cmd.exe would ignore Warden's flags,
# so a script wrapper can't be used; append bytes instead (changes the hash,
# still runs as Warden would).
$bytes = [IO.File]::ReadAllBytes("$App\warden.exe")
[IO.File]::WriteAllBytes("$App\warden.exe", $bytes + [byte[]](1, 2, 3, 4))
Uninstall 'changed' | Out-Null
$logText = Get-Content -Raw "$Out\uninstall-changed.log" -ErrorAction SilentlyContinue
Check 'changed warden.exe: the uninstaller says so and does not run it' (($logText -match 'warden\.exe has changed since it was installed') -and ($logText -notmatch 'Running the checked copy')) ''
if (Test-Path "$App\unins000.exe") { Uninstall 'changed-cleanup' | Out-Null }

# --- 2. Junctions at {app}\presentmon ---------------------------------------
foreach ($case in 'junction-at-name', 'junction-inside') {
    Log "`n## 2. $case`n"
    Check "install ($case)" (Install)
    $victim = "C:\victim-$case"
    Remove-Item -LiteralPath $victim -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force "$victim\sub" | Out-Null
    'keep' | Set-Content "$victim\keep.txt"; 'keep' | Set-Content "$victim\sub\keep2.txt"
    $pm = "$App\presentmon"
    if (Test-Path -LiteralPath $pm) { cmd /c rmdir /s /q "`"$pm`"" | Out-Null }
    if ($case -eq 'junction-at-name') {
        cmd /c mklink /J "`"$pm`"" "`"$victim`"" | Out-Null
    } else {
        New-Item -ItemType Directory -Force $pm | Out-Null
        'warden' | Set-Content "$pm\own.txt"
        cmd /c mklink /J "`"$pm\link`"" "`"$victim`"" | Out-Null
    }
    $isLink = (Get-Item -LiteralPath $(if ($case -eq 'junction-at-name') { $pm } else { "$pm\link" }) -Force).Attributes -band [IO.FileAttributes]::ReparsePoint
    Check "junction created ($case)" ([bool]$isLink)
    Uninstall $case | Out-Null
    Check "$case`: files the junction points to are kept" ((Test-Path "$victim\keep.txt") -and (Test-Path "$victim\sub\keep2.txt")) ''
    Log "- note: after uninstall, $pm exists: $(Test-Path -LiteralPath $pm); install folder exists: $(Test-Path -LiteralPath $App)"
    if (Test-Path "$App\unins000.exe") { Uninstall "$case-cleanup" | Out-Null }
}

Log "`n## Result`n"
$verdict = if ($script:fail -eq 0 -and $script:pass -gt 0) { 'PASS' } else { 'FAIL' }
Log "**$verdict**: $($script:pass) passed, $($script:fail) failed"
Step "DONE failures=$($script:fail)"
"DONE failures=$($script:fail)" | Set-Content "$Out\done-uninstall-tmp-junction.txt" -Encoding utf8
Stop-Computer -Force
