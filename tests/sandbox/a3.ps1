# A3 (install folder) checks. Runs INSIDE Windows Sandbox only: it installs
# and uninstalls Warden, creates a local account and changes folder
# permissions. Never run this on a real PC.

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('a3.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It installs and uninstalls Warden, creates a local account and changes folder permissions, so it only runs inside Windows Sandbox. Nothing was changed.')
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
$Out = 'C:\sbx\out'; $In = 'C:\sbx\in'; $Pub = 'C:\Users\Public\wt'
$Results = "$Out\results-a3.md"
New-Item -ItemType Directory -Force $Pub | Out-Null
"# Warden A3 Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
$script:fail = 0
function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress-a3.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Check($name, [bool]$ok, $detail = '') {
    if (-not $ok) { $script:fail++ }
    Log ("- {0} **{1}** {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
}
function Section($t) { Log "`n## $t`n"; Step "== $t" }
$Setup = "$In\Warden-Setup.exe"
$pw = 'Wt!' + [guid]::NewGuid().ToString('N') + 'a9Z'
net user wtest $pw /add /y | Out-Null
$sec = ConvertTo-SecureString $pw -AsPlainText -Force
icacls $Pub /grant 'wtest:(OI)(CI)M' | Out-Null

$script:n = 0
# A silent install must never wait for anyone: a hang counts as a failure.
function Install($dir) {
    $script:n++
    $a = "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$Out\setup-$script:n.log`""
    if ($dir) { $a += " /DIR=`"$dir`"" }
    $p = Start-Process $Setup -ArgumentList $a -PassThru
    if (-not $p.WaitForExit(90000)) {
        Get-Process -Id $p.Id -ErrorAction SilentlyContinue | Stop-Process -Force
        Get-Process 'Warden-Setup*', 'is-*' -ErrorAction SilentlyContinue | Stop-Process -Force
        return 'hung'
    }
    $p.ExitCode
}
function Uninstall($dir) {
    $u = Join-Path $dir 'unins000.exe'
    if (-not (Test-Path $u)) { return 'none' }
    $p = Start-Process $u -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -PassThru
    [void]$p.WaitForExit(180000)
    for ($i = 0; $i -lt 30 -and (Test-Path (Join-Path $dir 'warden.exe')); $i++) { Start-Sleep 1 }
    -not (Test-Path (Join-Path $dir 'warden.exe'))
}
# Can the standard account write in $dir? Tries to create a file and to
# replace warden.exe; cleans up after itself.
function WtestCanWrite($dir, [switch]$CreateOnly) {
    $si = New-Object Diagnostics.ProcessStartInfo
    $si.FileName = 'cmd.exe'
    $cmd = "(echo x> `"$dir\planted.dll`") 2>nul && echo CREATED"
    if (-not $CreateOnly) {
        $cmd += " & (copy /y nul `"$dir\warden.exe`" >nul 2>&1) && echo REPLACED & ren `"$dir`" Warden-moved 2>nul && echo RENAMED"
    }
    $si.Arguments = "/c $cmd"
    $si.UserName = 'wtest'; $si.Password = $sec; $si.Domain = $env:COMPUTERNAME
    $si.UseShellExecute = $false; $si.RedirectStandardOutput = $true; $si.WorkingDirectory = $Pub
    $p = [Diagnostics.Process]::Start($si); $o = $p.StandardOutput.ReadToEnd(); $p.WaitForExit()
    Remove-Item "$dir\planted.dll" -Force -ErrorAction SilentlyContinue
    $o.Trim()
}
# The helper serves only a window running its own program file, so the window
# is warden.exe itself: the Sandbox-only build (`--features e2e-window`) is
# written into the installed warden.exe for the check (same file, same
# permissions) and the release build put back afterwards.
function Launch($exe, $check) {
    $release = [IO.File]::ReadAllBytes($exe)
    Write-ExeBytes $exe ([IO.File]::ReadAllBytes("$In\warden-e2e.exe"))
    try {
        $si = New-Object Diagnostics.ProcessStartInfo
        $si.FileName = $exe; $si.Arguments = "--e2e-window $check"
        $si.UseShellExecute = $false; $si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true
        $p = [Diagnostics.Process]::Start($si); $o = $p.StandardOutput.ReadToEndAsync(); $e = $p.StandardError.ReadToEndAsync()
        [void]$p.WaitForExit(180000)
        $t = $o.Result + $e.Result
    } finally {
        Start-Sleep 2
        Write-ExeBytes $exe ($release)
    }
    $t | Add-Content "$Out\a3-launch.txt" -Encoding utf8
    ($t -match '(?m)^E2E RESULT ok') -and ($t -notmatch 'E2E FAIL')
}

# ---------------------------------------------------------------------------
Section '1. Default install (Program Files)'
$pf = "$env:ProgramFiles\Warden"
Check 'silent install to Program Files' ((Install $null) -eq 0 -and (Test-Path "$pf\warden.exe"))
Copy-Item "$pf\warden.exe" "$Pub\warden-cli.exe"
$cli = "$Pub\warden-cli.exe"
function RunCli($flag, $dir) {
    $res = "$Pub\cli-result.txt"
    Remove-Item $res -Force -ErrorAction SilentlyContinue
    $p = Start-Process $cli -ArgumentList "$flag `"$dir`" `"$res`"" -Wait -PassThru -WindowStyle Hidden
    $reason = Get-Content $res -Raw -ErrorAction SilentlyContinue
    @{ Code = $p.ExitCode; Reason = "$reason".Trim() }
}
function CheckDir($dir) { RunCli '--check-install-dir' $dir }
$w = WtestCanWrite $pf
Check 'standard user can''t add, replace or rename in Program Files\Warden' ($w -eq '') "``$w``"
Check 'helper starts from Program Files' (Launch "$pf\warden.exe" 'client-launch')

# ---------------------------------------------------------------------------
Section '2. Folder checks before installing'
New-Item -ItemType Directory -Force 'C:\Other\Warden' | Out-Null
New-Item -ItemType Directory -Force 'C:\Users\Public\Apps' | Out-Null
foreach ($c in @(
        @('C:\Games', 1, 'named Warden', 'not named Warden'),
        @('C:\NoSuchParent\Warden', 1, "doesn't exist", 'folder above missing'),
        @('C:\Other\Warden', 1, 'Other accounts', 'parent made on C:\ (inherits users-can-modify)'),
        @('C:\Users\Public\Apps\Warden', 1, 'Other accounts', 'parent other users can change'),
        @('C:\Warden', 0, '', 'new folder in the drive root'))) {
    $r = CheckDir $c[0]
    Check "$($c[3]): $($c[0])" ($r.Code -eq $c[1] -and ($c[2] -eq '' -or $r.Reason -like "*$($c[2])*")) "exit $($r.Code): $($r.Reason)"
}

# ---------------------------------------------------------------------------
Section '3. Silent install into refused folders'
$code = Install 'C:\Users\Public\Apps\Warden'
Check 'setup refuses a folder under a user-changeable parent; nothing installed' ($code -eq 7 -and -not (Test-Path 'C:\Users\Public\Apps\Warden\warden.exe')) "exit $code"
New-Item -ItemType Directory -Force 'C:\Warden' | Out-Null
'x' | Set-Content 'C:\Warden\version.dll'
$r = CheckDir 'C:\Warden'
Check 'folder page refuses an existing C:\Warden holding another DLL' ($r.Code -eq 1 -and $r.Reason -like '*already exists*') $r.Reason
$code = Install 'C:\Warden'
Check 'setup refuses it; nothing installed' ($code -eq 7 -and -not (Test-Path 'C:\Warden\warden.exe')) "exit $code"
Remove-Item 'C:\Warden' -Recurse -Force

# ---------------------------------------------------------------------------
Section '4. Custom folder C:\Warden'
Check 'uninstall from Program Files' ((Uninstall $pf) -eq $true)
$code = Install 'C:\Warden'
Check 'silent install to C:\Warden' ($code -eq 0 -and (Test-Path 'C:\Warden\warden.exe')) "exit $code"
$acl = (icacls 'C:\Warden' | Out-String).Trim()
Log "``````text`n$acl`n``````"
Check 'C:\Warden no longer inherits the drive''s permissions' ($acl -notmatch '\(I\)')
$w = WtestCanWrite 'C:\Warden'
Check 'standard user can''t add a DLL, replace warden.exe or rename the folder' ($w -eq '') "``$w``"
Check 'helper starts from C:\Warden' (Launch 'C:\Warden\warden.exe' 'client-launch')

# ---------------------------------------------------------------------------
$f = (icacls 'C:\Warden\warden.exe' | Out-String).Trim()
Log "``````text`n$f`n``````"
Check 'warden.exe got the folder''s locked permissions as it was written' ($f -match 'BUILTIN\\Administrators:\(I\)\(F\)' -and $f -notmatch 'Users:\(I\)\(M\)')

# ---------------------------------------------------------------------------
Section '5. What verify refuses in a locked folder'
'x' | Set-Content 'C:\Warden\version.dll'
$r = RunCli '--verify-install-dir' 'C:\Warden'
Check 'a file that isn''t Warden''s' ($r.Code -eq 1 -and $r.Reason -like '*version.dll*') $r.Reason
Remove-Item 'C:\Warden\version.dll' -Force
'y' | Set-Content 'C:\Users\Public\elsewhere.txt'
Move-Item 'C:\Warden\README.txt' 'C:\Users\Public\readme-moved.txt'
cmd /c mklink /H 'C:\Warden\README.txt' 'C:\Users\Public\elsewhere.txt' | Out-Null
$r = RunCli '--verify-install-dir' 'C:\Warden'
Check 'a hard link to a file elsewhere' ($r.Code -eq 1 -and $r.Reason -like '*linked from another place*') $r.Reason
Remove-Item 'C:\Warden\README.txt' -Force; Move-Item 'C:\Users\Public\readme-moved.txt' 'C:\Warden\README.txt'
$r = RunCli '--verify-install-dir' 'C:\Warden'
Check 'clean again' ($r.Code -eq 0) $r.Reason
$r = CheckDir '\\localhost\C$\Warden'
Check 'a network path' ($r.Code -eq 1 -and $r.Reason -like '*fixed drives*') $r.Reason

# ---------------------------------------------------------------------------
Section '6. Folder loosened after install'
icacls 'C:\Warden' /grant 'wtest:(OI)(CI)M' | Out-Null
$w = WtestCanWrite 'C:\Warden' -CreateOnly
Check '(set-up) standard user can now add files there' ($w -match 'CREATED') "``$w``"
Check 'Warden refuses to start the helper from it' (Launch 'C:\Warden\warden.exe' 'refuses-helper-from-unsafe-folder')
$code = Install 'C:\Warden'
Check 'reinstall over it is refused (never re-locks a folder others may hold open)' ($code -eq 7) "exit $code"
Check 'uninstall' ((Uninstall 'C:\Warden') -eq $true)
Remove-Item 'C:\Warden' -Recurse -Force -ErrorAction SilentlyContinue
$code = Install 'C:\Warden'
$w = WtestCanWrite 'C:\Warden'
Check 'fresh install is locked again' ($code -eq 0 -and $w -eq '') "exit $code ``$w``"
Check 'helper starts again' (Launch 'C:\Warden\warden.exe' 'client-launch')
Check 'uninstall from C:\Warden' ((Uninstall 'C:\Warden') -eq $true)
Remove-Item 'C:\Warden' -Recurse -Force -ErrorAction SilentlyContinue

# ---------------------------------------------------------------------------
Section '7. Folder made in advance by a standard user'
$si = New-Object Diagnostics.ProcessStartInfo
$si.FileName = 'cmd.exe'; $si.Arguments = '/c mkdir C:\Warden'
$si.UserName = 'wtest'; $si.Password = $sec; $si.Domain = $env:COMPUTERNAME; $si.UseShellExecute = $false; $si.WorkingDirectory = $Pub
$p = [Diagnostics.Process]::Start($si); $p.WaitForExit()
$owner = (Get-Acl 'C:\Warden').Owner
Check '(set-up) wtest made C:\Warden' ($owner -like '*wtest') $owner
$r = CheckDir 'C:\Warden'
Check 'the folder page refuses it' ($r.Code -eq 1 -and $r.Reason -like '*already exists*') $r.Reason
$code = Install 'C:\Warden'
Check 'setup refuses it; nothing installed; its permissions untouched' ($code -eq 7 -and -not (Test-Path 'C:\Warden\warden.exe') -and (Get-Acl 'C:\Warden').Owner -eq $owner) "exit $code"

# ---------------------------------------------------------------------------
Section '8. Uninstall'
Check 'no Warden left running' (@(Get-Process warden -ErrorAction SilentlyContinue).Count -eq 0)

Section 'Summary'
Log "- failures: $script:fail"
"DONE failures=$script:fail" | Set-Content "$Out\done.txt" -Encoding utf8
Start-Sleep 2
shutdown /s /t 5
