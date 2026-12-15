# Resource measurements for a Warden test build (0.8.0 UI work).
#
# Runs a `--features test-instance` build UNELEVATED as a test instance with a
# scratch data folder (never the real %LOCALAPPDATA%\Warden), so it can run
# beside an installed Warden. Nothing is applied or changed: the scenarios only
# open pages.
#
#   powershell -NoProfile -File testing\measure-ui.ps1 -Exe target\release\warden.exe -Label base
#   ... -Only idle-overview   (one scenario; idle-tweaks runs only when named)
#   ... -Settings '{"theme":"light","performance_mode":true}'   (extra settings.json fields)
#
# Scenarios (each a fresh process): idle on Overview, live Monitoring page,
# page switching (a new page every second). For each: CPU time over the
# window (as % of one logical core and of the whole CPU), working set and
# private bytes at the end, and frames painted per second (WARDEN_DEV_STATS).
param(
    [Parameter(Mandatory)] [string] $Exe,
    [string] $Label = "run",
    [int] $Warmup = 60,
    [int] $Window = 60,
    [string] $Settings = "",
    [string] $Theme = "",
    [switch] $Perf,
    [string] $Out = "",
    [string] $Size = "1040x700",
    [string] $Pos = "860,-1040",
    [string] $Only = ""
)
$ErrorActionPreference = "Stop"
$Exe = (Resolve-Path $Exe).Path
$root = Join-Path (Split-Path (Split-Path $Exe)) "measure-$Label"
if (-not $Out) { $Out = Join-Path $root "results.md" }
New-Item -ItemType Directory -Force $root | Out-Null
$cores = [Environment]::ProcessorCount

function Start-Scenario([string] $name, [hashtable] $vars) {
    $data = Join-Path $root "data-$name"
    if (Test-Path $data) { Remove-Item -Recurse -Force $data }
    New-Item -ItemType Directory -Force (Join-Path $data "Warden") | Out-Null
    $extra = if ($Settings) { "," + $Settings.Trim().TrimStart('{').TrimEnd('}') } else { "" }
    if ($Theme) { $extra += ',"theme":"' + $Theme + '"' }
    if ($Perf) { $extra += ',"performance_mode":true' }
    $json = '{"version":1,"onboarding_done":true' + $extra + '}'
    Set-Content -Encoding ascii (Join-Path $data "Warden\settings.json") $json
    $stats = Join-Path $root "frames-$name.txt"
    if (Test-Path $stats) { Remove-Item $stats }
    $psi = New-Object System.Diagnostics.ProcessStartInfo $Exe
    $psi.UseShellExecute = $false
    $psi.WorkingDirectory = $root
    $psi.EnvironmentVariables["LOCALAPPDATA"] = $data
    $psi.EnvironmentVariables["WARDEN_TEST_INSTANCE"] = "1"
    $psi.EnvironmentVariables["WARDEN_BACKDROP"] = "none"
    $psi.EnvironmentVariables["WARDEN_DEV_SIZE"] = $Size
    $psi.EnvironmentVariables["WARDEN_DEV_POS"] = $Pos
    $psi.EnvironmentVariables["WARDEN_DEV_STATS"] = $stats
    foreach ($k in $vars.Keys) { $psi.EnvironmentVariables[$k] = $vars[$k] }
    $p = [System.Diagnostics.Process]::Start($psi)
    return @{ Process = $p; Stats = $stats }
}

