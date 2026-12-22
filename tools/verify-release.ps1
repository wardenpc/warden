<#
.SYNOPSIS
    Checks a Warden release's installers before (or after) they are published.

.DESCRIPTION
    A release has two: Warden-Setup-<version>.exe and the fallback download
    Warden-Setup-<version>-plain.exe. Takes them from a local folder, or downloads
    them and their .sha256 files from the GitHub release, then checks for each:
      1. its SHA-256 matches the release's .sha256 file;
      2. its SHA-256 matches the hash CI printed for the build (run summary
         "SHA-256: ...", or the .sha256 inside the run's artifact), given with
         -CiSha256 or -CiSha256File (-PlainCiSha256 or -PlainCiSha256File for
         the plain one). This is the independent check: the
         release's own .sha256 only proves the two release files agree;
      3. its version info says Warden and the expected version;
      4. optionally (-Attestation), the GitHub build provenance attestation,
         with `gh attestation verify` (needs the GitHub CLI, signed in).
    It also reports the Authenticode signature status (releases are unsigned
    for now, so NotSigned is expected).

    If the plain installer isn't there, it says so and checks the other one.
    It never runs an installer. Downloads go to a new temporary folder.
    Exit code 0 when every check passes, 1 otherwise.

.EXAMPLE
    # A draft release (download the four files from the draft into one folder first):
    .\tools\verify-release.ps1 -Version 0.8.5 -Path .\Warden-Setup-0.8.5.exe -CiSha256 <hash from the run summary> -PlainCiSha256 <hash>

.EXAMPLE
    # A published release, downloaded from GitHub, plus the attestation:
    .\tools\verify-release.ps1 -Version 0.8.5 -CiSha256 <hash> -PlainCiSha256 <hash> -Attestation
#>
[CmdletBinding()]
param(
    # The release version, e.g. 0.8.5 (no leading v).
    [Parameter(Mandatory)] [ValidatePattern('^\d+\.\d+\.\d+$')] [string] $Version,
    # A local copy of Warden-Setup-<version>.exe; the plain installer is checked too
    # when it's in the same folder. Or the plain installer's own path, to check only
    # that one. Without -Path, both are downloaded from the published GitHub release.
    [string] $Path,
    # The release's .sha256 file. Default: next to -Path, or downloaded.
    [string] $Sha256File,
    # The SHA-256 from the CI run summary of the tag build.
    [string] $CiSha256,
    # Or the .sha256 file from the CI run's artifact.
    [string] $CiSha256File,
    # The same two for the plain installer.
    [string] $PlainCiSha256,
    [string] $PlainCiSha256File,
    # Also verify the build provenance attestation with the GitHub CLI.
    [switch] $Attestation,
    [string] $Repo = 'wardenpc/warden'
)

$ErrorActionPreference = 'Stop'
$name = "Warden-Setup-$Version.exe"
$plainName = "Warden-Setup-$Version-plain.exe"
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

# Every check on one installer.
function Test-Installer([string] $Name, [string] $File, [string] $HashFile, [string] $Ci, [string] $CiFile, [string] $CiParam) {
    $File = (Resolve-Path -LiteralPath $File).Path
    if ((Split-Path $File -Leaf) -ne $Name) { Note "file is named '$(Split-Path $File -Leaf)', release name is '$Name'" }
    if (-not $HashFile -and (Test-Path -LiteralPath "$File.sha256")) { $HashFile = "$File.sha256" }

    $actual = (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToUpperInvariant()
    Write-Host "$Name  SHA-256 $actual  ($((Get-Item -LiteralPath $File).Length) bytes)"

    # 1. The release's own .sha256.
    if ($HashFile) {
        $rel = Read-HashFile $HashFile $Name
        if ($rel -eq $actual) { Pass "matches the release .sha256" } else { Fail "release .sha256 says $rel" }
    } else {
        Fail "no release .sha256 (put it next to the installer, or give -Sha256File for the one in -Path)"
    }

    # 2. The hash CI computed (independent of the release files).
    if ($CiFile) { $Ci = Read-HashFile $CiFile $Name }
    if ($Ci) {
        $Ci = $Ci.Trim().ToUpperInvariant()
        if ($Ci -notmatch '^[0-9A-F]{64}$') { Fail "$CiParam is not a SHA-256: '$Ci'" }
        elseif ($Ci -eq $actual) { Pass "matches the CI build's SHA-256" }
        else { Fail "CI build's SHA-256 is $Ci" }
    } else {
        Fail "no CI hash given ($CiParam from the tag build's run summary, or ${CiParam}File from its artifact)"
    }

    # 3. Version info, as CI checks it (Inno pads strings, hence Trim()).
    $vi = (Get-Item -LiteralPath $File).VersionInfo
    $product = "$($vi.ProductName)".Trim(); $pver = "$($vi.ProductVersion)".Trim()
    if ($product -eq 'Warden' -and $pver -eq $Version) { Pass "version info: $product $pver" }
    else { Fail "version info is '$product' '$pver', expected 'Warden' '$Version'" }

    # Signature status: informational while releases are unsigned.
    $sig = Get-AuthenticodeSignature -LiteralPath $File
    if ($sig.Status -eq 'Valid') { Note "Authenticode: Valid, signer $($sig.SignerCertificate.Subject)" }
    else { Note "Authenticode: $($sig.Status) (expected NotSigned until releases are code-signed)" }

    # 4. Build provenance attestation.
    if ($Attestation) {
        $gh = Get-Command gh -ErrorAction SilentlyContinue
        if (-not $gh) {
            Fail "-Attestation needs the GitHub CLI (gh); not found"
        } else {
            & $gh.Source attestation verify $File --repo $Repo --signer-workflow "$Repo/.github/workflows/build.yml" | Out-Host
            if ($LASTEXITCODE -eq 0) { Pass "build provenance attestation verified" } else { Fail "gh attestation verify failed" }
        }
    }
}

$plain = $null
if (-not $Path) {
    $dir = Join-Path ([IO.Path]::GetTempPath()) ("warden-verify-" + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Path $dir
    $base = "https://github.com/$Repo/releases/download/v$Version"
    Write-Host "Downloading $name, $plainName and their .sha256 files from $base to $dir"
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $Path = Join-Path $dir $name
    Invoke-WebRequest -UseBasicParsing -Uri "$base/$name" -OutFile $Path
    if (-not $Sha256File) {
        $Sha256File = Join-Path $dir "$name.sha256"
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$name.sha256" -OutFile $Sha256File
    }
    # Older releases have no plain installer: only "not found" is accepted.
    $plain = Join-Path $dir $plainName
    try {
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$plainName" -OutFile $plain
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$plainName.sha256" -OutFile "$plain.sha256"
    } catch {
        if ("$([int]$_.Exception.Response.StatusCode)" -ne '404') { throw }
    }
} elseif ((Split-Path $Path -Leaf) -ne $plainName) {
    $plain = Join-Path (Split-Path (Resolve-Path -LiteralPath $Path).Path) $plainName
}

if ($plain) {
    Test-Installer $name $Path $Sha256File $CiSha256 $CiSha256File '-CiSha256'
    if (Test-Path -LiteralPath $plain) {
        Test-Installer $plainName $plain '' $PlainCiSha256 $PlainCiSha256File '-PlainCiSha256'
    } elseif ($PlainCiSha256 -or $PlainCiSha256File) {
        Fail "$plainName isn't there, but its CI hash was given"
    } else {
        Note "$plainName isn't there, so it wasn't checked"
    }
} else {
    # -Path is the plain installer itself. Its hash may come in either parameter.
    if (-not $PlainCiSha256 -and -not $PlainCiSha256File) { $PlainCiSha256 = $CiSha256; $PlainCiSha256File = $CiSha256File }
    Test-Installer $plainName $Path $Sha256File $PlainCiSha256 $PlainCiSha256File '-PlainCiSha256'
    Note "only $plainName was checked"
}

if ($failed) { Write-Host "$failed check(s) failed: do not publish or share these installers." -ForegroundColor Red; exit 1 }
Write-Host "All checks passed." -ForegroundColor Green
exit 0
