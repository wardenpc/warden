# Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io/),
certificate by [SignPath Foundation](https://signpath.org/).

> **Status:** Warden is applying to SignPath Foundation. Until a release says
> it is signed, releases are unsigned (see [Install](README.md#install)).

## What gets signed

Only official Warden releases are signed:

- `warden.exe` and the installer `Warden-Setup-<version>.exe`, and nothing
  else.
- Built by this repository's [GitHub Actions workflow](.github/workflows/build.yml)
  from a tagged commit (`v<version>`) on `main`, from the public source code in
  this repository. Builds made anywhere else, including on a maintainer's own
  PC, are never signed.
- Each signing request is approved by hand before anything is signed.

Every release lists the SHA-256 of its installer, so you can check that the
file you downloaded is the one that was published:

```powershell
Get-FileHash .\Warden-Setup-<version>.exe
```

Third-party components inside the installer (Rust libraries and fonts, listed
in [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md)) are built from source as part of
the same build; no prebuilt third-party program is signed.

## Team roles

Warden has one maintainer, who holds all three roles:

| Role | Who | What it means |
|---|---|---|
| Committer and reviewer | [m1splace](https://github.com/m1splace) | Writes changes, and reviews every pull request from anyone else before it is merged |
| Approver | [m1splace](https://github.com/m1splace) | Approves each signing request |

The maintainer's GitHub account uses two-factor authentication, and so will
the SignPath account used to approve signing requests.

## Privacy

Warden sends no information about you or your PC to any other system. It has
no account, no telemetry, no analytics and no crash reporting.

The connections it does make, all listed in
[Privacy and network](README.md#privacy-and-network):

- **While the Overview or DNS and latency page is open** (Overview is the page
  Warden opens on): an ICMP ping every half second to a public address,
  Cloudflare's `1.1.1.1` by default, to show live latency. Each ping is an
  empty 32-byte packet. It pauses when you leave the page or minimise Warden,
  and the Stop button keeps it off.
- **Only when you run them**: the connection check, traceroute, DNS benchmark
  and the opt-in bufferbloat test (Cloudflare's speed test).
- **Links** to sources and documentation open in your browser only when you
  click them.

Signed builds have no online catalogue address, so they never download
hardware catalogue updates.

## Reporting

To report a signed file that you think breaks this policy, or a security
problem, use [private vulnerability reporting](SECURITY.md) on GitHub. Reports
are looked into, and SignPath Foundation is told about any confirmed misuse.
