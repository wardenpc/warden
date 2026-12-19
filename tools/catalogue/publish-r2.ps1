<#
.SYNOPSIS
  Builds, signs, checks and publishes a Warden knowledge catalogue to Cloudflare R2,
  or checks what is published.

.DESCRIPTION
  Layout in the bucket (docs/design/v0.8-knowledge-catalogue.md, "Hosting"):

    index.json              mutable entry point: the signed index (short cache)
    index.sig               mutable: signature of the new index, plus the previous
                            release's while the release goes live (short cache)
    shards/<sha256>.json    immutable, content-addressed shards (cached for a year)

  -Mode Publish (default)
    1. Copies <Source>\shards\*.json to a staging folder, writes index.json with
       content-addressed paths and signs it with -KeyFile (build-index.ps1).
    2. Checks the signature with the public key, the index and every shard
       (Warden's rules) before anything else.
    3. Reads the published index.json and index.sig through -PublicUrl (bypassing the
       CDN cache) and, with credentials, from the bucket itself. Refuses if a published
       catalogue doesn't verify, if -Version isn't greater than the published one, or
       if nothing is published and -FirstPublish isn't given.
    4. Stages the exact upload set in <Stage>\upload and prints the request list.
    5. Uploads, in this order: new shards (their paths are new, so no client sees
       them yet) and checks each through -PublicUrl; index.sig with the new and the
       previous signature (every cached index.json still verifies); waits
       -SettleSeconds so cached copies of the old index.sig expire; index.json.
       Then verifies the release through -PublicUrl.
    With -DryRun it does steps 1, 2 and 4 and prints the requests it would send. No
    network call at all; with -RemoteDir it also does step 3 against a local folder.

  -Mode Verify
    Fetches index.json and index.sig through -PublicUrl as Warden does, checks the
    signature, the index and every shard's size and SHA-256, and reports the
    Cache-Control headers. -RemoteDir checks a local copy of the bucket instead.

  -Mode SaveCredentials
    Asks for the R2 account ID, access key ID and secret access key and saves them
    protected with DPAPI for this Windows account, by default to a file under
    %LOCALAPPDATA% (or -CredentialFile). Never inside a repository.

  Credentials: R2_ACCOUNT_ID, R2_ACCESS_KEY_ID and R2_SECRET_ACCESS_KEY environment
  variables, else the DPAPI file. Use a token scoped to Object Read & Write on the
  target bucket only. Credentials are never printed or written to the staging
  folder. Only the maintainer publishes.

.EXAMPLE
  # Plan only: no network calls.
  powershell -NoProfile -File tools\catalogue\publish-r2.ps1 -Source data\knowledge -Version 3 `
    -Bucket <bucket> -KeyFile <signing key file> `
    -PublicUrl https://knowledge.example.org/ -DryRun

.EXAMPLE
  powershell -NoProfile -File tools\catalogue\publish-r2.ps1 -Mode Verify -PublicUrl https://knowledge.example.org/
#>
[CmdletBinding()]
param(
    [ValidateSet('Publish', 'Verify', 'SaveCredentials')] [string] $Mode = 'Publish',
    # A catalogue folder with shards\*.json (for example data\knowledge).
    [string] $Source,
    [long] $Version,
    [string] $KeyFile,
    # The public, read-only address clients use (the custom domain), ending in /.
    [string] $PublicUrl,
    # The R2 bucket name. Required for -Mode Publish; there is no default.
    [string] $Bucket,
    [string] $CredentialFile,
    # Staging folder (new or empty). Default: a new folder under %TEMP%.
    [string] $Stage,
    # Must exceed the edge cache time of index.sig (max-age=60 below).
    [ValidateRange(0, 3600)] [int] $SettleSeconds = 120,
    [switch] $DryRun,
    [switch] $FirstPublish,
    # Instead of -PublicUrl, read the published files from this folder (a copy of the
    # bucket). For dry runs and tests; never uploads anything.
    [string] $RemoteDir,
    [string] $Generated = (Get-Date).ToUniversalTime().ToString('yyyy-MM-dd'),
    # Optional signed expiry date for the index (build-index.ps1 -Expires).
    [string] $Expires,
    # Expected public key (base64 BCRYPT_ECCPUBLIC_BLOB): Warden's production key.
    [string] $PublicKey = 'RUNTMSAAAACtlR2+h+Lxs2/VBcDaAxlb2XwdrwK00SnVVaSOhSWg4mByML3OhOBq4Pgty9OGnY8MXqD01gn4XHPrjPEuLJ2i'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot 'r2-lib.ps1')

$EntryCache = 'public, max-age=60'
$ShardCache = 'public, max-age=31536000, immutable'
$Utf8 = New-Object System.Text.UTF8Encoding($false)

function Write-Step([string] $Text) { Write-Output $Text }

function Assert-PublicUrl {
    if (-not $PublicUrl) { throw '-PublicUrl is required (the custom-domain address clients use, ending in /).' }
    if ($PublicUrl -cnotmatch '^https://[a-z0-9]([a-z0-9.-]*[a-z0-9])?(:[0-9]{1,5})?/([A-Za-z0-9._~-]+/)*$') {
        throw "-PublicUrl must be https://<host>/[path/], lowercase host, ending in / (got '$PublicUrl')."
    }
    if ($PublicUrl -match '^https://[^/]*\.r2\.dev/') { throw 'r2.dev addresses are rate-limited and not for production; use the custom domain.' }
}

# ---------------------------------------------------------------------------
# Network (never reached with -DryRun or -RemoteDir)
# ---------------------------------------------------------------------------

$script:Http = $null
function Get-Http {
    if (-not $script:Http) {
        if ($DryRun) { throw 'internal: network use in a dry run' }
        Add-Type -AssemblyName System.Net.Http
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        [Net.ServicePointManager]::Expect100Continue = $false
        $h = New-Object System.Net.Http.HttpClientHandler
        $h.AllowAutoRedirect = $false
        $h.UseCookies = $false
        $script:Http = New-Object System.Net.Http.HttpClient($h)
        $script:Http.Timeout = [TimeSpan]::FromSeconds(60)
        $script:Http.DefaultRequestHeaders.UserAgent.ParseAdd('Warden-catalogue-publisher/1')
    }
    $script:Http
}

# A published file: @{ Status = 200 | 404; Bytes; CacheControl }. Anything else throws.
function Get-Published([string] $RelPath, [switch] $BypassCache) {
    if ($RemoteDir) {
        $p = Join-Path $RemoteDir ($RelPath -replace '/', '\')
        if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { return @{ Status = 404; Bytes = $null; CacheControl = $null } }
        return @{ Status = 200; Bytes = [System.IO.File]::ReadAllBytes($p); CacheControl = '(local copy)' }
    }
    $url = $PublicUrl + $RelPath
    # The publisher (not Warden) adds a random query so the CDN answers from the bucket.
    if ($BypassCache) { $url += '?publish-check=' + [guid]::NewGuid().ToString('N') }
    $resp = (Get-Http).GetAsync($url).GetAwaiter().GetResult()
    try {
        $code = [int]$resp.StatusCode
        if ($code -eq 404) { return @{ Status = 404; Bytes = $null; CacheControl = $null } }
        if ($code -ne 200) { throw "GET $PublicUrl$RelPath answered $code" }
        $cc = if ($resp.Headers.CacheControl) { $resp.Headers.CacheControl.ToString() } else { '(none)' }
        return @{ Status = 200; Bytes = $resp.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult(); CacheControl = $cc }
    } finally { $resp.Dispose() }
}

# A request to R2's S3 API, signed with SigV4. Returns @{ Status; Bytes }.
function Invoke-R2([string] $Method, [string] $Key, [byte[]] $Body, [string] $ContentType, [string] $CacheControl) {
    $r2Host = "$($script:Creds.AccountId).r2.cloudflarestorage.com"
    $uri = ConvertTo-CanonicalUri "$Bucket/$Key"
    if ($null -eq $Body) { $Body = [byte[]]@() }
    $payload = Get-Sha256Hex $Body
    $headers = @{
        'host' = $r2Host
        'x-amz-date' = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [cultureinfo]::InvariantCulture)
        'x-amz-content-sha256' = $payload
    }
    if ($Method -eq 'PUT') { $headers['content-type'] = $ContentType; $headers['cache-control'] = $CacheControl }
    $auth = New-SigV4Authorization -Method $Method -CanonicalUri $uri -Headers $headers -PayloadHash $payload `
        -AccessKeyId $script:Creds.AccessKeyId -SecretAccessKey $script:Creds.SecretAccessKey
    $req = New-Object System.Net.Http.HttpRequestMessage([System.Net.Http.HttpMethod]::new($Method), "https://$r2Host$uri")
    $null = $req.Headers.TryAddWithoutValidation('Authorization', $auth)
    $null = $req.Headers.TryAddWithoutValidation('x-amz-date', $headers['x-amz-date'])
    $null = $req.Headers.TryAddWithoutValidation('x-amz-content-sha256', $payload)
    if ($Method -eq 'PUT') {
        $null = $req.Headers.TryAddWithoutValidation('Cache-Control', $CacheControl)
        $req.Content = New-Object System.Net.Http.ByteArrayContent(, $Body)
        $null = $req.Content.Headers.TryAddWithoutValidation('Content-Type', $ContentType)
    }
    $resp = (Get-Http).SendAsync($req).GetAwaiter().GetResult()
    try {
        $code = [int]$resp.StatusCode
        $bytes = $resp.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
        # Never echo the request (it carries the Authorization header); the answer is safe.
        if ($code -ne 200 -and $code -ne 404) { throw "$Method $Key answered $code`: $($Utf8.GetString($bytes))" }
        return @{ Status = $code; Bytes = $bytes }
    } finally { $resp.Dispose(); $req.Dispose() }
}

