# Checks for the independent audit's Medium findings (M1 uninstaller, M2 tool
# environment, M3 test switch) plus the whole unit suite. Runs INSIDE Windows
# Sandbox only: it installs and uninstalls Warden, creates a local account,
# changes folder permissions and writes HKLM. Never run this on a real PC.
# In: Warden-Setup.exe, warden-tests.exe, planted.exe (writes a marker when run).

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('audit-fixes.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It installs and uninstalls Warden, creates a local account, changes folder permissions and writes HKLM, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'; $In = 'C:\sbx\in'; $Pub = 'C:\Users\Public\wt'
$Results = "$Out\results-audit-fixes.md"
New-Item -ItemType Directory -Force $Pub | Out-Null
"# Warden audit-fix Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
$script:fail = 0
function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Check($name, [bool]$ok, $detail = '') {
    if (-not $ok) { $script:fail++ }
    Log ("- {0} **{1}** {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
}
function Section($t) { Log "`n## $t`n"; Step "== $t" }
# A cargo test run passed only if it ran at least one test and none failed
# (audit T-02: "ok. 0 passed" is not a pass).
function Passed($t) {
    ($t -match 'test result: ok\. [1-9][0-9]* passed') -and ($t -notmatch 'test result: FAILED') -and ($t -notmatch '\.\.\. FAILED')
}
$Setup = "$In\Warden-Setup.exe"
$Tests = "$Pub\warden-tests.exe"
Copy-Item "$In\warden-tests.exe" $Tests
Copy-Item "$In\planted.exe" "$Pub\planted.exe"
$pw = 'Wt!' + [guid]::NewGuid().ToString('N') + 'a9Z'
net user wtest $pw /add /y | Out-Null
$sec = ConvertTo-SecureString $pw -AsPlainText -Force
icacls $Pub /grant 'wtest:(OI)(CI)M' | Out-Null
New-Item -ItemType Directory -Force "$Pub\tmp-wtest" | Out-Null
icacls "$Pub\tmp-wtest" /grant 'wtest:(OI)(CI)F' | Out-Null
$pf = "$env:ProgramFiles\Warden"
$Marker = "$Out\planted-ran.txt"
$Key = 'HKLM:\SOFTWARE\Warden\Install'

$script:n = 0
function Install($dir) {
    $script:n++
    $a = "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$Out\setup-$script:n.log`""
    if ($dir) { $a += " /DIR=`"$dir`"" }
    $p = Start-Process $Setup -ArgumentList $a -PassThru
    if (-not $p.WaitForExit(120000)) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; return 'hung' }
    $p.ExitCode
}
function Uninstall($dir, $tag) {
    $u = Join-Path $dir 'unins000.exe'
    if (-not (Test-Path $u)) { return 'none' }
    $p = Start-Process $u -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$Out\uninstall-$tag.log`"" -PassThru
    if (-not $p.WaitForExit(180000)) { return 'hung' }
    for ($i = 0; $i -lt 30 -and (Test-Path (Join-Path $dir 'unins000.exe')); $i++) { Start-Sleep 1 }
    if (Test-Path (Join-Path $dir 'unins000.exe')) { 'left' } else { 'gone' }
}
function AsWtest($cmd) {
    $si = New-Object Diagnostics.ProcessStartInfo
    $si.FileName = 'cmd.exe'; $si.Arguments = "/c $cmd"
    $si.UserName = 'wtest'; $si.Password = $sec; $si.Domain = $env:COMPUTERNAME
    $si.UseShellExecute = $false; $si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true; $si.WorkingDirectory = $Pub
    $p = [Diagnostics.Process]::Start($si); $o = $p.StandardOutput.ReadToEnd() + $p.StandardError.ReadToEnd(); [void]$p.WaitForExit(600000)
    $o
}
# Real-hardware reads (network adapters, PCIe links) have nothing to read in a
# VM; they are host-only checks.
$SkipHw = '--skip probe::net::tests::reads_this_pc --skip probe::pcie::tests::reads_this_pc'
function RunTests($filter, $tag, [switch]$Ignored, [switch]$Wtest) {
    $args2 = "$filter --test-threads=1"
    if (-not $Ignored) { $args2 += " $SkipHw" }
    if ($Ignored) { $args2 += ' --ignored --exact --nocapture' }
    # The account's profile isn't loaded, so give it a temporary folder of its own.
    if ($Wtest) { $t = AsWtest "set TEMP=$Pub\tmp-wtest&& set TMP=$Pub\tmp-wtest&& `"$Tests`" $args2" }
    else {
        $si = New-Object Diagnostics.ProcessStartInfo
        $si.FileName = $Tests; $si.Arguments = $args2
        $si.UseShellExecute = $false; $si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true
        $p = [Diagnostics.Process]::Start($si); $o = $p.StandardOutput.ReadToEndAsync(); $e = $p.StandardError.ReadToEndAsync()
        [void]$p.WaitForExit(900000); $t = $o.Result + $e.Result
    }
    $t | Set-Content "$Out\tests-$tag.txt" -Encoding utf8
    $t
}

# ---------------------------------------------------------------------------
Section '1. Unit suite (this host is disposable)'
$t = RunTests '' 'admin'
$sum = ($t -split "`n" | Where-Object { $_ -match '^test result' }) -join ' / '
Check 'whole unit suite as administrator' (Passed $t) $sum
$t = RunTests '' 'wtest' -Wtest
$sum = ($t -split "`n" | Where-Object { $_ -match '^test result' }) -join ' / '
Check 'whole unit suite as a standard user' (Passed $t) $sum

# ---------------------------------------------------------------------------
Section '2. M1: setup records the installed warden.exe'
$code = Install $null
Check 'install to Program Files' ($code -eq 0) "exit $code"
$rec = (Get-ItemProperty $Key -ErrorAction SilentlyContinue).WardenSha256
$real = (Get-FileHash "$pf\warden.exe" -Algorithm SHA256).Hash
Check 'its SHA-256 is recorded in HKLM' ($rec -and ($rec -eq $real)) "recorded $rec, file $real"
$acl = (Get-Acl 'HKLM:\SOFTWARE\Warden').Access | Where-Object { $_.IdentityReference -match 'Users|Everyone|INTERACTIVE|wtest' -and $_.RegistryRights -match 'SetValue|FullControl|CreateSubKey|ChangePermissions|TakeOwnership|WriteKey' }
Check 'only administrators can change the record' (-not $acl) (($acl | ForEach-Object { "$($_.IdentityReference) $($_.RegistryRights)" }) -join '; ')

Section '3. M1: an intact install uninstalls through the checked copy'
$r = Uninstall $pf 'intact'
$log = Get-Content "$Out\uninstall-intact.log" -Raw -ErrorAction SilentlyContinue
Check 'uninstall completes' ($r -eq 'gone') $r
Check 'it ran the checked copy from its private temp folder' ($log -match 'Running the checked copy of warden\.exe: (.+)') $Matches[1]
Check 'the record is removed' (-not (Test-Path $Key))

Section '4. M1: a replaced warden.exe is never run by the uninstaller'
$code = Install $null
icacls $pf /grant 'wtest:(OI)(CI)M' | Out-Null
Remove-Item $Marker -Force -ErrorAction SilentlyContinue
$o = AsWtest "copy /y `"$Pub\planted.exe`" `"$pf\warden.exe`" && echo REPLACED"
Check '(set-up) a standard user replaced warden.exe in the loosened folder' ($o -match 'REPLACED') $o.Trim()
$r = Uninstall $pf 'replaced'
$log = Get-Content "$Out\uninstall-replaced.log" -Raw -ErrorAction SilentlyContinue
Check 'the planted program did not run' (-not (Test-Path $Marker)) (Get-Content $Marker -ErrorAction SilentlyContinue)
Check 'the uninstaller said why' ($log -match 'has changed since it was installed') ''
Check 'uninstall still completes, silently' ($r -eq 'gone') $r
Remove-Item $pf -Recurse -Force -ErrorAction SilentlyContinue

Section '5. M1: a DLL or .local planted beside warden.exe is not loaded'
$code = Install $null
icacls $pf /grant 'wtest:(OI)(CI)M' | Out-Null
Remove-Item $Marker -Force -ErrorAction SilentlyContinue
$o = AsWtest "mkdir `"$pf\warden.exe.local`" && copy /y `"$Pub\planted.exe`" `"$pf\version.dll`" && echo PLANTED"
Check '(set-up) planted warden.exe.local and version.dll' ($o -match 'PLANTED') $o.Trim()
$r = Uninstall $pf 'dll'
$log = Get-Content "$Out\uninstall-dll.log" -Raw -ErrorAction SilentlyContinue
Check 'the checked copy ran from the private folder' ($log -match 'Running the checked copy of warden\.exe: (.+)' -and $Matches[1] -notlike "$pf*") $Matches[1]
Remove-Item $pf -Recurse -Force -ErrorAction SilentlyContinue

# ---------------------------------------------------------------------------
Section '6. M3: the test switch does nothing in a release build'
$code = Install $null
New-Item -ItemType Directory -Force 'C:\m3scratch' | Out-Null
Remove-Item "$env:ProgramData\Warden" -Recurse -Force -ErrorAction SilentlyContinue
$si = New-Object Diagnostics.ProcessStartInfo
$si.FileName = "$pf\warden.exe"; $si.Arguments = '--init-store'; $si.UseShellExecute = $false
$si.EnvironmentVariables['WARDEN_TEST_INSTANCE'] = '1'; $si.EnvironmentVariables['LOCALAPPDATA'] = 'C:\m3scratch'
$p = [Diagnostics.Process]::Start($si); [void]$p.WaitForExit(60000)
Check 'elevated --init-store with WARDEN_TEST_INSTANCE set still uses the protected store' ((Test-Path "$env:ProgramData\Warden") -and -not (Test-Path 'C:\m3scratch\Warden\machine-store-test')) "exit $($p.ExitCode)"
$own = (Get-Acl "$env:ProgramData\Warden").Owner
Check 'and that store is owned by Administrators' ($own -match 'Administrators') $own

# ---------------------------------------------------------------------------
Section '7. M2: a planted PowerShell module and profiler variables never reach Warden''s PowerShell'
$t = RunTests 'util::tests::e2e_planted_powershell_module_is_not_loaded' 'm2' -Ignored
Check 'planted DnsClient module ignored; module from System32; COR_* dropped' (Passed $t) (($t -split "`n" | Where-Object { $_ -match 'panicked|test result|System32' }) -join ' / ')

Section '7b. T-04: each per-file rule of verify refuses on its own'
$t = RunTests 'protected::install_dir::tests::e2e_verify_refuses_each_unsafe_entry' 't04' -Ignored
Check 'loosened file, folder in place of a file, junction as the folder' ((Passed $t) -and ($t -match 'E2E PASS')) (($t -split "`n" | Where-Object { $_ -match 'panicked|test result' }) -join ' / ')

Section '8. Clean-up'
$r = Uninstall $pf 'final'
Check 'final uninstall' ($r -eq 'gone') $r
Check 'no Warden left running' (@(Get-Process warden -ErrorAction SilentlyContinue).Count -eq 0)

Section 'Summary'
Log "- failures: $script:fail"
"DONE failures=$script:fail" | Set-Content "$Out\done.txt" -Encoding utf8
Start-Sleep 2
shutdown /s /t 5
