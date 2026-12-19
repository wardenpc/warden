# Upgrade test helper (tests/sandbox/upgrade084.ps1): writes every value the
# upgrade test's changes touch, as "item = kind:data" lines, to -OutFile. It
# only reads. upgrade084.ps1 runs it as the signed-in account (whose HKCU
# holds the per-user changes), and once as wtest for its folders, inside
# Windows Sandbox. With -Setup it first creates
# the per-user Run entry the test switches off (that account's HKCU only).
param([Parameter(Mandatory)][string]$OutFile, [switch]$Setup)

if (-not (Test-Path -LiteralPath 'C:\Users\WDAGUtilityAccount' -PathType Container)) {
    [Console]::Error.WriteLine('upgrade084-snap.ps1: only inside Windows Sandbox.')
    exit 2
}
if ($Setup) {
    $run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    New-Item -Force $run | Out-Null
    Set-ItemProperty $run -Name WardenUpgU -Value 'C:\Users\Public\wt\wardenupg.exe' -Type String
}

# A value exactly: registry type and data (binary as hex, strings unexpanded).
function V([Microsoft.Win32.RegistryKey]$root, [string]$path, [string]$name) {
    $k = $root.OpenSubKey($path)
    if (-not $k) { return 'nokey' }
    try {
        if ($k.GetValueNames() -notcontains $name) { return 'absent' }
        $kind = $k.GetValueKind($name)
        $v = $k.GetValue($name, $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        if ($v -is [byte[]]) { $v = [BitConverter]::ToString($v) } elseif ($v -is [array]) { $v = $v -join '|' }
        return "${kind}:$v"
    } finally { $k.Close() }
}
$U = [Microsoft.Win32.Registry]::CurrentUser
$M = [Microsoft.Win32.Registry]::LocalMachine
$lines = [Collections.Generic.List[string]]::new()
function Add($item, $value) { $lines.Add("$item = $value") }

$appr = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$ifeo = 'SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\wardenupg.exe'
Add 'user.gamebar.AutoGameModeEnabled' (V $U 'Software\Microsoft\GameBar' 'AutoGameModeEnabled')
Add 'user.gamebar.AllowAutoGameMode' (V $U 'Software\Microsoft\GameBar' 'AllowAutoGameMode')
Add 'user.run.WardenUpgU' (V $U 'Software\Microsoft\Windows\CurrentVersion\Run' 'WardenUpgU')
Add 'user.approved.WardenUpgU' (V $U $appr 'WardenUpgU')
Add 'machine.NetworkThrottlingIndex' (V $M 'SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile' 'NetworkThrottlingIndex')
Add 'machine.run.WardenUpgM' (V $M 'SOFTWARE\Microsoft\Windows\CurrentVersion\Run' 'WardenUpgM')
Add 'machine.approved.WardenUpgM' (V $M $appr 'WardenUpgM')
Add 'machine.wisvc.Start' (V $M 'SYSTEM\CurrentControlSet\Services\wisvc' 'Start')
Add 'machine.wisvc.DelayedAutostart' (V $M 'SYSTEM\CurrentControlSet\Services\wisvc' 'DelayedAutostart')
Add 'machine.dsh.AllowNewsAndInterests' (V $M 'SOFTWARE\Policies\Microsoft\Dsh' 'AllowNewsAndInterests')
Add 'machine.ifeo.key' $(if ($M.OpenSubKey($ifeo)) { 'present' } else { 'absent' })
Add 'machine.ifeo.CpuPriorityClass' (V $M "$ifeo\PerfOptions" 'CpuPriorityClass')
# Power plan: the active scheme and the list of schemes (a plan Warden adds
# must be gone after the undo).
$active = (powercfg /getactivescheme) -replace '^.*:\s*', ''
Add 'power.active' $active.Trim()
Add 'power.schemes' ((@(powercfg /list) | Where-Object { $_ -match 'GUID' } | ForEach-Object { ($_ -replace '^.*GUID:\s*', '' -replace '\s*\*\s*$', '').Trim() } | Sort-Object) -join ' ; ')
# DNS: the NameServer value of every interface (v4 and v6), exactly.
foreach ($stack in 'Tcpip', 'Tcpip6') {
    $base = "SYSTEM\CurrentControlSet\Services\$stack\Parameters\Interfaces"
    $k = $M.OpenSubKey($base)
    if ($k) {
        foreach ($g in ($k.GetSubKeyNames() | Sort-Object)) { Add "dns.$stack.$g.NameServer" (V $M "$base\$g" 'NameServer') }
        $k.Close()
    }
}
Add 'dns.client' ((@(Get-DnsClientServerAddress -ErrorAction SilentlyContinue | Sort-Object InterfaceIndex, AddressFamily | ForEach-Object { "$($_.InterfaceAlias)/$($_.AddressFamily)=$($_.ServerAddresses -join ',')" })) -join ' ; ')
Add 'env.LOCALAPPDATA' $env:LOCALAPPDATA
Add 'env.APPDATA' $env:APPDATA
Add 'env.USERPROFILE' $env:USERPROFILE
Add 'env.TEMP' $env:TEMP
[IO.File]::WriteAllLines($OutFile, $lines, (New-Object Text.UTF8Encoding($false)))
