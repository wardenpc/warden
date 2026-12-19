# Administrator Protection question, inside Windows Sandbox only: can an
# elevated administrator in a DIFFERENT account and logon session open a
# standard user's process with PROCESS_QUERY_LIMITED_INFORMATION and read its
# image path and exit code? That is what the helper's caller check does
# (src/helper/mod.rs open_window_pipe) when the window runs as the user and
# the helper as another administrator (over-the-shoulder elevation, and every
# elevation under Administrator Protection). It is not AP itself (Sandbox
# can't enable AP); it checks the process-DACL part of the question.
# Results go to C:\sbx\out\results.txt and done.txt.
$ErrorActionPreference = 'Continue'
$out = 'C:\sbx\out'
$log = Join-Path $out 'results.txt'
function Write-Result($t) { Add-Content -LiteralPath $log -Value $t }
try {
    $pw = ConvertTo-SecureString ('Wt!' + [guid]::NewGuid().ToString('N').Substring(0, 12)) -AsPlainText -Force
    New-LocalUser -Name 'wuser' -Password $pw -PasswordNeverExpires | Out-Null
    $cred = New-Object System.Management.Automation.PSCredential ('wuser', $pw)
    $isAdmin = (Get-LocalGroupMember -Group 'Administrators' | Where-Object { $_.Name -like '*\wuser' }) -ne $null
    Write-Result ("{0} wuser is a standard user (not an administrator)" -f $(if (-not $isAdmin) { 'PASS' } else { 'FAIL' }))

    # The "window": a long-running process started as wuser in its own logon session.
    $target = Start-Process -FilePath "$env:SystemRoot\System32\PING.EXE" -ArgumentList '-n', '120', '127.0.0.1' -Credential $cred -LoadUserProfile -WorkingDirectory 'C:\' -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 2
    Write-Result ("INFO target pid {0} owner {1}" -f $target.Id, (Get-CimInstance Win32_Process -Filter "ProcessId=$($target.Id)" | Invoke-CimMethod -MethodName GetOwner).User)

    # The "helper": a fresh elevated PowerShell (this account), no debug privilege enabled.
    $probe = @'
param($TargetPid)
Add-Type -TypeDefinition @"
using System; using System.Runtime.InteropServices; using System.Text;
public static class P {
  [DllImport("kernel32", SetLastError=true)] public static extern IntPtr OpenProcess(uint a, bool i, uint pid);
  [DllImport("kernel32", SetLastError=true, CharSet=CharSet.Unicode)] public static extern bool QueryFullProcessImageNameW(IntPtr h, uint f, StringBuilder b, ref uint n);
  [DllImport("kernel32", SetLastError=true)] public static extern bool GetExitCodeProcess(IntPtr h, out uint c);
  [DllImport("kernel32")] public static extern bool CloseHandle(IntPtr h);
  [DllImport("advapi32", SetLastError=true)] public static extern bool OpenProcessToken(IntPtr p, uint a, out IntPtr t);
  [DllImport("advapi32", SetLastError=true, CharSet=CharSet.Unicode)] public static extern bool LookupPrivilegeValueW(string s, string n, out long l);
  [StructLayout(LayoutKind.Sequential, Pack=4)] public struct TP { public uint Count; public long Luid; public uint Attr; }
  [DllImport("advapi32", SetLastError=true)] public static extern bool AdjustTokenPrivileges(IntPtr t, bool d, ref TP n, uint l, IntPtr p, IntPtr r);
  [DllImport("kernel32")] public static extern IntPtr GetCurrentProcess();
  public static bool DropDebug() { IntPtr t; if (!OpenProcessToken(GetCurrentProcess(), 0x28, out t)) return false; long l; if (!LookupPrivilegeValueW(null, "SeDebugPrivilege", out l)) return false; TP tp = new TP(); tp.Count = 1; tp.Luid = l; tp.Attr = 4; return AdjustTokenPrivileges(t, false, ref tp, 0, IntPtr.Zero, IntPtr.Zero) && Marshal.GetLastWin32Error() == 0; }
}
"@
$dropped = [P]::DropDebug()
$m = whoami /priv | Select-String 'SeDebugPrivilege'; $priv = if ($m) { $m.ToString().Trim() } else { 'no debug privilege in token' }
$h = [P]::OpenProcess(0x1000, $false, [uint32]$TargetPid)
if ($h -eq [IntPtr]::Zero) { "OPEN_FAILED err=" + [Runtime.InteropServices.Marshal]::GetLastWin32Error() + " dropped=$dropped | " + $priv; exit }
$sb = New-Object System.Text.StringBuilder 32768; [uint32]$n = 32768
$img = if ([P]::QueryFullProcessImageNameW($h, 0, $sb, [ref]$n)) { $sb.ToString() } else { "IMG_FAILED" }
[uint32]$c = 0; $code = if ([P]::GetExitCodeProcess($h, [ref]$c)) { $c } else { "CODE_FAILED" }
[void][P]::CloseHandle($h)
"OPENED image=$img exit=$code dropped=$dropped | $priv"
'@
    $probeFile = 'C:\sbx\probe.ps1'
    Set-Content -LiteralPath $probeFile -Value $probe
    $res = & powershell -NoProfile -ExecutionPolicy Bypass -File $probeFile -TargetPid $target.Id 2>&1 | Out-String
    $res = $res.Trim()
    Write-Result ("INFO probe: {0}" -f $res)
    $ok = $res.StartsWith('OPENED') -and $res -match 'PING\.EXE' -and $res -match 'exit=259'
    Write-Result ("{0} other administrator opens the user's process for a limited query and reads image + exit code (259 = still running)" -f $(if ($ok) { 'PASS' } else { 'FAIL' }))
    Write-Result ("INFO SeDebugPrivilege removed before the query: {0}" -f ($res -match "dropped=True" -and $res -match "no debug privilege"))
    Stop-Process -Id $target.Id -Force -ErrorAction SilentlyContinue
} catch {
    Write-Result "FAIL script error: $($_.Exception.Message)"
}
Set-Content -LiteralPath (Join-Path $out 'done.txt') -Value 'done'
