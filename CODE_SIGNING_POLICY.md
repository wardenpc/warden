# Code signing policy

> **Status:** Warden's releases are not code-signed. No signing provider has
> been chosen yet; options are still being evaluated. Until a release says it
> is signed, treat it as unsigned and check its SHA-256 (see
> [Install](README.md#install)).

This page sets out the rules any future signing will follow, so they are
public before a certificate exists.

## What gets signed

Only official Warden releases will be signed:

- `warden.exe`, the installer `Warden-Setup-<version>.exe` and the fallback
  installer `Warden-Setup-<version>-plain.exe`, and nothing else.
- Built by this repository's [GitHub Actions workflow](.github/workflows/build.yml)
  from a tagged commit (`v<version>`) on `main`, from the public source code in
  this repository. Builds made anywhere else, including on a maintainer's own
  PC, are never signed.
- Each signing request is approved by hand before anything is signed.

Every release lists the SHA-256 of its installer, so you can check that the
file you downloaded is the one that was published:

```powershell
Get-FileHash .\Warden-Setup-<version>.exe -Algorithm SHA256
```

Third-party components inside the installer (Rust libraries and fonts, listed
in [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md)) are built from source as part of
the same build; no prebuilt third-party program is signed.

## Team roles

Warden has one maintainer, who holds every role:

| Role | Who | What it means |
|---|---|---|
| Committer and reviewer | [m1splace](https://github.com/m1splace) | Writes changes, and reviews every pull request from anyone else before it is merged |
| Approver | [m1splace](https://github.com/m1splace) | Approves each signing request |

The maintainer's GitHub account uses two-factor authentication, and so will
any account used to approve signing requests.

## Privacy

Warden sends no information about you or your PC to any other system. It has
no account, no telemetry, no analytics and no crash reporting.

The connections it does make, all listed in
[the FAQ](docs/FAQ.md#does-warden-collect-data-do-i-need-an-account):

- **Only after you press Start** on Network > DNS and latency: an ICMP ping
  every half second to a public address, Cloudflare's `1.1.1.1` by default, to
  show live latency, while the Overview or DNS and latency page is open. Each
  ping is a fixed 32-byte packet with nothing about you in it. It pauses when
  you leave the page or minimise Warden. Warden remembers that it's on, also
  after a restart, until you press Stop.
- **Only when you run them**: the connection check, traceroute, DNS benchmark
  and the opt-in bufferbloat test (Cloudflare's speed test). The traceroute
  (alone or inside the connection check) also asks your normal DNS for each
  router's name (a reverse lookup).
- **Only when you press "Check for updates"** in Settings (0.9.1 and later):
  one HTTPS request to GitHub (`api.github.com`) for the public list of
  Warden's releases, carrying Warden's version number and nothing about you
  or your PC. Nothing is downloaded or installed.
- **When you switch DNS** (0.9.1 and later): up to three lookups to the
  server you chose, to check that it answers.
- **When you confirm a component store repair**: Windows itself downloads
  good copies of its files from Windows Update.
- **Links** to sources and documentation open in your browser only when you
  click them.

Releases built by this repository's GitHub Actions workflow set no online
catalogue address, so they don't download hardware catalogue updates. How
those updates work, and how to switch them off, is in
[Privacy and network](README.md#privacy-and-network).

## Reporting

To report a release file that you think breaks this policy, or a security
problem, use [private vulnerability reporting](SECURITY.md) on GitHub. Reports
are looked into, and once releases are signed, the signing provider will be
told about any confirmed misuse.
