# Fails if a built executable lost the exploit mitigations Windows applies from
# its PE header: ASLR (dynamic base, high-entropy 64-bit) and DEP (NX compat).
# A toolchain or linker change could drop them silently; this keeps them.
# Control Flow Guard and CET shadow stacks aren't checked: the GNU toolchain
# can't produce them (Rust only supports CFG on MSVC), a known gap.
param([Parameter(Mandatory)][string[]]$Path)
$required = [ordered]@{ 'HIGH_ENTROPY_VA' = 0x20; 'DYNAMIC_BASE' = 0x40; 'NX_COMPAT' = 0x100 }
$failed = $false
foreach ($p in $Path) {
    $b = [IO.File]::ReadAllBytes((Resolve-Path $p))
    if ($b[0] -ne 0x4D -or $b[1] -ne 0x5A) { Write-Output "::error::$p is not a PE file"; $failed = $true; continue }
    $pe = [BitConverter]::ToInt32($b, 0x3C)
    if ([BitConverter]::ToUInt32($b, $pe) -ne 0x4550) { Write-Output "::error::$p has no PE signature"; $failed = $true; continue }
    $opt = $pe + 24
    $magic = [BitConverter]::ToUInt16($b, $opt)
    if ($magic -ne 0x20B) { Write-Output "::error::$p is not a 64-bit (PE32+) image (magic 0x$('{0:X}' -f $magic))"; $failed = $true; continue }
    $dll = [BitConverter]::ToUInt16($b, $opt + 70)
    $missing = @($required.Keys | Where-Object { -not ($dll -band $required[$_]) })
    if ($missing.Count) { Write-Output "::error::$p is missing $($missing -join ', ') (DllCharacteristics 0x$('{0:X4}' -f $dll))"; $failed = $true }
    else { Write-Output "$p : ASLR (high entropy) and DEP present (DllCharacteristics 0x$('{0:X4}' -f $dll))" }
}
if ($failed) { exit 1 }