# ---------------------------------------------------------------------------
# Checks
# ---------------------------------------------------------------------------

# Every shard of an index, from a reader (path -> bytes or $null), checked the way
# Warden checks it. Returns a list of problems (empty when the catalogue is good).
function Test-Shards($Index, [scriptblock] $ReadShard) {
    $problems = @()
    $hasSettings = $false
    foreach ($s in @($Index.shards)) {
        $bytes = & $ReadShard $s
        if ($null -eq $bytes) { $problems += "$($s.name): missing"; continue }
        if ($bytes.Length -ne $s.size) { $problems += "$($s.name): $($bytes.Length) bytes, index says $($s.size)"; continue }
        if ((Get-Sha256Hex $bytes) -cne $s.sha256) { $problems += "$($s.name): SHA-256 differs from the index"; continue }
        try {
            $obj = (New-Object System.Text.UTF8Encoding($false, $true)).GetString($bytes) | ConvertFrom-Json
            if ($null -eq $obj -or $obj.GetType() -ne [System.Management.Automation.PSCustomObject]) { $problems += "$($s.name): not a JSON object"; continue }
            if ($obj.PSObject.Properties.Name -contains 'settings' -and @($obj.settings).Count -gt 0) { $hasSettings = $true }
        } catch { $problems += "$($s.name): not valid JSON" }
    }
    if (-not $hasSettings -and $problems.Count -eq 0) { $problems += 'no shard has settings (Warden rejects such a catalogue)' }
    , $problems
}

