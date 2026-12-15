# Debloat checks for 0.7.0. Runs INSIDE Windows Sandbox only: it changes
# service start types and the Widgets policy in HKLM (and restores them), and
# removes a Store app for the Sandbox account. Never run this on a real PC.
# In: warden-tests.exe (the unit-test executable). Out: results-debloat.md.

# Environment guard, before anything touches the machine: Windows Sandbox
# always runs as the local account WDAGUtilityAccount with its own profile.
# Anywhere else, stop. There is deliberately no switch to skip this.
$sbxUser = Get-LocalUser -Name 'WDAGUtilityAccount' -ErrorAction SilentlyContinue
if (-not ($env:USERNAME -eq 'WDAGUtilityAccount' -and $sbxUser -and (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container))) {
    [Console]::Error.WriteLine('debloat.ps1: this is not Windows Sandbox (no WDAGUtilityAccount session and profile). It changes services, HKLM policies and installed apps, so it only runs inside Windows Sandbox. Nothing was changed.')
    exit 2
}

$ErrorActionPreference = 'Continue'
$Out = 'C:\sbx\out'; $In = 'C:\sbx\in'; $Pub = 'C:\Users\Public\wt'
$Results = "$Out\results-debloat.md"
New-Item -ItemType Directory -Force $Pub | Out-Null
"# Warden Debloat Sandbox run $(Get-Date -Format s)`n" | Set-Content $Results -Encoding utf8
$script:fail = 0
function Log($t) { Add-Content $Results $t -Encoding utf8 }
function Step($t) { Add-Content "$Out\progress-debloat.txt" "$(Get-Date -Format HH:mm:ss) $t" -Encoding utf8 }
function Check($name, [bool]$ok, $detail = '') {
    if (-not $ok) { $script:fail++ }
    Log ("- {0} **{1}** {2}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $name, $detail)
}
function Section($t) { Log "`n## $t`n"; Step "== $t" }
function Passed($t) {
    ($t -match 'test result: ok\. [1-9][0-9]* passed') -and ($t -notmatch 'test result: FAILED') -and ($t -notmatch '\.\.\. FAILED')
}
$Tests = "$Pub\warden-tests.exe"
Copy-Item "$In\warden-tests.exe" $Tests

# Every catalogue service: (name -> Start, DelayedAutostart), and the policy.
$Svcs = 'MapsBroker', 'Spooler', 'RetailDemo', 'wisvc', 'WalletService', 'Fax', 'lfsvc', 'icssvc'
function SvcState {
    ($Svcs | ForEach-Object {
        $k = Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\$_" -ErrorAction SilentlyContinue
        if ($k) { "$_=Start:$($k.Start)/Delayed:$($k.DelayedAutostart)" } else { "$_=absent" }
    }) -join '; '
}
$Dsh = 'HKLM:\SOFTWARE\Policies\Microsoft\Dsh'
function Widgets { (Get-ItemProperty $Dsh -Name AllowNewsAndInterests -ErrorAction SilentlyContinue).AllowNewsAndInterests }

# ---------------------------------------------------------------------------
Section 'Environment'
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$admin = ([Security.Principal.WindowsPrincipal]$id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
Log "- account: $($id.Name); elevated administrator: $admin"
Log "- Windows: $([Environment]::OSVersion.VersionString); edition: $((Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').EditionID)"
$appx = @(Get-AppxPackage | ForEach-Object Name | Sort-Object)
Log "- Store packages for this account ($($appx.Count)): $($appx -join ', ')"
$svcBefore = SvcState
Log "- catalogue services before: $svcBefore"
$wBefore = Widgets
Log "- Widgets policy before: $(if ($null -eq $wBefore) { 'not set' } else { $wBefore })"
Check 'running elevated' $admin

# ---------------------------------------------------------------------------
Section '1. Admin round trip (debloat services and the Widgets policy included)'
Step 'admin_roundtrip'
$t = & $Tests admin_roundtrip --ignored --nocapture --test-threads=1 2>&1 | Out-String
$t | Set-Content "$Out\debloat-admin-roundtrip.txt" -Encoding utf8
Check 'admin_roundtrip passes' (Passed $t) (($t -split "`n" | Where-Object { $_ -match '^test result|panicked' }) -join ' / ')
foreach ($idd in 'svc_maps', 'svc_insider', 'policy_widgets') {
    # The section for this id: from its "== id ==" header to the next header.
    $sec = [regex]::Match($t, "(?s)== $idd ==(.*?)(\r?\n== |\z)").Groups[1].Value
    $fails = @($sec -split "`n" | Where-Object { $_ -match 'FAIL' })
    Check "round trip: $idd applied, verified, restored" ($sec.Length -gt 0 -and $fails.Count -eq 0) (($sec -split "`n" | Where-Object { $_.Trim() } | Select-Object -First 8 | ForEach-Object { $_.Trim() }) -join ' | ')
}

Section '2. Exact restore of every catalogue service and the policy'
$svcAfter = SvcState
Check 'service start types and delayed start exactly as before' ($svcAfter -eq $svcBefore) $svcAfter
$wAfter = Widgets
Check 'Widgets policy value exactly as before' ($wAfter -eq $wBefore) "before $(if ($null -eq $wBefore) { 'not set' } else { $wBefore }), after $(if ($null -eq $wAfter) { 'not set' } else { $wAfter })"

Section '3. Widgets policy through the engine, step by step'
# Uses the same unit-test executable: apply, read HKLM, revert, read HKLM.
$t = & $Tests debloat::tests::widgets_policy_e2e --exact --ignored --nocapture 2>&1 | Out-String
$t | Set-Content "$Out\debloat-widgets.txt" -Encoding utf8
Check 'Widgets policy e2e passes' ((Passed $t) -and ($t -match 'E2E PASS')) (($t -split "`n" | Where-Object { $_ -match 'E2E|panicked|test result' }) -join ' / ')
Check 'Widgets policy value after the e2e exactly as before' ((Widgets) -eq $wBefore) "$(Widgets)"

Section '4. Per-user app removal (real package, this account)'
$t = & $Tests debloat::tests::remove_app_e2e --exact --ignored --nocapture 2>&1 | Out-String
$t | Set-Content "$Out\debloat-remove-app.txt" -Encoding utf8
$skip = $t -match 'E2E SKIP'
if ($skip) {
    Log "- NOT VERIFIED: no catalogue app is installed for this account in Sandbox. ``$(($t -split "`n" | Where-Object { $_ -match 'E2E SKIP|installed for' }) -join ' / ')``"
} else {
    Check 'app removal e2e passes' ((Passed $t) -and ($t -match 'E2E PASS')) (($t -split "`n" | Where-Object { $_ -match 'removing|E2E|second removal|after removal|panicked|test result' } | ForEach-Object { $_.Trim() }) -join ' / ')
}
$appxAfter = @(Get-AppxPackage | ForEach-Object Name | Sort-Object)
$gone = @($appx | Where-Object { $appxAfter -notcontains $_ })
Log "- packages removed during this run: $(if ($gone.Count) { $gone -join ', ' } else { 'none' })"
Check 'at most one package removed, and only a catalogue one' ($gone.Count -le 1 -and (@($gone | Where-Object { $_ -notmatch 'BingNews|BingWeather|SolitaireCollection|WindowsFeedbackHub|Clipchamp|Copilot|GetHelp|ScreenSketch|OutlookForWindows|MSTeams|YourPhone' }).Count -eq 0)) ($gone -join ', ')


Section '4b. Removal path against a real registered package'
# Sandbox has none of the catalogue apps, so register a throwaway package
# (developer mode, inside this disposable Sandbox only) and remove it through
# the same function remove_app uses.
# Developer mode is put back exactly as found (key, value, type and data) in
# the finally block: on success, on failure and on Ctrl+C.
$reg = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock'
$devName = 'AllowDevelopmentWithoutDevLicense'
$devKeyExisted = Test-Path -LiteralPath $reg
$devHad = $false; $devOld = $null; $devKind = $null
if ($devKeyExisted) {
    $k = Get-Item -LiteralPath $reg
    if ($k.GetValueNames() -contains $devName) {
        $devHad = $true
        $devOld = $k.GetValue($devName, $null, 'DoNotExpandEnvironmentNames')
        $devKind = $k.GetValueKind($devName)
    }
}
Log "- developer mode before: key $(if ($devKeyExisted) { 'present' } else { 'absent' }), value $(if ($devHad) { "$devOld ($devKind)" } else { 'not set' })"
try {
# Only create the key when missing: New-Item -Force would replace an existing key.
if (-not $devKeyExisted) { New-Item -Path $reg | Out-Null }
Set-ItemProperty $reg -Name $devName -Value 1 -Type DWord
$pk = 'C:\wtpkg'
New-Item -ItemType Directory -Force $pk | Out-Null
Add-Type -AssemblyName System.Drawing
$bmp = New-Object System.Drawing.Bitmap 50, 50; $bmp.Save("$pk\logo.png", [System.Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
@'
<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10">
  <Identity Name="Warden.SandboxTestApp" Publisher="CN=WardenTest" Version="1.0.0.0" ProcessorArchitecture="neutral" />
  <Properties>
    <DisplayName>Warden Sandbox Test App</DisplayName>
    <PublisherDisplayName>Warden test</PublisherDisplayName>
    <Logo>logo.png</Logo>
  </Properties>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.17763.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Resources><Resource Language="en-us" /></Resources>
</Package>
'@ | Set-Content "$pk\AppxManifest.xml" -Encoding utf8
$regErr = ''
try { Add-AppxPackage -Register "$pk\AppxManifest.xml" -ErrorAction Stop } catch { $regErr = $_.Exception.Message }
$present = @(Get-AppxPackage -Name 'Warden.SandboxTestApp').Count
Check '(set-up) throwaway package registered for this account' ($present -eq 1) $regErr
$t = & $Tests debloat::tests::remove_package_e2e --exact --ignored --nocapture 2>&1 | Out-String
$t | Set-Content "$Out\debloat-remove-package.txt" -Encoding utf8
Check 'removal path: removed, verified absent, second removal finds nothing' ((Passed $t) -and ($t -match 'E2E PASS')) (($t -split "`n" | Where-Object { $_ -match 'E2E|panicked|test result' } | ForEach-Object { $_.Trim() }) -join ' / ')
Check 'the package is really gone (checked by PowerShell)' (@(Get-AppxPackage -Name 'Warden.SandboxTestApp').Count -eq 0)
} finally {
    if ($devHad) {
        Set-ItemProperty -LiteralPath $reg -Name $devName -Value $devOld -Type $devKind
    } elseif ($devKeyExisted) {
        Remove-ItemProperty -LiteralPath $reg -Name $devName -ErrorAction SilentlyContinue
    } else {
        Remove-Item -LiteralPath $reg -Recurse -ErrorAction SilentlyContinue
    }
    $k = Get-Item -LiteralPath $reg -ErrorAction SilentlyContinue
    $nowHas = [bool]($k -and ($k.GetValueNames() -contains $devName))
    $now = if ($nowHas) { $k.GetValue($devName, $null, 'DoNotExpandEnvironmentNames') } else { $null }
    $nowKind = if ($nowHas) { $k.GetValueKind($devName) } else { $null }
    Check 'developer mode put back exactly as before' (([bool]$k -eq $devKeyExisted) -and ($nowHas -eq $devHad) -and ("$now" -eq "$devOld") -and ("$nowKind" -eq "$devKind")) "key $(if ($k) { 'present' } else { 'absent' }), value $(if ($nowHas) { "$now ($nowKind)" } else { 'not set' })"
}
Section 'Summary'
Log "- failures: $script:fail"
"DONE failures=$script:fail" | Set-Content "$Out\done-debloat.txt" -Encoding utf8
Start-Sleep 2
shutdown /s /t 5
