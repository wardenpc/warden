# Security scanning and release verification

Every CI run (`.github/workflows/build.yml`) runs two scans next to the
build. A finding fails the run, and on a version tag it also stops the draft
release from being created.

## Dependency scan (cargo-audit)

The `audit` job installs a pinned cargo-audit (`cargo install --locked
--version ...`) and runs two checks on both `Cargo.lock` and `setup/Cargo.lock`
against the RustSec advisory database:

1. **The Windows build graph, no exceptions** (`tools/audit-windows-graph.sh`).
   cargo-audit alone checks every package in the lockfile, including ones only
   built on Linux or macOS, and its `--target-os`/`--target-arch` flags filter
   by an advisory's own OS field, not by the dependency graph. The script asks
   Cargo for exactly what `x86_64-pc-windows-gnu` compiles (normal and build
   dependencies), audits that subset, and fails on any vulnerability in it.
2. **The full lockfile, all platforms** (`tools/audit-full-lockfile.sh`), with
   the one approved exception below.

- **Vulnerabilities fail the run.** Fix by updating the crate (`cargo update
  -p <crate>`), or replacing it. Don't ignore a vulnerability advisory
  without the maintainer's decision, written into this file with the reason.
- **Warnings don't fail it** (unmaintained, yanked, unsound): they are shown
  in the log to review. Known and accepted: `RUSTSEC-2026-0192`, ttf-parser
  is unmaintained (no fixed version; it comes in through egui's font
  stack). The screen-reader support adds `RUSTSEC-2024-0436` (paste, a
  build-time macro used by accesskit_windows; not in the exe) and, on the
  Linux-only path, `RUSTSEC-2026-0370/0371/0372` (zvariant, zbus_names,
  zvariant_derive).

### Current exception (maintainer-approved 2026-12-17)

| | |
|---|---|
| Advisories | RUSTSEC-2026-0194, RUSTSEC-2026-0195 (quick-xml, fixed in 0.41.0) |
| Scope | quick-xml **0.30.0** in the main `Cargo.lock` only |
| Path | zbus_xml 4.0.0 ← zbus-lockstep ← atspi-common ← accesskit_atspi_common ← accesskit_unix (Linux screen-reader backend) ← accesskit_winit ← egui-winit 0.31.1 ← eframe 0.31.1 |
| Why | Windows never compiles it (absent from the Windows build graph and from warden.exe); no compatible patched version exists for eframe 0.31 |
| Review | by 2027-06-30, and at every eframe upgrade |

It lives in `tools/audit-full-lockfile.sh` and applies only while all of
these hold; otherwise the run fails and says why:
- today is on or before the review date;
- quick-xml 0.30.0 is the only unpatched quick-xml version in the lockfile;
- quick-xml 0.30.0 is absent from the Windows build graph;
- it still comes only through accesskit_unix, with zbus_xml as its only
  direct dependent.

When quick-xml 0.30.0 leaves the lockfile the script fails until the
exception is deleted from it and from this table. The Windows build graph
check (1) never had an exception and still passes without it.

Run both locally from the repository root:
`bash tools/audit-windows-graph.sh . && bash tools/audit-windows-graph.sh setup`
and `bash tools/audit-full-lockfile.sh . && bash tools/audit-full-lockfile.sh setup`.
## Secret scan (gitleaks)

The `secret-scan` job downloads a pinned gitleaks release, checks its SHA-256
against the value in the workflow, and scans:

1. every commit in the repository (all branches and tags, full history), and
2. the checked-out files.

It uses gitleaks' default rules plus `.gitleaks.toml`. The log shows the
file, line, commit and rule of a finding, with the secret itself redacted.
The gitleaks command-line tool is free and needs no licence key or token
(unlike `gitleaks-action` for organisations), so the job uses no secrets.

To update gitleaks: change `GITLEAKS_VERSION` and `GITLEAKS_SHA256` together,
taking the hash for `gitleaks_<version>_linux_x64.tar.gz` from that release's
`checksums.txt`.

### If the scan finds something

1. **Assume it is real until shown otherwise.** If it is a real credential
   (a token, key, password or webhook URL), revoke or rotate it at the
   service *first*, then remove it from the code. Removing it from the code
   alone is not enough: it stays in history, and history is public. Never
   allowlist a real credential, even a revoked one; tell the maintainer, who
   decides whether history needs rewriting.