# The published catalogue as one source sees it: $null when nothing is published,
# else @{ Version; Index; IndexBytes; SigLines }. Throws when it doesn't verify.
function Read-PublishedState([string] $Name, [scriptblock] $Get) {
    $i = & $Get 'index.json'
    $s = & $Get 'index.sig'
    if ($i.Status -eq 404 -and $s.Status -eq 404) { return $null }
    if ($i.Status -ne 200 -or $s.Status -ne 200) { throw "$Name has only one of index.json and index.sig; check with -Mode Verify before publishing." }
    if (-not (Test-IndexSignature $i.Bytes $s.Bytes $PublicKey)) { throw "The catalogue published at $Name doesn't verify with the public key; investigate before publishing." }
    $index = Read-CatalogueIndex $i.Bytes
    @{ Version = [long]$index.version; Index = $index; IndexBytes = $i.Bytes; SigLines = @(Get-ValidSignatureLines $i.Bytes $s.Bytes $PublicKey) }
}

# ---------------------------------------------------------------------------
# Modes
# ---------------------------------------------------------------------------

function Invoke-Verify {
    if (-not $RemoteDir) { Assert-PublicUrl }
    $where = if ($RemoteDir) { $RemoteDir } else { $PublicUrl }
    Write-Step "Verifying the catalogue published at $where (as Warden reads it)"
    $i = Get-Published 'index.json'
    $s = Get-Published 'index.sig'
    if ($i.Status -ne 200 -or $s.Status -ne 200) { throw "FAILED: index.json answered $($i.Status), index.sig answered $($s.Status)" }
    Write-Step "  index.json  $($i.Bytes.Length) bytes  Cache-Control: $($i.CacheControl)"
    Write-Step "  index.sig   $($s.Bytes.Length) bytes  Cache-Control: $($s.CacheControl)"
    if (-not (Test-IndexSignature $i.Bytes $s.Bytes $PublicKey)) { throw 'FAILED: the signature does not verify with the public key' }
    $index = Read-CatalogueIndex $i.Bytes -RequirePaths
    Write-Step "  signature   valid; version $($index.version), generated $($index.generated), $(@($index.shards).Count) shards"
    $cc = @{}
    $problems = Test-Shards $index {
        param($sh)
        $r = Get-Published $sh.path
        $cc[$sh.name] = $r.CacheControl
        if ($r.Status -eq 200) { $r.Bytes } else { $null }
    }
    foreach ($sh in @($index.shards)) { Write-Step ("  {0,-22} {1}  Cache-Control: {2}" -f $sh.name, $sh.path, $cc[$sh.name]) }
    if ($problems.Count -gt 0) { throw ("FAILED:`n  " + ($problems -join "`n  ")) }
    Write-Step "OK: version $($index.version) verifies (signature, index, every shard's size and SHA-256)."
}

