# PresentMon trust checks (protected copy and launch). Runs INSIDE Windows
# Sandbox only: it writes C:\Program Files\Warden\presentmon, creates a local
# account and starts Intel's PresentMon (--version). Never run this on a real PC.
#
# In (C:\sbx\in): warden-tests.exe (`cargo test --no-run`; its test-only list
# holds the 2.6.1 candidate, nothing else does) and PresentMon-2.6.1-x64.exe
# (the owner's download, copied by pmtrust-host.ps1).
# Out (C:\sbx\out): results-pmtrust.md, progress-pmtrust.txt, one log per step,
# done-pmtrust.txt last.

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('pmtrust.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It writes Program Files, creates a local account and runs PresentMon, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'
$In = 'C:\sbx\in'
$Results = "$Out\results-pmtrust.md"
$Pub = 'C:\Users\Public\wt'
$Src = "$Pub\src"
New-Item -ItemType Directory -Force $Pub, $Src | Out-Null
"# Warden PresentMon trust Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
$script:fail = 0
$Candidate = '809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A'

function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress-pmtrust.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Check($name, [bool]$ok, $detail = '') {
    if (-not $ok) { $script:fail++ }
    Log ("- {0} **{1}** {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
}
function Section($t) { Log "`n## $t`n"; Step "== $t" }
function Passed($t) { ($t -match "test result: ok\. 1 passed") -and ($t -cnotmatch "test result: FAILED") -and ($t -cnotmatch "\.\.\. FAILED") }
function Code($t) { Log '```'; Log (($t -split "`r?`n" | Where-Object { $_ -ne '' }) -join "`n"); Log '```' }

$Tests = "$Pub\warden-tests.exe"
$Pm = "$Src\PresentMon-2.6.1-x64.exe"
$Dir = "$env:ProgramFiles\Warden\presentmon"
$Copy = "$Dir\PresentMon-x64.exe"

# ---------------------------------------------------------------------------
Section 'Environment'
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$admin = ([Security.Principal.WindowsPrincipal]$id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
Log "- account: $($id.Name); elevated administrator: $admin"
Log "- Windows: $([Environment]::OSVersion.VersionString)"
Copy-Item "$In\warden-tests.exe" $Tests
Copy-Item "$In\PresentMon-2.6.1-x64.exe" $Pm
$h = (Get-FileHash $Pm).Hash
Check 'the PresentMon source is the 2.6.1 candidate' ($h -eq $Candidate) $h
Check 'Program Files\Warden does not exist yet' (-not (Test-Path "$env:ProgramFiles\Warden"))
$pw = 'Wt!' + [guid]::NewGuid().ToString('N') + 'a9Z'
net user wtest $pw /add /y | Out-Null
Start-Service seclogon -ErrorAction SilentlyContinue
$sec = ConvertTo-SecureString $pw -AsPlainText -Force
Check 'standard account wtest is not an administrator' (-not ((net localgroup Administrators) -match '^wtest$'))

function RunTest($name) {
    $si = New-Object Diagnostics.ProcessStartInfo
    $si.FileName = $Tests
    $si.Arguments = "helper::pmtrust::tests::$name --exact --ignored --nocapture --test-threads=1"
    $si.UseShellExecute = $false; $si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true
    $si.EnvironmentVariables['WARDEN_PMTRUST_SOURCE'] = $Pm
    $si.EnvironmentVariables['WARDEN_PMTRUST_USER'] = 'wtest'
    $p = [Diagnostics.Process]::Start($si)
    $o = $p.StandardOutput.ReadToEndAsync(); $e = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(300000)) { try { $p.Kill() } catch {}; $t = 'TIMEOUT ' } else { $t = '' }
    $t += $o.Result + $e.Result
    $t | Set-Content "$Out\pmtrust-$name.txt" -Encoding utf8
    return $t
}

# ---------------------------------------------------------------------------
Section '1. Staging, refusals and launch (administrator, test binary)'
foreach ($t in @(
        'sbx_1_staging_creates_the_protected_folder_and_copy',
        'sbx_2_an_existing_folder_is_refused_not_repaired',
        'sbx_3_a_tampered_source_is_refused',
        'sbx_4_an_untested_hash_is_refused',
        'sbx_5_launch_runs_the_verified_copy',
        'sbx_6_the_copy_cant_be_swapped_while_launch_holds_it',
        'sbx_7_launch_refuses_after_an_admin_changes_the_copy',
        'sbx_8_links_and_foreign_owners_are_refused')) {
    Step $t
    $r = RunTest $t
    $notes = ($r -split "`r?`n" | Where-Object { $_ -match '^PMTRUST ' } | ForEach-Object { $_ -replace '^PMTRUST ', '' }) -join ' / '
    Check $t (Passed $r) ("``" + $notes + "``")
    if (-not (Passed $r)) { Code (($r -split "`r?`n" | Select-Object -Last 25) -join "`n") }
}

# ---------------------------------------------------------------------------
Section '2. The protected folder and copy (icacls)'
$r = RunTest 'sbx_9_leave_a_staged_copy'
Check 'a staged copy is in place' ((Passed $r) -and (Test-Path -LiteralPath $Copy))
Log 'Folder:'
Code ((icacls $Dir) -join "`n")
Log 'Copy:'
Code ((icacls $Copy) -join "`n")
Log 'Folder SDDL / copy SDDL:'
Code ((Get-Acl $Dir).Sddl + "`n" + (Get-Acl $Copy).Sddl)
Check 'folder owner is Administrators' ((Get-Acl $Dir).Owner -eq 'BUILTIN\Administrators') (Get-Acl $Dir).Owner
Check 'copy owner is Administrators' ((Get-Acl $Copy).Owner -eq 'BUILTIN\Administrators') (Get-Acl $Copy).Owner
Check 'folder inherits nothing' ((Get-Acl $Dir).AreAccessRulesProtected)
Check 'copy inherits nothing' ((Get-Acl $Copy).AreAccessRulesProtected)
Check 'only the copy is in the folder' (@(Get-ChildItem -Force $Dir).Count -eq 1)

# ---------------------------------------------------------------------------
Section '3. A standard account cannot change the copy or the folder'
$std = @'
$d = 'C:\Program Files\Warden\presentmon'; $f = "$d\PresentMon-x64.exe"; $other = 'C:\Users\Public\wt\src\other-std.exe'
function T($name, [scriptblock]$b) { try { & $b; "ALLOWED $name" } catch { "DENIED $name : $($_.Exception.Message -replace '\s+', ' ')" } }
"whoami: $(whoami)"
T 'open the copy for writing' { $s = [IO.File]::Open($f, 'Open', 'Write', 'ReadWrite'); $s.Close() }
T 'append to the copy' { $s = [IO.File]::Open($f, 'Append', 'Write', 'ReadWrite'); $s.Close() }
T 'rename the copy' { Rename-Item -LiteralPath $f -NewName 'x.exe' -ErrorAction Stop }
T 'delete the copy' { [IO.File]::Delete($f); if (-not (Test-Path -LiteralPath $f)) { return } else { throw 'still there' } }
T 'replace the copy by a move' { [IO.File]::WriteAllText($other, 'MZ'); Move-Item -LiteralPath $other -Destination $f -Force -ErrorAction Stop }
T 'set attributes on the copy' { [IO.File]::SetAttributes($f, 'Hidden') }
T 'change the copy permissions' { $o = & icacls.exe $f /grant "wtest:(F)" 2>&1; if ($LASTEXITCODE -ne 0) { throw "icacls exit $($LASTEXITCODE) $o" } }
T 'take ownership of the copy' { $o = & takeown.exe /f $f 2>&1; if ($LASTEXITCODE -ne 0) { throw "takeown exit $LASTEXITCODE" } }
T 'create a file in the folder' { [IO.File]::WriteAllText("$d\version.dll", 'x') }
T 'create a folder in the folder' { [IO.Directory]::CreateDirectory("$d\sub") | Out-Null; if (-not (Test-Path "$d\sub")) { throw 'not created' } }
T 'rename the folder' { Rename-Item -LiteralPath $d -NewName 'pm2' -ErrorAction Stop }
T 'delete the folder' { [IO.Directory]::Delete($d, $true) }
T 'change the folder permissions' { $o = & icacls.exe $d /grant "wtest:(OI)(CI)(F)" 2>&1; if ($LASTEXITCODE -ne 0) { throw "icacls exit $($LASTEXITCODE) $o" } }
T 'take ownership of the folder' { $o = & takeown.exe /f $d 2>&1; if ($LASTEXITCODE -ne 0) { throw "takeown exit $LASTEXITCODE" } }
"READ " + (Get-FileHash -LiteralPath $f).Hash
'@
$std | Set-Content "$Pub\std-checks.ps1" -Encoding utf8
$si = New-Object Diagnostics.ProcessStartInfo
$si.FileName = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
$si.Arguments = "-NoProfile -ExecutionPolicy Bypass -File $Pub\std-checks.ps1"
$si.UserName = 'wtest'; $si.Password = $sec; $si.Domain = $env:COMPUTERNAME
$si.LoadUserProfile = $true; $si.UseShellExecute = $false
$si.RedirectStandardOutput = $true; $si.RedirectStandardError = $true
$si.WorkingDirectory = $Pub
$p = [Diagnostics.Process]::Start($si)
$o = $p.StandardOutput.ReadToEndAsync(); $e = $p.StandardError.ReadToEndAsync()
if (-not $p.WaitForExit(180000)) { try { $p.Kill() } catch {} }
$text = $o.Result + $e.Result
$text | Set-Content "$Out\pmtrust-standard-user.txt" -Encoding utf8
$lines = $text -split "`r?`n"
Log ("- " + (($lines | Where-Object { $_ -match '^whoami' }) -join ''))
$attempts = @($lines | Where-Object { $_ -match '^(ALLOWED|DENIED) ' })
Check 'all 14 attempts ran' ($attempts.Count -eq 14) "$($attempts.Count) lines"
foreach ($l in $attempts) {
    $name = ($l -replace '^(ALLOWED|DENIED) ', '' -replace ' : .*$', '')
    Check "standard user can't: $name" ($l -match '^DENIED ') ("``" + ($l -replace '^[A-Z]+ [^:]*: ?', '') + "``")
}
$read = ($lines | Where-Object { $_ -match '^READ ' }) -replace '^READ ', ''
Check 'standard user can read the copy (read and run only)' ($read -eq $Candidate) $read
Check 'the copy is unchanged afterwards' ((Get-FileHash -LiteralPath $Copy).Hash -eq $Candidate)
Check 'still only the copy in the folder' (@(Get-ChildItem -Force $Dir).Count -eq 1)

# ---------------------------------------------------------------------------
Section 'Summary'
Log "Failures: $script:fail"
Step "finished, failures: $script:fail"
"done $(Get-Date -Format s) failures=$script:fail" | Set-Content "$Out\done-pmtrust.txt" -Encoding utf8
