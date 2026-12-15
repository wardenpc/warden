<#
.SYNOPSIS
  Helpers for publish-r2.ps1 and its tests: SHA-256, the catalogue signature
  check Warden uses, AWS Signature Version 4 for R2's S3-compatible API, and
  credentials (environment variables or a DPAPI-protected file outside the
  repository). Dot-source it; it does nothing on its own and makes no network
  calls.
#>

Set-StrictMode -Version Latest

Add-Type -AssemblyName System.Security
Add-Type -AssemblyName System.Core

$script:Utf8 = New-Object System.Text.UTF8Encoding($false)

function Get-Sha256Hex([byte[]] $Bytes) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { return -join ($sha.ComputeHash($Bytes) | ForEach-Object { $_.ToString('x2') }) } finally { $sha.Dispose() }
}

function Get-HmacSha256([byte[]] $Key, [string] $Data) {
    $h = New-Object System.Security.Cryptography.HMACSHA256 -ArgumentList (, $Key)
    try { return $h.ComputeHash($script:Utf8.GetBytes($Data)) } finally { $h.Dispose() }
}

# True when any line of the signature file is a valid ECDSA P-256 (r||s) signature
# of the exact index bytes by the public key: the same rule as Warden's
# sig::verify_index (at most 4 lines, blank lines ignored).
function Test-IndexSignature([byte[]] $Index, [byte[]] $SigFile, [string] $PublicKey) {
    try { $text = (New-Object System.Text.UTF8Encoding($false, $true)).GetString($SigFile) } catch { return $false }
    $lines = @($text -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne '' })
    if ($lines.Count -eq 0 -or $lines.Count -gt 4) { return $false }
    $blob = [Convert]::FromBase64String($PublicKey)
    $key = [System.Security.Cryptography.CngKey]::Import($blob, [System.Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)
    try {
        $ecdsa = New-Object System.Security.Cryptography.ECDsaCng($key)
        $ecdsa.HashAlgorithm = [System.Security.Cryptography.CngAlgorithm]::Sha256
        foreach ($l in $lines) {
            try { $sig = [Convert]::FromBase64String($l) } catch { continue }
            if ($sig.Length -eq 64 -and $ecdsa.VerifyData($Index, $sig)) { return $true }
        }
        return $false
    } finally { $key.Dispose() }
}

# The signature lines of a signature file that verify this index (for carrying the
# previous release's signature into the next index.sig).
function Get-ValidSignatureLines([byte[]] $Index, [byte[]] $SigFile, [string] $PublicKey) {
    $text = $script:Utf8.GetString($SigFile)
    $lines = @($text -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne '' })
    @($lines | Where-Object { Test-IndexSignature $Index ($script:Utf8.GetBytes($_)) $PublicKey })
}

# Checks a published index the way Warden does (schema 1, shard names, lowercase
# hashes, content-addressed paths). Returns the parsed index; throws on a problem.
function Read-CatalogueIndex([byte[]] $Bytes, [switch] $RequirePaths) {
    $json = (New-Object System.Text.UTF8Encoding($false, $true)).GetString($Bytes)
    $i = $json | ConvertFrom-Json
    if ($i.schema -ne 1) { throw "index schema $($i.schema) isn't 1" }
    if (-not ($i.version -is [int] -or $i.version -is [long]) -or $i.version -lt 1) { throw "index version isn't a positive integer" }
    $shards = @($i.shards)
    if ($shards.Count -eq 0) { throw 'index lists no shards' }
    $seen = @{}
    foreach ($s in $shards) {
        if ($s.name -cnotmatch '^[a-z0-9_-]{1,64}\.json$' -or $seen.ContainsKey($s.name)) { throw "bad shard name '$($s.name)'" }
        $seen[$s.name] = $true
        if ($s.sha256 -cnotmatch '^[0-9a-f]{64}$') { throw "bad hash for $($s.name)" }
        $hasPath = $s.PSObject.Properties.Name -contains 'path' -and $null -ne $s.path
        if ($hasPath -and $s.path -cne "shards/$($s.sha256).json") { throw "bad path for $($s.name)" }
        if ($RequirePaths -and -not $hasPath) { throw "$($s.name) has no content-addressed path" }
    }
    return $i
}

# S3 canonical URI: every path segment percent-encoded once (RFC 3986 unreserved kept).
function ConvertTo-CanonicalUri([string] $Path) {
    '/' + ((($Path.TrimStart('/')) -split '/' | ForEach-Object {
        $b = $script:Utf8.GetBytes($_)
        -join ($b | ForEach-Object {
            $c = [char]$_
            if (($c -ge 'A' -and $c -le 'Z') -or ($c -ge 'a' -and $c -le 'z') -or ($c -ge '0' -and $c -le '9') -or '-_.~'.Contains([string]$c)) { [string]$c }
            else { '%' + $_.ToString('X2') }
        })
    }) -join '/')
}

