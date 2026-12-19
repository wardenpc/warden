<#
.SYNOPSIS
    Checks a Warden release installer before (or after) it is published.

.DESCRIPTION
    Takes the installer from a local path, or downloads it and its .sha256 from
    the GitHub release, then checks:
      1. its SHA-256 matches the release's .sha256 file;
      2. its SHA-256 matches the hash CI printed for the build (run summary
         "SHA-256: ...", or the .sha256 inside the run's artifact), given with
         -CiSha256 or -CiSha256File. This is the independent check: the
         release's own .sha256 only proves the two release files agree;
      3. its version info says Warden and the expected version;
      4. optionally (-Attestation), the GitHub build provenance attestation,
         with `gh attestation verify` (needs the GitHub CLI, signed in).
    It also reports the Authenticode signature status (releases are unsigned
    for now, so NotSigned is expected).

    It never runs the installer. Downloads go to a new temporary folder.
    Exit code 0 when every check passes, 1 otherwise.

.EXAMPLE
    # A draft release (download the two files from the draft by hand first):
    .\tools\verify-release.ps1 -Version 0.8.5 -Path .\Warden-Setup-0.8.5.exe -CiSha256 <hash from the run summary>

.EXAMPLE
    # A published release, downloaded from GitHub, plus the attestation:
    .\tools\verify-release.ps1 -Version 0.8.5 -CiSha256 <hash> -Attestation
#>
[CmdletBinding()]
param(
    # The release version, e.g. 0.8.5 (no leading v).
    [Parameter(Mandatory)] [ValidatePattern('^\d+\.\d+\.\d+$')] [string] $Version,
    # A local copy of Warden-Setup-<version>.exe. Without it, the installer is
    # downloaded from the published GitHub release.
    [string] $Path,
    # The release's .sha256 file. Default: next to -Path, or downloaded.
    [string] $Sha256File,
    # The SHA-256 from the CI run summary of the tag build.
    [string] $CiSha256,
    # Or the .sha256 file from the CI run's artifact.
    [string] $CiSha256File,
    # Also verify the build provenance attestation with the GitHub CLI.
    [switch] $Attestation,
    [string] $Repo = 'wardenpc/warden'
)

$ErrorActionPreference = 'Stop'
$name = "Warden-Setup-$Version.exe"
$failed = 0
function Pass([string] $m) { Write-Host "PASS  $m" -ForegroundColor Green }
function Fail([string] $m) { Write-Host "FAIL  $m" -ForegroundColor Red; $script:failed++ }
function Note([string] $m) { Write-Host "NOTE  $m" -ForegroundColor Yellow }

# First field of a "<hash>  <file>" line, normalised to upper case.
function Read-HashFile([string] $File, [string] $ExpectName) {
    $line = (Get-Content -LiteralPath $File -TotalCount 1).Trim()
    $parts = $line -split '\s+', 2
    if ($parts[0] -notmatch '^[0-9A-Fa-f]{64}$') { throw "$File does not start with a SHA-256: '$line'" }
    if ($parts.Count -gt 1 -and $parts[1].TrimStart('*') -ne $ExpectName) {
        Note "$File names '$($parts[1])', expected '$ExpectName'"
    }
    $parts[0].ToUpperInvariant()
}

if (-not $Path) {
    $dir = Join-Path ([IO.Path]::GetTempPath()) ("warden-verify-" + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Path $dir
    $base = "https://github.com/$Repo/releases/download/v$Version"
    Write-Host "Downloading $name and its .sha256 from $base to $dir"
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $Path = Join-Path $dir $name
    Invoke-WebRequest -UseBasicParsing -Uri "$base/$name" -OutFile $Path
    if (-not $Sha256File) {
        $Sha256File = Join-Path $dir "$name.sha256"
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$name.sha256" -OutFile $Sha256File
    }
}
$Path = (Resolve-Path -LiteralPath $Path).Path
if ((Split-Path $Path -Leaf) -ne $name) { Note "file is named '$(Split-Path $Path -Leaf)', release name is '$name'" }
if (-not $Sha256File -and (Test-Path -LiteralPath "$Path.sha256")) { $Sha256File = "$Path.sha256" }

$actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToUpperInvariant()
Write-Host "$name  SHA-256 $actual  ($((Get-Item -LiteralPath $Path).Length) bytes)"

# 1. The release's own .sha256.
if ($Sha256File) {
    $rel = Read-HashFile $Sha256File $name
    if ($rel -eq $actual) { Pass "matches the release .sha256" } else { Fail "release .sha256 says $rel" }
} else {
    Fail "no release .sha256 (give -Sha256File, or put it next to the installer)"
}

# 2. The hash CI computed (independent of the release files).
if ($CiSha256File) { $CiSha256 = Read-HashFile $CiSha256File $name }
if ($CiSha256) {
    $ci = $CiSha256.Trim().ToUpperInvariant()
    if ($ci -notmatch '^[0-9A-F]{64}$') { Fail "-CiSha256 is not a SHA-256: '$CiSha256'" }
    elseif ($ci -eq $actual) { Pass "matches the CI build's SHA-256" }
    else { Fail "CI build's SHA-256 is $ci" }
} else {
    Fail "no CI hash given (-CiSha256 from the tag build's run summary, or -CiSha256File from its artifact)"
}

# 3. Version info, as CI checks it (Inno pads strings, hence Trim()).
$vi = (Get-Item -LiteralPath $Path).VersionInfo
$product = "$($vi.ProductName)".Trim(); $pver = "$($vi.ProductVersion)".Trim()
if ($product -eq 'Warden' -and $pver -eq $Version) { Pass "version info: $product $pver" }
else { Fail "version info is '$product' '$pver', expected 'Warden' '$Version'" }

# Signature status: informational while releases are unsigned.
$sig = Get-AuthenticodeSignature -LiteralPath $Path
if ($sig.Status -eq 'Valid') { Note "Authenticode: Valid, signer $($sig.SignerCertificate.Subject)" }
else { Note "Authenticode: $($sig.Status) (expected NotSigned until releases are code-signed)" }

# 4. Build provenance attestation.
if ($Attestation) {
    $gh = Get-Command gh -ErrorAction SilentlyContinue
    if (-not $gh) {
        Fail "-Attestation needs the GitHub CLI (gh); not found"
    } else {
        & $gh.Source attestation verify $Path --repo $Repo --signer-workflow "$Repo/.github/workflows/build.yml"
        if ($LASTEXITCODE -eq 0) { Pass "build provenance attestation verified" } else { Fail "gh attestation verify failed" }
    }
}

if ($failed) { Write-Host "$failed check(s) failed: do not publish or share this installer." -ForegroundColor Red; exit 1 }
Write-Host "All checks passed." -ForegroundColor Green
exit 0