function Invoke-SaveCredentials {
    $account = Read-Host 'R2 account ID'
    $id = Read-Host 'R2 access key ID'
    $secure = Read-Host 'R2 secret access key' -AsSecureString
    $ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
    try { $secret = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr) } finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr) }
    $path = Save-R2Credentials $CredentialFile $account $id $secret
    Write-Step "Saved, protected for this Windows account: $path"
}

function Invoke-Publish {
    if (-not $Source -or -not $KeyFile -or $Version -lt 1) { throw '-Source, -Version (1 or more) and -KeyFile are required.' }
    if ($RemoteDir -and -not $DryRun) { throw '-RemoteDir is only for -DryRun.' }
    Assert-PublicUrl
    if (-not $Bucket) { throw '-Bucket is required (the R2 bucket to publish to).' }

    # 1. Build and sign in a staging folder.
    if (-not $Stage) { $Stage = Join-Path ([System.IO.Path]::GetTempPath()) ("warden-catalogue-v$Version-" + (Get-Date).ToString('yyyyMMdd-HHmmss')) }
    if ((Test-Path -LiteralPath $Stage) -and @(Get-ChildItem -LiteralPath $Stage -Force).Count -gt 0) { throw "The staging folder $Stage isn't empty." }
    $build = Join-Path $Stage 'build'
    $upload = Join-Path $Stage 'upload'
    $null = New-Item -ItemType Directory -Force -Path (Join-Path $build 'shards'), (Join-Path $upload 'shards')
    $srcShards = Join-Path (Resolve-Path -LiteralPath $Source).Path 'shards'
    Copy-Item -Path (Join-Path $srcShards '*.json') -Destination (Join-Path $build 'shards')
    & (Join-Path $PSScriptRoot 'build-index.ps1') -Dir $build -Version $Version -Generated $Generated -Expires $Expires -KeyFile $KeyFile -PublicKey $PublicKey -ContentAddressed | Out-Null
    $indexBytes = [System.IO.File]::ReadAllBytes((Join-Path $build 'index.json'))
    $sigBytes = [System.IO.File]::ReadAllBytes((Join-Path $build 'index.sig'))

    # 2. Check the release as Warden will.
    if (-not (Test-IndexSignature $indexBytes $sigBytes $PublicKey)) { throw 'The new signature does not verify with the public key; nothing published.' }
    $index = Read-CatalogueIndex $indexBytes -RequirePaths
    if ([long]$index.version -ne $Version) { throw 'internal: version mismatch' }
    $problems = Test-Shards $index { param($sh) [System.IO.File]::ReadAllBytes((Join-Path $build "shards\$($sh.name)")) }
    if ($problems.Count -gt 0) { throw ("The new catalogue isn't valid; nothing published:`n  " + ($problems -join "`n  ")) }
    Write-Step "Built and signed version $Version ($(@($index.shards).Count) shards) in $build; signature verified with the public key."

    # 3. What is published now.
    $script:Creds = $null
    if (-not $DryRun) {
        $script:Creds = Get-R2Credentials $CredentialFile
        if (-not $script:Creds -or -not $script:Creds.AccountId) { throw 'No R2 credentials (R2_ACCOUNT_ID, R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY or -Mode SaveCredentials).' }
        Write-Step "Credentials: from the $($script:Creds.Source) (not shown)."
    }
    $states = @()
    if ($RemoteDir) {
        $states += , @('the -RemoteDir copy', (Read-PublishedState $RemoteDir { param($p) Get-Published $p }))
    } elseif (-not $DryRun) {
        $states += , @($PublicUrl, (Read-PublishedState $PublicUrl { param($p) Get-Published $p -BypassCache }))
        $states += , @("bucket $Bucket", (Read-PublishedState "bucket $Bucket" { param($p) Invoke-R2 'GET' $p }))
    }
    $published = @($states | Where-Object { $null -ne $_[1] } | ForEach-Object { $_[1] })
    $remote = $null
    if ($states.Count -eq 0) {
        Write-Step 'Published version: not read (dry run without -RemoteDir); a real run refuses unless -Version is greater.'
    } elseif ($published.Count -eq 0) {
        if (-not $FirstPublish) { throw 'Nothing is published yet; give -FirstPublish for the first release.' }
        Write-Step 'Published version: none (first publish).'
    } else {
        if ($FirstPublish) { throw '-FirstPublish given, but a catalogue is already published.' }
        if ($published.Count -lt $states.Count) { throw 'The public address and the bucket disagree about whether a catalogue is published; check with -Mode Verify.' }
        $remote = $published | Sort-Object { $_.Version } -Descending | Select-Object -First 1
        Write-Step "Published version: $($remote.Version)."
        if ($Version -le $remote.Version) { throw "Version $Version isn't greater than the published version $($remote.Version); nothing published." }
    }

    # 4. The exact upload set.
    $known = @{}
    if ($remote) { foreach ($sh in @($remote.Index.shards)) { $known[$sh.sha256] = $true } }
    $newShards = @($index.shards | Where-Object { -not $known.ContainsKey($_.sha256) })
    foreach ($sh in $newShards) {
        Copy-Item -LiteralPath (Join-Path $build "shards\$($sh.name)") -Destination (Join-Path $upload ($sh.path -replace '/', '\'))
    }
    $newLine = $Utf8.GetString($sigBytes).Trim()
    $sigLines = @($newLine)
    if ($remote -and $remote.SigLines.Count -gt 0) { $sigLines += $remote.SigLines[0] }
    $uploadSig = $Utf8.GetBytes(($sigLines -join "`n") + "`n")
    if (-not (Test-IndexSignature $indexBytes $uploadSig $PublicKey)) { throw 'internal: the staged index.sig does not verify' }
    [System.IO.File]::WriteAllBytes((Join-Path $upload 'index.sig'), $uploadSig)
    [System.IO.File]::WriteAllBytes((Join-Path $upload 'index.json'), $indexBytes)

    $endpoint = if ($script:Creds) { "https://$($script:Creds.AccountId).r2.cloudflarestorage.com/$Bucket/" } else { "https://<R2_ACCOUNT_ID>.r2.cloudflarestorage.com/$Bucket/" }
    $plan = New-Object System.Collections.Generic.List[object]
    foreach ($sh in $newShards) {
        $plan.Add([pscustomobject]@{ Op = 'PUT'; Key = $sh.path; File = Join-Path $upload ($sh.path -replace '/', '\'); Type = 'application/json'; Cache = $ShardCache; Sha = $sh.sha256 })
    }
    foreach ($sh in $newShards) { $plan.Add([pscustomobject]@{ Op = 'CHECK'; Key = $sh.path; Sha = $sh.sha256 }) }
    $plan.Add([pscustomobject]@{ Op = 'PUT'; Key = 'index.sig'; File = Join-Path $upload 'index.sig'; Type = 'text/plain'; Cache = $EntryCache; Sha = Get-Sha256Hex $uploadSig })
    $plan.Add([pscustomobject]@{ Op = 'WAIT'; Seconds = $SettleSeconds })
    $plan.Add([pscustomobject]@{ Op = 'PUT'; Key = 'index.json'; File = Join-Path $upload 'index.json'; Type = 'application/json'; Cache = $EntryCache; Sha = Get-Sha256Hex $indexBytes })
    $plan.Add([pscustomobject]@{ Op = 'VERIFY' })

    Write-Step "Upload set: $upload ($($newShards.Count) new shards of $(@($index.shards).Count), index.sig with $($sigLines.Count) signature(s), index.json)."
    Write-Step 'Requests, in order:'
    $n = 0
    foreach ($p in $plan) {
        $n++
        switch ($p.Op) {
            'PUT' { Write-Step ("{0,3}. PUT   {1}{2}  Content-Type: {3}  Cache-Control: {4}  ({5} bytes, sha256 {6})" -f $n, $endpoint, $p.Key, $p.Type, $p.Cache, (Get-Item -LiteralPath $p.File).Length, $p.Sha) }
            'CHECK' { Write-Step ("{0,3}. GET   {1}{2}?publish-check=<random>  (must answer the staged bytes)" -f $n, $PublicUrl, $p.Key) }
            'WAIT' { Write-Step ("{0,3}. WAIT  {1} s  (cached copies of the old index.sig expire; the old index.json still verifies)" -f $n, $p.Seconds) }
            'VERIFY' { Write-Step ("{0,3}. GET   {1}index.json, index.sig and every shard?publish-check=<random>  (verify the release)" -f $n, $PublicUrl) }
        }
    }
    if ($DryRun) {
        Write-Step 'Dry run: no network calls were made and nothing was uploaded.'
        return
    }

    # 5. Upload in that order; stop at the first failure (clients keep the old release).
    foreach ($p in $plan) {
        switch ($p.Op) {
            'PUT' {
                $null = Invoke-R2 'PUT' $p.Key ([System.IO.File]::ReadAllBytes($p.File)) $p.Type $p.Cache
                Write-Step "Uploaded $($p.Key)"
            }
            'CHECK' {
                $r = Get-Published $p.Key -BypassCache
                if ($r.Status -ne 200 -or (Get-Sha256Hex $r.Bytes) -cne $p.Sha) { throw "$($p.Key) isn't served correctly at $PublicUrl; index.json not updated, clients keep the old release." }
            }
            'WAIT' { if ($p.Seconds -gt 0) { Write-Step "Waiting $($p.Seconds) s"; Start-Sleep -Seconds $p.Seconds } }
            'VERIFY' {
                $i = Get-Published 'index.json' -BypassCache
                $s = Get-Published 'index.sig' -BypassCache
                if ($i.Status -ne 200 -or -not (Test-IndexSignature $i.Bytes $s.Bytes $PublicKey)) { throw 'The published entry point does not verify; check with -Mode Verify.' }
                $live = Read-CatalogueIndex $i.Bytes -RequirePaths
                if ([long]$live.version -ne $Version) { throw "The bucket serves version $($live.version), not $Version." }
                $problems = Test-Shards $live { param($sh) $r = Get-Published $sh.path; if ($r.Status -eq 200) { $r.Bytes } else { $null } }
                if ($problems.Count -gt 0) { throw ("Published, but checking failed:`n  " + ($problems -join "`n  ")) }
                Write-Step "Published version $Version; it verifies at $PublicUrl."
            }
        }
    }
}

switch ($Mode) {
    'Publish' { Invoke-Publish }
    'Verify' { Invoke-Verify }
    'SaveCredentials' { Invoke-SaveCredentials }
}
