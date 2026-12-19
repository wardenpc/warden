# Screenshot tour of a Warden test build.
#
# Starts a `--features test-instance` build UNELEVATED as a test instance with
# a scratch data folder, opens each page in turn without taking focus, saves
# one PNG per page (the app's own framebuffer, so other windows never show)
# and exits. Nothing is applied or changed.
#
#   powershell -NoProfile -File testing\shots-ui.ps1 -Exe target\release\warden.exe -Out shots\base -Size 860x780
#   ... -Theme light -Perf -Prefix light-perf-
#   ... -Pages overview,biosguide -Demo hwchange,bios -Prefix demo-     (states a scratch folder can't reach)
#   ... -Pages biosguide -Scroll 99999 -Prefix end-                      (the end of a page)
#   ... -Backdrop auto -Prefix glass-                                    (Windows' backdrop, as shipped)
#   ... -Scale 1.5 -Size 860x580 -Prefix s150-                           (150% display scaling; size stays in points)
#   ... -Pages tweaks -Keys "Tab*8" -Prefix keys-                         (keyboard focus after 8 Tab presses)
#
# Demo states (WARDEN_DEV_DEMO; bench, welcome and whatsnew write to the scratch folder): hwchange, migration, bios,
# welcome, whatsnew, tour or tourN (step N; pass that step's page in -Pages), bench (imports
# two synthetic captures into the scratch folder), bgrec (Game Bar background recording reads as on, so its
# switch is offered in Tweaks; display only).
# See src/ui/devtools.rs.
#
# Settings written to the scratch folder. The defaults suppress the first-run
# dialogs: the current settings version, onboarding done and the current tour
# seen (TOUR_VERSION in src/ui/onboarding.rs), so What's new and Welcome never
# cover a page. Extra settings override them, from any of:
#   -Settings '{"tour_seen":0}'   JSON text. Works when the script is called from
#                                 PowerShell (& or dot), but `powershell -File`
#                                 strips the inner quotes, so prefer:
#   -SettingsFile path.json       a JSON file, or
#   -SettingsB64 <base64>         UTF-8 JSON in base64, e.g.
#                                 [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes('{"accent":"#3b82f6"}'))
# Text that doesn't parse as a JSON object stops the script, so a mangled
# -Settings can't silently fall back to the Welcome screen.
param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $Out,
    [string] $Size = "860x780",
    [string] $Settings = "",
    [string] $SettingsFile = "",
    [string] $SettingsB64 = "",
    [string] $Theme = "",
    [switch] $Perf,
    [string] $Prefix = "",
    [string] $Pages = "",
    [double] $Wait = 2.0,
    [string] $Pos = "860,-1040",
    [int] $Timeout = 240,
    [string] $Demo = "",
    [string] $Scroll = "",
    [string] $Backdrop = "none",
    [string] $Scale = "",
    [string] $Keys = ""
)
$ErrorActionPreference = "Stop"
$Exe = (Resolve-Path $Exe).Path
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$data = Join-Path $Out ("data-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force (Join-Path $data "Warden") | Out-Null
$base = [ordered]@{ version = 2; onboarding_done = $true; tour_seen = 2 }
if ($Theme) { $base["theme"] = $Theme }
if ($Perf) { $base["performance_mode"] = $true }
$json = $null
if ($SettingsFile) { $json = [System.IO.File]::ReadAllText((Resolve-Path $SettingsFile).Path) }
elseif ($SettingsB64) { $json = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($SettingsB64)) }
elseif ($Settings) { $json = $Settings }
if ($json) {
    try { $user = $json | ConvertFrom-Json } catch { $user = $null }
    if ($null -eq $user -or $user -isnot [System.Management.Automation.PSCustomObject]) {
        throw "Settings aren't a JSON object: $json. With powershell -File, pass -SettingsFile or -SettingsB64."
    }
    foreach ($prop in $user.PSObject.Properties) { $base[$prop.Name] = $prop.Value }
}
$text = $base | ConvertTo-Json -Depth 20 -Compress
[System.IO.File]::WriteAllText((Join-Path $data "Warden\settings.json"), $text, (New-Object System.Text.UTF8Encoding $false))
Write-Host "settings.json: $text"

$psi = New-Object System.Diagnostics.ProcessStartInfo $Exe
$psi.UseShellExecute = $false
$psi.WorkingDirectory = $Out
$psi.EnvironmentVariables["LOCALAPPDATA"] = $data
$psi.EnvironmentVariables["WARDEN_TEST_INSTANCE"] = "1"
if ($Backdrop -ne "auto") { $psi.EnvironmentVariables["WARDEN_BACKDROP"] = $Backdrop }
$psi.EnvironmentVariables["WARDEN_DEV_SIZE"] = $Size
$psi.EnvironmentVariables["WARDEN_DEV_POS"] = $Pos
$psi.EnvironmentVariables["WARDEN_DEV_SHOTS"] = $Out
$psi.EnvironmentVariables["WARDEN_DEV_SHOT_PREFIX"] = $Prefix
$psi.EnvironmentVariables["WARDEN_DEV_SHOT_WAIT"] = "$Wait"
if ($Pages) { $psi.EnvironmentVariables["WARDEN_DEV_SHOT_PAGES"] = $Pages }
if ($Demo) { $psi.EnvironmentVariables["WARDEN_DEV_DEMO"] = $Demo }
if ($Scroll) { $psi.EnvironmentVariables["WARDEN_DEV_SCROLL"] = $Scroll }
if ($Scale) { $psi.EnvironmentVariables["WARDEN_DEV_SCALE"] = $Scale }
if ($Keys) { $psi.EnvironmentVariables["WARDEN_DEV_KEYS"] = $Keys }
$p = [System.Diagnostics.Process]::Start($psi)
if (-not $p.WaitForExit($Timeout * 1000)) {
    Stop-Process -Id $p.Id -Force
    Write-Error "tour timed out after $Timeout s"
}
Remove-Item -Recurse -Force $data -ErrorAction SilentlyContinue
Get-ChildItem $Out -Filter "$Prefix*.png" | Select-Object Name, Length