function Measure-Scenario([string] $name, [hashtable] $vars) {
    $s = Start-Scenario $name $vars
    $p = $s.Process
    Start-Sleep -Seconds $Warmup
    $p.Refresh()
    $cpu0 = $p.TotalProcessorTime.TotalSeconds
    $t0 = Get-Date
    $ws = @(); $priv = @()
    for ($i = 0; $i -lt $Window; $i += 5) {
        Start-Sleep -Seconds 5
        $p.Refresh()
        $ws += $p.WorkingSet64; $priv += $p.PrivateMemorySize64
    }
    $p.Refresh()
    $secs = ((Get-Date) - $t0).TotalSeconds
    $cpu = $p.TotalProcessorTime.TotalSeconds - $cpu0
    $startLine = $Warmup
    $frames = @()
    if (Test-Path $s.Stats) {
        $frames = Get-Content $s.Stats | ForEach-Object { $a = $_ -split ' '; [pscustomobject]@{ S = [int]$a[0]; F = [int]$a[1] } } |
            Where-Object { $_.S -ge $startLine }
    }
    $fps = if ($frames.Count) { ($frames | Measure-Object F -Average).Average } else { [double]::NaN }
    $fpsMax = if ($frames.Count) { ($frames | Measure-Object F -Maximum).Maximum } else { [double]::NaN }
    # Median: pointer movement over the window (the PC may be in use) makes short
    # bursts that skew the average; the median is the steady rate.
    $fpsMed = if ($frames.Count) { ($frames | Sort-Object F)[[int][math]::Floor($frames.Count / 2)].F } else { [double]::NaN }
    Stop-Process -Id $p.Id -Force
    Start-Sleep -Milliseconds 500
    [pscustomobject]@{
        Scenario      = $name
        CpuCorePct    = [math]::Round(100 * $cpu / $secs, 2)
        CpuTotalPct   = [math]::Round(100 * $cpu / $secs / $cores, 3)
        WorkingSetMB  = [math]::Round(($ws | Measure-Object -Average).Average / 1MB, 1)
        WorkingSetEnd = [math]::Round($ws[-1] / 1MB, 1)
        PrivateMB     = [math]::Round(($priv | Measure-Object -Average).Average / 1MB, 1)
        PrivateEnd    = [math]::Round($priv[-1] / 1MB, 1)
        FramesPerSec  = [math]::Round($fps, 2)
        FramesMedian  = $fpsMed
        FramesMax     = $fpsMax
    }
}

$rows = @()
if (-not $Only -or $Only -eq "idle-overview") { $rows += Measure-Scenario "idle-overview" @{ WARDEN_DEV_PAGE = "overview" } }
if (-not $Only -or $Only -eq "live-monitoring") { $rows += Measure-Scenario "live-monitoring" @{ WARDEN_DEV_PAGE = "monitoring" } }
if (-not $Only -or $Only -eq "page-switching") { $rows += Measure-Scenario "page-switching" @{ WARDEN_DEV_PAGE = "overview"; WARDEN_DEV_CYCLE = "1" } }
# Optional: Tweaks with a caption too long for its area (scrolls when animations are on).
if ($Only -eq "idle-tweaks") { $rows += Measure-Scenario "idle-tweaks" @{ WARDEN_DEV_PAGE = "tweaks"; WARDEN_DEV_DEMO = "bgrec" } }

$md = @("# Warden UI measurements: $Label", "",
    "Exe: $Exe  ", "Settings: $(if ($Settings) { $Settings } else { 'defaults' }) theme=$(if ($Theme) { $Theme } else { 'default' }) performance_mode=$([bool]$Perf)  ",
    "Warm-up ${Warmup} s, window ${Window} s, $cores logical cores, window $Size, WARDEN_BACKDROP=none.", "",
    "| Scenario | CPU % of one core | CPU % total | Working set MB (avg / end) | Private MB (avg / end) | Frames/s (avg / median / max) |",
    "|---|---|---|---|---|---|")
foreach ($r in $rows) {
    $md += "| $($r.Scenario) | $($r.CpuCorePct) | $($r.CpuTotalPct) | $($r.WorkingSetMB) / $($r.WorkingSetEnd) | $($r.PrivateMB) / $($r.PrivateEnd) | $($r.FramesPerSec) / $($r.FramesMedian) / $($r.FramesMax) |"
}
Set-Content -Encoding utf8 $Out $md
$md -join "`n"