# AWS Signature Version 4 (header form). $Headers: lowercase name -> value, every one
# of them signed; it must hold host and x-amz-date (yyyyMMddTHHmmssZ). Returns the
# Authorization header value. Never logs anything.
function New-SigV4Authorization {
    param(
        [Parameter(Mandatory)] [string] $Method,
        [Parameter(Mandatory)] [string] $CanonicalUri,
        [string] $CanonicalQuery = '',
        [Parameter(Mandatory)] [hashtable] $Headers,
        [Parameter(Mandatory)] [string] $PayloadHash,
        [Parameter(Mandatory)] [string] $AccessKeyId,
        [Parameter(Mandatory)] [string] $SecretAccessKey,
        [string] $Region = 'auto',
        [string] $Service = 's3'
    )
    $amzDate = $Headers['x-amz-date']
    if ($amzDate -notmatch '^\d{8}T\d{6}Z$') { throw 'x-amz-date missing or malformed' }
    $day = $amzDate.Substring(0, 8)
    $names = @($Headers.Keys | ForEach-Object { $_.ToLowerInvariant() } | Sort-Object -Culture ([cultureinfo]::InvariantCulture) -CaseSensitive)
    $canonHeaders = -join ($names | ForEach-Object { $_ + ':' + (($Headers[$_] -replace '\s+', ' ').Trim()) + "`n" })
    $signed = $names -join ';'
    $canonical = $Method + "`n" + $CanonicalUri + "`n" + $CanonicalQuery + "`n" + $canonHeaders + "`n" + $signed + "`n" + $PayloadHash
    $scope = "$day/$Region/$Service/aws4_request"
    $toSign = "AWS4-HMAC-SHA256`n$amzDate`n$scope`n" + (Get-Sha256Hex ($script:Utf8.GetBytes($canonical)))
    $k = Get-HmacSha256 ($script:Utf8.GetBytes('AWS4' + $SecretAccessKey)) $day
    $k = Get-HmacSha256 $k $Region
    $k = Get-HmacSha256 $k $Service
    $k = Get-HmacSha256 $k 'aws4_request'
    $sig = -join ((Get-HmacSha256 $k $toSign) | ForEach-Object { $_.ToString('x2') })
    "AWS4-HMAC-SHA256 Credential=$AccessKeyId/$scope, SignedHeaders=$signed, Signature=$sig"
}

# True when the path is inside a git working tree (a folder above it holds .git).
function Test-InsideRepository([string] $Path) {
    $dir = [System.IO.Path]::GetDirectoryName([System.IO.Path]::GetFullPath($Path))
    while ($dir) {
        if (Test-Path -LiteralPath (Join-Path $dir '.git')) { return $true }
        $dir = [System.IO.Path]::GetDirectoryName($dir)
    }
    return $false
}

function Get-DefaultCredentialFile { Join-Path $env:LOCALAPPDATA 'WardenCoordinator\r2-credentials.dpapi' }

# R2 credentials: R2_ACCOUNT_ID, R2_ACCESS_KEY_ID and R2_SECRET_ACCESS_KEY from the
# environment, else a DPAPI-protected file (this Windows account only) outside any
# repository. Returns $null when there are none. The values are never printed.
function Get-R2Credentials([string] $CredentialFile) {
    if ($env:R2_ACCESS_KEY_ID -and $env:R2_SECRET_ACCESS_KEY) {
        return [pscustomobject]@{ Source = 'environment'; AccountId = $env:R2_ACCOUNT_ID; AccessKeyId = $env:R2_ACCESS_KEY_ID; SecretAccessKey = $env:R2_SECRET_ACCESS_KEY }
    }
    if (-not $CredentialFile) { $CredentialFile = Get-DefaultCredentialFile }
    if (-not (Test-Path -LiteralPath $CredentialFile)) { return $null }
    if (Test-InsideRepository $CredentialFile) { throw 'The credential file is inside a repository; move it out (for example under %LOCALAPPDATA%).' }
    $plain = [System.Security.Cryptography.ProtectedData]::Unprotect([System.IO.File]::ReadAllBytes($CredentialFile), $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser)
    try { $c = $script:Utf8.GetString($plain) | ConvertFrom-Json } finally { [Array]::Clear($plain, 0, $plain.Length) }
    [pscustomobject]@{ Source = 'credential file'; AccountId = $c.account_id; AccessKeyId = $c.access_key_id; SecretAccessKey = $c.secret_access_key }
}

function Save-R2Credentials([string] $CredentialFile, [string] $AccountId, [string] $AccessKeyId, [string] $SecretAccessKey) {
    if (-not $CredentialFile) { $CredentialFile = Get-DefaultCredentialFile }
    if (Test-InsideRepository $CredentialFile) { throw 'Refusing to write credentials inside a repository.' }
    $json = @{ account_id = $AccountId; access_key_id = $AccessKeyId; secret_access_key = $SecretAccessKey } | ConvertTo-Json -Compress
    $plain = $script:Utf8.GetBytes($json)
    try {
        $protected = [System.Security.Cryptography.ProtectedData]::Protect($plain, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser)
    } finally { [Array]::Clear($plain, 0, $plain.Length) }
    $null = New-Item -ItemType Directory -Force -Path ([System.IO.Path]::GetDirectoryName([System.IO.Path]::GetFullPath($CredentialFile)))
    [System.IO.File]::WriteAllBytes($CredentialFile, $protected)
    return $CredentialFile
}