2. **If it is not a secret** (a published test vector, a placeholder, an
   example value from documentation), add an exception.

### Adding an exception

Exceptions go in `.gitleaks.toml` as an `[[allowlists]]` entry:

```toml
# What the value is, where it comes from, and why it is not a secret.
[[allowlists]]
description = "Short reason, e.g. AWS documented example key in SigV4 tests"
condition = "AND"           # path AND value must both match
paths = ['''(^|/)path/to/file\.ext$''']
regexes = ['''the-exact-value''']
```

Rules for an exception:

- **Narrow**: the exact value and the file it is in (`condition = "AND"`),
  never a whole folder, file type or rule, unless the maintainer agrees.
- **Explained**: a comment and `description` saying what the value is and
  why it is safe.
- **Approved by the maintainer** before it is merged; the reason goes
  in the commit message too.
- **Reviewed again** when the file it covers is removed: delete the entry.

## Release verification

On a version tag, CI builds the installer, checks its version info, prints
its SHA-256 in the run summary (`SHA-256: ...`) and keeps it with its
`.sha256` as the run's artifact. It does the same for the fallback download,
the plain Inno installer `Warden-Setup-<version>-plain.exe` (its own artifact
and summary line). The `attest` job then makes a build provenance attestation
for both installers, and `draft-release` creates the draft with the same four
files. `verify-release.ps1` checks both installers when both are there.

Before clicking Publish, and again after, check the release files:

```powershell
# Draft: download both installers and their .sha256 files from the draft into
# one folder first (drafts can't be downloaded without signing in).
.\tools\verify-release.ps1 -Version 0.8.5 -Path .\Warden-Setup-0.8.5.exe -CiSha256 <SHA-256 from the tag run's summary> -PlainCiSha256 <the plain installer's, same place>

# Published: the script downloads the files to a new temporary folder.
.\tools\verify-release.ps1 -Version 0.8.5 -CiSha256 <SHA-256 from the tag run's summary> -PlainCiSha256 <the plain installer's> -Attestation
```

The script never runs an installer. It checks that each installer matches its
release `.sha256`, matches the hash CI printed (the independent check:
`-CiSha256`, or `-CiSha256File` with the `.sha256` from the run's artifact, and
`-PlainCiSha256` or `-PlainCiSha256File` for the plain installer),
and has Warden version info for that version. It also shows the signature
status (NotSigned is expected while releases are unsigned). Any failure:
don't publish or share the installers.

### Checking the build provenance attestation

Anyone with the GitHub CLI can check that an installer was built by this
repository's workflow from a tagged commit:

```powershell
gh attestation verify .\Warden-Setup-0.8.5.exe --repo wardenpc/warden --signer-workflow wardenpc/warden/.github/workflows/build.yml
```

`-Attestation` on `verify-release.ps1` runs the same command. Attestations of
a public repository are public (they are recorded in Sigstore's public
transparency log) from the moment the tag build makes them, even while the
release is still a draft.

## Exploit mitigations (ASLR, DEP)

`tools/check-pe-mitigations.ps1` runs in the Build workflow after the installer is built and fails the run if
`warden.exe` or the setup exe lacks high-entropy ASLR, dynamic base or DEP (NX) in its PE header. Rust's GNU
toolchain sets all three today; the check stops a toolchain or linker change from dropping them silently.
Control Flow Guard and CET shadow stacks aren't checked: Rust supports CFG only on the MSVC toolchain, so the
GNU build can't have it (a known gap). This is separate from the Windows-wide Control Flow Guard setting some
anti-cheats require, which concerns Windows, not Warden's own binaries.

## CodeQL and Dependabot

`.github/workflows/codeql.yml` runs GitHub CodeQL on the Rust code (no build needed) on pushes to main, pull
requests and weekly. Findings appear under Security > Code scanning once code scanning is on for the
repository. `.github/dependabot.yml` asks for weekly update pull requests for the pinned GitHub Actions and
both Cargo lockfiles; nothing merges without the Build checks and the owner's review.

## Software bill of materials (SBOM)

The audit job builds a CycloneDX 1.5 JSON SBOM for `warden.exe` and for the setup exe with
`cargo-cyclonedx` (pinned version, installed with `--locked`), for the Windows GNU target, so it
lists exactly the crates compiled into the published programs (about 150 for `warden.exe`), with
versions and licences. The files are uploaded as the `sbom` artifact of each run. They are not
attached to releases: publishing them with a release is a separate decision.

