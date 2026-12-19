<#
.SYNOPSIS
  Builds index.json for a Warden knowledge catalogue and, with -KeyFile, signs it.

.DESCRIPTION
  Reads every *.json file in <Dir>\shards, writes <Dir>\index.json with the schema,
  the catalogue version, the date and each shard's name, byte size and SHA-256.
  With -KeyFile it also writes <Dir>\index.sig: base64 of an ECDSA P-256 signature
  (r||s, 64 bytes) over SHA-256 of the exact index.json bytes.

  The key file is a CNG EccPrivateBlob protected with DPAPI for the current user.
  It is only read, never copied; never put it in the repository.

  The repository's data\knowledge is the built-in catalogue: rebuild its index
  (without -KeyFile) after changing a shard and raise -Version. To publish, use
  publish-r2.ps1 (it calls this script with -KeyFile and -ContentAddressed, checks the
  result and uploads it in a CDN-safe order).

.EXAMPLE
  powershell -NoProfile -File tools\catalogue\build-index.ps1 -Dir data\knowledge -Version 2

.EXAMPLE
  powershell -NoProfile -File tools\catalogue\build-index.ps1 -Dir C:\scratch\cat -Version 2 `
    -KeyFile <signing key file>
#>
param(
    [Parameter(Mandatory = $true)] [string] $Dir,
    [Parameter(Mandatory = $true)] [ValidateRange(1, [long]::MaxValue)] [long] $Version,
    [string] $Generated = (Get-Date).ToUniversalTime().ToString('yyyy-MM-dd'),
    # Optional signed expiry date (YYYY-MM-DD). Warden refuses a downloaded index past it
    # (so an old one can't be replayed as current) and names a cached one past it as stale.
    # Publish a new version before this date.
    [string] $Expires,
    [string] $KeyFile,
    # Published catalogues (publish-r2.ps1): give each shard its immutable, content-addressed
    # download path "shards/<sha256>.json". The built-in catalogue has no paths.
    [switch] $ContentAddressed,
    # Expected public key (base64 BCRYPT_ECCPUBLIC_BLOB): signing stops if the key file's differs.
    [string] $PublicKey = 'RUNTMSAAAACtlR2+h+Lxs2/VBcDaAxlb2XwdrwK00SnVVaSOhSWg4mByML3OhOBq4Pgty9OGnY8MXqD01gn4XHPrjPEuLJ2i'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ($Generated -notmatch '^\d{4}-\d{2}-\d{2}$') { throw "Generated must be YYYY-MM-DD, not '$Generated'" }
if ($Expires -and ($Expires -notmatch '^\d{4}-\d{2}-\d{2}$' -or [string]::CompareOrdinal($Expires, $Generated) -lt 0)) { throw "Expires must be YYYY-MM-DD, on or after Generated, not '$Expires'" }
$root = (Resolve-Path -LiteralPath $Dir).Path
$shardDir = Join-Path $root 'shards'
$files = @(Get-ChildItem -LiteralPath $shardDir -File -Filter '*.json' | Sort-Object { $_.Name } -Culture ([cultureinfo]::InvariantCulture))
if ($files.Count -eq 0) { throw "No shards in $shardDir" }

$sha = [System.Security.Cryptography.SHA256]::Create()
$entries = foreach ($f in $files) {
    if ($f.Name -cnotmatch '^[a-z0-9_-]{1,64}\.json$') { throw "Shard name '$($f.Name)' isn't allowed (lowercase letters, digits, - and _)" }
    $bytes = [System.IO.File]::ReadAllBytes($f.FullName)
    # Shards must be UTF-8 JSON without a byte-order mark; Warden hashes the exact bytes.
    if ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) { throw "$($f.Name) starts with a BOM" }
    $null = (New-Object System.Text.UTF8Encoding($false, $true)).GetString($bytes) # throws on invalid UTF-8
    $hash = -join ($sha.ComputeHash($bytes) | ForEach-Object { $_.ToString('x2') })
    $path = if ($ContentAddressed) { ', "path": "shards/' + $hash + '.json"' } else { '' }
    '    { "name": "' + $f.Name + '", "size": ' + $bytes.Length + ', "sha256": "' + $hash + '"' + $path + ' }'
}
$nl = "`n"
$json = '{' + $nl + '  "schema": 1,' + $nl + '  "version": ' + $Version + ',' + $nl + '  "generated": "' + $Generated + '",' + $nl + $(if ($Expires) { '  "expires": "' + $Expires + '",' + $nl } else { '' }) +
    '  "shards": [' + $nl + ($entries -join (',' + $nl)) + $nl + '  ]' + $nl + '}' + $nl
$indexBytes = (New-Object System.Text.UTF8Encoding($false)).GetBytes($json)
$indexPath = Join-Path $root 'index.json'
[System.IO.File]::WriteAllBytes($indexPath, $indexBytes)
Write-Output "Wrote $indexPath (version $Version, $($files.Count) shards)"

if (-not $KeyFile) { return }

Add-Type -AssemblyName System.Security
Add-Type -AssemblyName System.Core
$protected = [System.IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $KeyFile).Path)
$blob = [System.Security.Cryptography.ProtectedData]::Unprotect($protected, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser)
try {
    $key = [System.Security.Cryptography.CngKey]::Import($blob, [System.Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob)
} finally {
    [Array]::Clear($blob, 0, $blob.Length)
}
try {
    $pub = [Convert]::ToBase64String($key.Export([System.Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob))
    if ($pub -ne $PublicKey) { throw "The key file doesn't match the expected public key; nothing signed." }
    $ecdsa = New-Object System.Security.Cryptography.ECDsaCng($key)
    $ecdsa.HashAlgorithm = [System.Security.Cryptography.CngAlgorithm]::Sha256
    # SignData hashes with SHA-256 and returns r||s (64 bytes), which Warden verifies.
    $sig = $ecdsa.SignData($indexBytes)
    if ($sig.Length -ne 64) { throw "Unexpected signature length $($sig.Length)" }
    if (-not $ecdsa.VerifyData($indexBytes, $sig)) { throw "The new signature doesn't verify" }
    $sigPath = Join-Path $root 'index.sig'
    [System.IO.File]::WriteAllText($sigPath, [Convert]::ToBase64String($sig) + $nl, (New-Object System.Text.UTF8Encoding($false)))
    Write-Output "Signed: $sigPath"
} finally {
    $key.Dispose()
}
