# Threat model B2 check, inside Windows Sandbox only: the uninstaller's
# --delete-data and --uninstall-notice run as another administrator than the
# signed-in desktop user (the over-the-shoulder uninstall). Expected:
#  - as the other account, --delete-data keeps the signed-in user's Warden
#    folder, exits 12 and names that folder in its summary;
#  - as the other account, --uninstall-notice writes the notice into the
#    signed-in user's folder (never creating it);
#  - as the signed-in user itself, --delete-data still deletes the folder.
# Results go to C:\sbx\out\results.txt and done.txt.
$ErrorActionPreference = 'Continue'
$out = 'C:\sbx\out'
$log = Join-Path $out 'results.txt'
function Write-Result($t) { Add-Content -LiteralPath $log -Value $t }
New-Item -ItemType Directory -Force 'C:\wbin' | Out-Null
Copy-Item 'C:\sbx\in\warden.exe' 'C:\wbin\warden.exe'
$exe = 'C:\wbin\warden.exe'
$mine = Join-Path $env:LOCALAPPDATA 'Warden'
try {
    New-Item -ItemType Directory -Force $mine | Out-Null
    Set-Content -LiteralPath (Join-Path $mine 'marker.txt') -Value 'users data'

    $pw = ConvertTo-SecureString ('Wt!' + [guid]::NewGuid().ToString('N').Substring(0, 12)) -AsPlainText -Force
    New-LocalUser -Name 'wtest' -Password $pw -PasswordNeverExpires | Out-Null
    Add-LocalGroupMember -Group 'Administrators' -Member 'wtest'
    $cred = New-Object System.Management.Automation.PSCredential ('wtest', $pw)

    # Other account: --delete-data
    $p = Start-Process -FilePath $exe -ArgumentList '--delete-data' -Credential $cred -LoadUserProfile -WorkingDirectory 'C:\' -Wait -PassThru -WindowStyle Hidden
    $kept = Test-Path -LiteralPath (Join-Path $mine 'marker.txt')
    $sum = Get-Content -Raw -ErrorAction SilentlyContinue 'C:\Users\wtest\AppData\Local\Temp\warden-uninstall-revert.txt'
    Write-Result ("{0} other account --delete-data: exit {1} (want 12), user's folder kept: {2}" -f $(if ($p.ExitCode -eq 12 -and $kept) { 'PASS' } else { 'FAIL' }), $p.ExitCode, $kept)
    Write-Result ("{0} summary names the user's folder: {1}" -f $(if ($sum -and $sum.Contains($mine)) { 'PASS' } else { 'FAIL' }), $sum)

    # Other account: --uninstall-notice
    $p = Start-Process -FilePath $exe -ArgumentList '--uninstall-notice' -Credential $cred -LoadUserProfile -WorkingDirectory 'C:\' -Wait -PassThru -WindowStyle Hidden
    $notice = Join-Path $mine 'Warden was uninstalled - changes still in effect.txt'
    Write-Result ("{0} other account --uninstall-notice: exit {1}, notice in user's folder: {2}" -f $(if ($p.ExitCode -eq 0 -and (Test-Path -LiteralPath $notice)) { 'PASS' } else { 'FAIL' }), $p.ExitCode, (Test-Path -LiteralPath $notice))
    $wtestDir = 'C:\Users\wtest\AppData\Local\Warden'
    Write-Result ("{0} other account's own Warden folder not used for the notice: {1}" -f $(if (-not (Test-Path -LiteralPath (Join-Path $wtestDir 'Warden was uninstalled - changes still in effect.txt'))) { 'PASS' } else { 'FAIL' }), $wtestDir)

    # Same account: --delete-data deletes the folder as before
    $p = Start-Process -FilePath $exe -ArgumentList '--delete-data' -WorkingDirectory 'C:\' -Wait -PassThru -WindowStyle Hidden
    $gone = -not (Test-Path -LiteralPath $mine)
    Write-Result ("{0} same account --delete-data: exit {1} (want 0), folder deleted: {2}" -f $(if ($p.ExitCode -eq 0 -and $gone) { 'PASS' } else { 'FAIL' }), $p.ExitCode, $gone)
} catch {
    Write-Result "FAIL script error: $($_.Exception.Message)"
}
Set-Content -LiteralPath (Join-Path $out 'done.txt') -Value 'done'
