<#
.SYNOPSIS
  Offline tests of publish-r2.ps1 and r2-lib.ps1: SigV4 against AWS's published
  test vectors, dry runs (request order, upload set, refusals), the two-signature
  index.sig, Verify mode against a local copy of a bucket, URL rules and
  credential handling. Uses a throwaway key and a scratch folder under %TEMP%; makes
  no network calls. Exit code 0 when every check passes.

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File tools\catalogue\test-publish-r2.ps1
#>
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot 'r2-lib.ps1')
$publish = Join-Path $PSScriptRoot 'publish-r2.ps1'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$utf8 = New-Object System.Text.UTF8Encoding($false)

$script:failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { Write-Output "ok    $What" } else { Write-Output "FAIL  $What"; $script:failed++ }
}
# Runs publish-r2.ps1; returns @{ Out = text; Err = error message or $null }.
function Run([hashtable] $A) {
    try { $out = & $publish @A 2>&1 | Out-String; @{ Out = $out; Err = $null } }
    catch { @{ Out = ''; Err = $_.Exception.Message } }
}

$scratch = Join-Path ([System.IO.Path]::GetTempPath()) ('warden-publish-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $scratch
$savedEnv = @{}
foreach ($v in 'R2_ACCOUNT_ID', 'R2_ACCESS_KEY_ID', 'R2_SECRET_ACCESS_KEY') { $savedEnv[$v] = [Environment]::GetEnvironmentVariable($v) }
try {
    # --- SigV4 (AWS's published examples) -----------------------------------------
    $empty = Get-Sha256Hex ([byte[]]@())
    $a = New-SigV4Authorization -Method GET -CanonicalUri '/' -Headers @{ 'host' = 'example.amazonaws.com'; 'x-amz-date' = '20150830T123600Z' } `
        -PayloadHash $empty -AccessKeyId AKIDEXAMPLE -SecretAccessKey 'wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY' -Region us-east-1 -Service service
    Check ($a -like '*Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31') 'SigV4 get-vanilla'
    $a = New-SigV4Authorization -Method GET -CanonicalUri '/test.txt' -PayloadHash $empty -AccessKeyId AKIAIOSFODNN7EXAMPLE `
        -Headers @{ 'host' = 'examplebucket.s3.amazonaws.com'; 'range' = 'bytes=0-9'; 'x-amz-content-sha256' = $empty; 'x-amz-date' = '20130524T000000Z' } `
        -SecretAccessKey 'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY' -Region us-east-1
    Check ($a -like '*Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41') 'SigV4 S3 GET Object example'
    $p = Get-Sha256Hex ($utf8.GetBytes('Welcome to Amazon S3.'))
    $a = New-SigV4Authorization -Method PUT -CanonicalUri (ConvertTo-CanonicalUri 'test$file.text') -PayloadHash $p -AccessKeyId AKIAIOSFODNN7EXAMPLE `
        -Headers @{ 'date' = 'Fri, 24 May 2013 00:00:00 GMT'; 'host' = 'examplebucket.s3.amazonaws.com'; 'x-amz-content-sha256' = $p; 'x-amz-date' = '20130524T000000Z'; 'x-amz-storage-class' = 'REDUCED_REDUNDANCY' } `
        -SecretAccessKey 'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY' -Region us-east-1
    Check ($a -like '*Signature=98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd') 'SigV4 S3 PUT Object example (URI encoding)'

    # --- A throwaway signing key, DPAPI-protected like the real one ------------
    $cp = New-Object System.Security.Cryptography.CngKeyCreationParameters
    $cp.ExportPolicy = [System.Security.Cryptography.CngExportPolicies]::AllowPlaintextExport
    $key = [System.Security.Cryptography.CngKey]::Create([System.Security.Cryptography.CngAlgorithm]::ECDsaP256, [NullString]::Value, $cp)
    $pub = [Convert]::ToBase64String($key.Export([System.Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob))
    $keyFile = Join-Path $scratch 'test-key.dpapi'
    [System.IO.File]::WriteAllBytes($keyFile, [System.Security.Cryptography.ProtectedData]::Protect($key.Export([System.Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob), $null, 'CurrentUser'))
    $key.Dispose()

    $src = Join-Path $repo 'data\knowledge'
    $url = 'https://knowledge.example.org/'
    $n = 0
    function New-RunArgs([long] $V, [hashtable] $More = @{}) {
        $script:n++
        $h = @{ Source = $src; Bucket = 'test-bucket'; Version = $V; KeyFile = $keyFile; PublicKey = $pub; PublicUrl = $url; DryRun = $true; Stage = (Join-Path $scratch "stage$script:n") }
        foreach ($k in $More.Keys) { $h[$k] = $More[$k] }
        $h
    }

    # --- First publish, dry run, no remote: the plan and the staged set ------------
    $env:R2_ACCESS_KEY_ID = 'SENTINEL-ACCESS-KEY-ID'
    $env:R2_SECRET_ACCESS_KEY = 'SENTINEL-SECRET-ACCESS-KEY'
    $env:R2_ACCOUNT_ID = 'sentinelaccount'
    $a1 = New-RunArgs 3
    $r = Run $a1
    Check ($null -eq $r.Err) "dry run succeeds ($($r.Err))"
    Check ($r.Out -match 'Dry run: no network calls were made') 'dry run says it made no network calls'
    Check ($r.Out -notmatch 'SENTINEL' -and $r.Out -notmatch 'sentinelaccount') 'credentials never appear in the output'
    $lines = @($r.Out -split "`r?`n" | Where-Object { $_ -match '^\s*\d+\. ' })
    $shardPuts = @($lines | Where-Object { $_ -match 'PUT .*shards/[0-9a-f]{64}\.json' })
    $sigAt = [array]::FindIndex([string[]]$lines, [Predicate[string]] { param($l) $l -match 'PUT .*/index\.sig' })
    $waitAt = [array]::FindIndex([string[]]$lines, [Predicate[string]] { param($l) $l -match 'WAIT' })
    $idxAt = [array]::FindIndex([string[]]$lines, [Predicate[string]] { param($l) $l -match 'PUT .*/index\.json' })
    $lastShard = [array]::FindLastIndex([string[]]$lines, [Predicate[string]] { param($l) $l -match 'shards/' })
    Check ($shardPuts.Count -eq 10) "every shard is uploaded on a first publish ($($shardPuts.Count))"
    Check ($lastShard -ge 0 -and $lastShard -lt $sigAt -and $sigAt -lt $waitAt -and $waitAt -lt $idxAt -and $idxAt -eq $lines.Count - 2) 'order: shards, shard checks, index.sig, wait, index.json, verify'
    Check (@($lines | Where-Object { $_ -match 'shards/' -and $_ -match 'PUT' } | Where-Object { $_ -notmatch 'immutable' }).Count -eq 0) 'shards are cached as immutable'
    Check ($lines[$sigAt] -match 'max-age=60' -and $lines[$idxAt] -match 'max-age=60') 'the entry point has a short cache time'
    Check ($r.Out -match 'Published version: not read') 'a dry run without -RemoteDir does not read the remote'
    $up1 = Join-Path $a1.Stage 'upload'
    $idx1 = [System.IO.File]::ReadAllBytes((Join-Path $up1 'index.json'))
    $sig1 = [System.IO.File]::ReadAllBytes((Join-Path $up1 'index.sig'))
    Check (Test-IndexSignature $idx1 $sig1 $pub) 'the staged index.sig verifies'
    Check (-not (Test-IndexSignature $idx1 $sig1 'RUNTMSAAAACtlR2+h+Lxs2/VBcDaAxlb2XwdrwK00SnVVaSOhSWg4mByML3OhOBq4Pgty9OGnY8MXqD01gn4XHPrjPEuLJ2i')) 'the production key does not accept the test signature'
    $parsed = Read-CatalogueIndex $idx1 -RequirePaths
    Check ($parsed.version -eq 3 -and @($parsed.shards).Count -eq 10) 'the staged index is version 3 with content-addressed paths'
    Check (@(Get-ChildItem (Join-Path $up1 'shards')).Count -eq 10) 'the upload set holds every shard by its hash'
    Check (@(Get-ChildItem -Recurse -File $a1.Stage | Where-Object { (Get-Content -Raw $_.FullName) -match 'SENTINEL' }).Count -eq 0) 'no credentials in the staging folder'

    # The upload set as a bucket (what a real run would leave).
    $bucket = Join-Path $scratch 'bucket'
    Copy-Item -Recurse $up1 $bucket

    # --- Against a published version 3 ----------------------------------------------
    foreach ($v in 2, 3) {
        $r = Run (New-RunArgs $v @{ RemoteDir = $bucket })
        Check ($r.Err -match "isn't greater than the published version 3") "version $v is refused over published 3"
    }
    $r = Run (New-RunArgs 4 @{ RemoteDir = $bucket; FirstPublish = $true })
    Check ($r.Err -match 'already published') '-FirstPublish is refused when a catalogue is published'
    $a4 = New-RunArgs 4 @{ RemoteDir = $bucket }
    $r = Run $a4
    Check ($null -eq $r.Err -and $r.Out -match 'Published version: 3') "version 4 is accepted over 3 ($($r.Err))"
    Check (@($r.Out -split "`n" | Where-Object { $_ -match 'PUT .*shards/' }).Count -eq 0) 'unchanged shards are not uploaded again'
    $sig4 = [System.IO.File]::ReadAllBytes((Join-Path $a4.Stage 'upload\index.sig'))
    $idx4 = [System.IO.File]::ReadAllBytes((Join-Path $a4.Stage 'upload\index.json'))
    Check (@($utf8.GetString($sig4).Trim() -split "`n").Count -eq 2) 'the new index.sig carries two signatures'
    Check ((Test-IndexSignature $idx4 $sig4 $pub) -and (Test-IndexSignature $idx1 $sig4 $pub)) 'it verifies the new index and the still-cached old one'

    # One changed shard: only it is uploaded.
    $src2 = Join-Path $scratch 'src2'
    Copy-Item -Recurse $src $src2
    $settings = Join-Path $src2 'shards\settings.json'
    [System.IO.File]::WriteAllText($settings, ([System.IO.File]::ReadAllText($settings) -replace '"name": "Curve Optimizer"', '"name": "Curve Optimizer (v4)"'), $utf8)
    $r = Run (New-RunArgs 4 @{ RemoteDir = $bucket; Source = $src2 })
    $puts = @($r.Out -split "`n" | Where-Object { $_ -match 'PUT .*shards/' })
    Check ($null -eq $r.Err -and $puts.Count -eq 1) "only the changed shard is uploaded ($($puts.Count))"

    # Nothing published.
    $emptyBucket = Join-Path $scratch 'empty-bucket'
    $null = New-Item -ItemType Directory $emptyBucket
    $r = Run (New-RunArgs 1 @{ RemoteDir = $emptyBucket })
    Check ($r.Err -match 'FirstPublish') 'an empty bucket needs -FirstPublish'
    $r = Run (New-RunArgs 1 @{ RemoteDir = $emptyBucket; FirstPublish = $true })
    Check ($null -eq $r.Err) "-FirstPublish on an empty bucket ($($r.Err))"

    # A published catalogue that doesn't verify.
    $bad = Join-Path $scratch 'bad-bucket'
    Copy-Item -Recurse $bucket $bad
    [System.IO.File]::WriteAllText((Join-Path $bad 'index.json'), ($utf8.GetString($idx1) -replace '"version": 3', '"version": 30'), $utf8)
    $r = Run (New-RunArgs 40 @{ RemoteDir = $bad })
    Check ($r.Err -match "doesn't verify") 'a tampered published index stops publishing'
    Remove-Item (Join-Path $bad 'index.sig')
    $r = Run (New-RunArgs 40 @{ RemoteDir = $bad })
    Check ($r.Err -match 'only one of') 'a half-published entry point stops publishing'

    # Wrong key, invalid catalogue, bad addresses.
    $r = Run (New-RunArgs 5 @{ PublicKey = 'RUNTMSAAAACtlR2+h+Lxs2/VBcDaAxlb2XwdrwK00SnVVaSOhSWg4mByML3OhOBq4Pgty9OGnY8MXqD01gn4XHPrjPEuLJ2i' })
    Check ($r.Err -match "doesn't match the expected public key") 'a key that is not the expected one signs nothing'
    $src3 = Join-Path $scratch 'src3'
    Copy-Item -Recurse $src $src3
    [System.IO.File]::WriteAllText((Join-Path $src3 'shards\boards.json'), '[1, 2]', $utf8)
    $r = Run (New-RunArgs 5 @{ Source = $src3 })
    Check ($r.Err -match 'not a JSON object') 'an invalid shard is refused before anything else'
    foreach ($u in 'http://knowledge.example.org/', 'https://knowledge.example.org', 'https://pub-0123.r2.dev/', 'https://Knowledge.example.org/', 'https://knowledge.example.org/?x=1') {
        $r = Run (New-RunArgs 5 @{ PublicUrl = $u })
        Check ($null -ne $r.Err) "-PublicUrl $u is refused"
    }
    $r = Run @{ Source = $src; Version = 5; KeyFile = $keyFile; PublicKey = $pub; PublicUrl = $url; RemoteDir = $bucket; Stage = (Join-Path $scratch 'stage-x') }
    Check ($r.Err -match 'only for -DryRun') '-RemoteDir never goes with a real run'

    # --- Verify mode against the local bucket copy -----------------------------------
    $r = Run @{ Mode = 'Verify'; RemoteDir = $bucket; PublicKey = $pub }
    Check ($null -eq $r.Err -and $r.Out -match 'OK: version 3 verifies') "Verify accepts the published release ($($r.Err))"
    $r = Run @{ Mode = 'Verify'; RemoteDir = $bucket }
    Check ($r.Err -match 'signature does not verify') 'Verify with the production key rejects a test signature'
    $shard = Get-ChildItem (Join-Path $bucket 'shards') | Select-Object -First 1
    $bytes = [System.IO.File]::ReadAllBytes($shard.FullName); $bytes[10] = $bytes[10] -bxor 1
    [System.IO.File]::WriteAllBytes($shard.FullName, $bytes)
    $r = Run @{ Mode = 'Verify'; RemoteDir = $bucket; PublicKey = $pub }
    Check ($r.Err -match 'FAILED' -and $r.Err -match 'SHA-256') 'Verify reports a shard that differs from the index'
    Remove-Item $shard.FullName
    $r = Run @{ Mode = 'Verify'; RemoteDir = $bucket; PublicKey = $pub }
    Check ($r.Err -match 'missing') 'Verify reports a missing shard'

    # --- Credentials ---------------------------------------------------------------
    $threw = $false
    try { $null = Save-R2Credentials (Join-Path $repo 'r2-credentials.dpapi') 'a' 'b' 'c' } catch { $threw = $true }
    Check ($threw -and -not (Test-Path (Join-Path $repo 'r2-credentials.dpapi'))) 'credentials are never written inside the repository'
    foreach ($v in 'R2_ACCOUNT_ID', 'R2_ACCESS_KEY_ID', 'R2_SECRET_ACCESS_KEY') { [Environment]::SetEnvironmentVariable($v, $null) }
    $cf = Join-Path $scratch 'creds\r2.dpapi'
    $null = Save-R2Credentials $cf 'acct' 'id-1' 'secret-1'
    Check (-not ([System.IO.File]::ReadAllText($cf) -match 'secret-1')) 'the credential file is encrypted'
    $c = Get-R2Credentials $cf
    Check ($c.Source -eq 'credential file' -and $c.AccountId -eq 'acct' -and $c.AccessKeyId -eq 'id-1' -and $c.SecretAccessKey -eq 'secret-1') 'credentials round-trip through DPAPI'
    Check ($null -eq (Get-R2Credentials (Join-Path $scratch 'none.dpapi'))) 'no credentials: none'
    $env:R2_ACCESS_KEY_ID = 'e1'; $env:R2_SECRET_ACCESS_KEY = 'e2'
    Check ((Get-R2Credentials $cf).Source -eq 'environment') 'environment variables come first'
} finally {
    foreach ($v in $savedEnv.Keys) { [Environment]::SetEnvironmentVariable($v, $savedEnv[$v]) }
    Remove-Item -Recurse -Force $scratch -ErrorAction SilentlyContinue
}
if ($script:failed -gt 0) { Write-Output "$script:failed check(s) failed"; exit 1 }
Write-Output 'All checks passed.'
