# Warden

*A better way to optimize.*

Warden is a free, open-source Windows gaming optimizer that works from
evidence. It checks how your PC is set up, explains what it finds with
sources, and offers only changes that have a documented reason behind them.
Nothing is applied without your say, and every tweak and setting it changes
is backed up and can be reverted. The exception is apps removed in Debloat:
you reinstall those from the Microsoft Store. Warden is written in Rust and
installs with a standard setup (no portable version yet). There is no background
service or startup entry: once you quit Warden, nothing of it runs. It needs 64-bit
Windows 10 1607 or later and is tested on Windows 11.

**Status: Beta, 0.9.1.** Builds are unsigned; see [Install](#install).
What changed in each version is in [CHANGELOG.md](CHANGELOG.md).

**Download:** [GitHub Releases](https://github.com/wardenpc/warden/releases)
(check the SHA-256 first; see [Install](#install)).

![Warden's Overview page: tweaks applied, current DNS, live ping and the Competitive readiness checks](docs/screenshots/overview.png)

Every setting says what it changes, the evidence for it, what it costs and
how it is restored:

![A tweak's details: what it changes, how it works and evidence, expected benefit, trade-offs and restoration](docs/screenshots/tweak-details.png)

<details>
<summary>More screenshots</summary>

**Tweaks**: each setting with its status and what it needs.

![Tweaks and settings page](docs/screenshots/tweaks.png)

**Profiles**: apply a group of settings in one step, with every change shown first.

![Profiles page](docs/screenshots/profiles.png)

**Debloat**: for gaming-only PCs, with what stops working for each item.

![Debloat page](docs/screenshots/debloat.png)

</details>

## What it does

The sidebar groups the pages into six categories, with History and Settings
at the bottom.

- **Overview**: a summary of the PC, critical alerts, a Competitive
  Readiness score for your configuration (not an FPS prediction), and
  **Revert everything**.
- **Recommendations, Profiles and Tweaks**: a catalogue of Windows and network
  adapter settings. Each one shows its current state, a recommendation for
  this PC with reasons, and a **?** panel with what it changes, the evidence
  and sources, the trade-offs and how it's undone. Sources are collected in
  [docs/optimizations.md](docs/optimizations.md).
- **Debloat**: a short, researched list of preinstalled apps (removed for
  your account), services and policies, each offered only when it would
  change something on this PC, with what stops working and how to get it
  back. Meant for gaming-only PCs. Warden can restore the services and
  policies, but not a removed app: you reinstall it from the Microsoft Store
  (the link is in the item's details), and a few apps Microsoft has retired
  can't be reinstalled. Warden says so before you confirm.
- **Diagnostics**: one list of everything Warden checked (hardware, drivers,
  Windows health, event logs, network), with severity, evidence and what you
  can do. A few findings offer a correction that puts Windows' default back.
- **Investigation and System monitoring**: system-wide counters recorded while
  you play, and live CPU, memory, disk and network graphs.
- **Benchmarks and reports**: import PresentMon (1.x and 2.x) and CapFrameX
  CSV exports, compare runs, and do a guided before-and-after test of a
  change. Warden doesn't capture frames itself.
- **Network**: DNS benchmark and latency monitor, connection diagnostics
  (traceroute, router versus internet check, opt-in bufferbloat test) and a
  read-only view of adapter settings.
- **Gaming configuration and Per-game settings**: a read-only audit of
  fullscreen and windowed-game settings, VRR and GPU preference; per-game CPU
  priority through Windows' own per-app setting.
- **Display and Resolution and refresh rate**: monitor details and checks,
  and mode changes with a 15-second confirm-or-revert countdown.
- **Hardware, Driver health, Windows health, Startup apps**: hardware
  identification (each value marked Exact, Inferred or Unknown), driver
  health, Windows' own repair tools after a check finds damage, and startup
  apps switched the way Task Manager does it.
- **BIOS guide**: advice only. It explains settings worth checking in your
  firmware, with menu paths where vendor documentation gives them. Warden
  never reads or writes BIOS or firmware settings.
- **History**: every change with its original and new value; restore one
  setting or all. Removed apps, Windows repairs and display modes you kept
  can't be restored there.
- **Settings**: eight themes, accent colours, glass effects, Performance Mode
  (no animation or effects), close to tray, Hardware knowledge updates, and a
  **Check for updates** button.

## What it doesn't do

- No background service and no drivers.
- No access to games: it never lists, opens, reads, writes, injects into or
  hooks a game process.
- No automatic changes. You choose every change, and every setting can be put
  back. Apps removed in Debloat have to be reinstalled.
- No telemetry, no account, no ads.
- Never touches BIOS or firmware.
- No FPS or ping promises. Tweaks mostly help consistency, if at all. Use the
  before-and-after test in Benchmarks to see what a change does on your PC.

## Privacy and network

Warden sends nothing about you or your PC anywhere. It connects to the
internet only for the live ping once you start it, when you use a network
tool or a button that needs it, and for one optional check:

- **Live ping**: off until you press Start on DNS and latency (0.9.0 and
  later; Warden remembers your choice). While on, and while the Overview or
  DNS and latency page is open, an ICMP ping every half second to a public
  address, Cloudflare `1.1.1.1` by default (Google, Quad9 or your own
  target). Each ping is a fixed 32-byte packet with nothing about you in it. It pauses when you leave
  those pages or minimise Warden, and Stop turns it off again.
- **Connection check and traceroute**: ICMP pings to the same public address.
  The connection check also pings your router and your provider's first router,
  runs a short traceroute, and sends ten pings to Cloudflare over IPv6. The
  traceroute (alone or inside the connection check) also asks your normal DNS
  for each router's name (a reverse lookup).
- **DNS benchmark**: DNS lookups of common domains against public resolvers
  (Cloudflare, Google, Quad9, OpenDNS, AdGuard and others) and your current
  one.
- **DNS switch**: up to three lookups of the same domains, sent to the server
  you chose, to see whether it answers.
- **Check for updates** in Settings: one request to GitHub when you press the
  button, to read the newest version number. It downloads nothing.
- **Repair the component store** on Windows health: Windows itself may
  download replacement files from Windows Update.
- **Bufferbloat test** (opt-in): downloads and uploads test data to
  Cloudflare's speed test (`speed.cloudflare.com`) with Windows' own
  `curl.exe`, capped at 500 MB down and 150 MB up per phase.
- **Hardware knowledge updates**: at most once a day, Warden can fetch a newer
  signed catalogue of BIOS and hardware facts over HTTPS. Requests name fixed
  files only and include nothing about the PC. This only happens in builds
  compiled with a catalogue address; otherwise it's off. It can be switched
  off in Settings > Hardware knowledge.

Links in the app (sources, documentation) open in your browser only when you
click them.

## Install

1. Download `Warden-Setup-<version>.exe` from
   [GitHub Releases](https://github.com/wardenpc/warden/releases). If your
   antivirus blocks it, use the fallback on the same release,
   `Warden-Setup-<version>-plain.exe`: the same Warden in the standard
   installer, without Warden's own setup window
   ([why](docs/FAQ.md#why-do-some-antivirus-tools-flag-the-installer)).
2. Check the file against the SHA-256 listed on the release:

   ```powershell
   Get-FileHash .\Warden-Setup-0.9.1.exe -Algorithm SHA256
   ```

3. The builds aren't code-signed, so Windows SmartScreen warns about them.
   Only if the hash matches, choose **More info > Run anyway**. No signing
   provider has been chosen yet; the
   [Code signing policy](CODE_SIGNING_POLICY.md) says what will be signed and
   how.
4. Consider making a System Restore point first. Warden can create one before
   applying a profile.

Warden will never ask you to turn off your antivirus or SmartScreen, to add
Warden as an antivirus exclusion, or to open a password-protected ZIP. If
something claiming to be Warden asks for any of these, it isn't Warden. If your
antivirus flags Warden, see the [FAQ](docs/FAQ.md#windows-or-my-antivirus-warns-about-warden-is-it-safe).

The installer asks for administrator approval once. Warden itself always
runs as you: when a change needs administrator rights, Windows asks, and a
small Warden helper makes the changes you confirm. It closes with Warden,
after 5 minutes without work, or after 30 minutes at most (a change or repair
that is still running finishes first).

## Undo and uninstall

Original values are saved before anything changes. Switch a tweak back on its
page, use **Restore** in History, or **Revert everything** on Overview. Apps removed in
Debloat are the exception: Warden records the removal in History, but you
reinstall the app from the Microsoft Store.

Settings an older Warden (0.3 to 0.6) changed are never undone on their own.
They wait for your choice in **History > Restore older settings**.
**Revert everything** undoes them too, but only where a setting is still the
way the older Warden left it.

Before uninstalling, use **Revert everything**. If changes are still in
effect, the uninstaller offers to undo them all first. For settings an older
Warden changed, that covers the ones for your account; ones for the whole PC
stay as they are. If you keep them, they stay as they are and you can change
them back in Windows yourself. It then asks whether to delete Warden's saved
data (`%LOCALAPPDATA%\Warden` and `%ProgramData%\Warden`). Keep it if you kept any
changes: the backups there are what lets a reinstalled Warden undo them.

A silent uninstall (`unins000.exe /VERYSILENT /SUPPRESSMSGBOXES` or
`/SILENT`, as deployment tools run it) asks nothing and undoes nothing. Any
changes still in effect stay in effect, and Warden's data, including the
backups, is kept. The uninstall log says so. When Warden knows changes are in
effect, a file named
`Warden was uninstalled - changes still in effect.txt` in
`%LOCALAPPDATA%\Warden` explains how to put them back: install Warden again
and choose **Revert everything** on Overview. If Warden is open, a silent
uninstall stops with exit code 1 and removes nothing; close Warden and run it
again.

## Anti-cheat

Warden only changes Windows' own settings (registry values, power plans, DNS,
startup approval, display modes, per-app options Windows applies itself). A
few of the registry values aren't documented by Microsoft; their details say
what the evidence is. Warden never changes game files (it reads the start of
the .exe you pick for a CPU priority, to check that it's 64-bit) and doesn't
touch game memory or anti-cheat software, and
frame-time data comes only from files you record with other tools. That keeps
the risk low, but no tool can guarantee that every anti-cheat will be happy
with every setting. If a game or its anti-cheat objects to something, revert
it.

## Building from source

You need:

- Rust with the GNU toolchain via [rustup](https://rustup.rs). `rust-toolchain.toml`
  pins the exact version (for example `1.100.1-x86_64-pc-windows-gnu`) and
  selects it inside this folder whatever your default is; rustup installs it
  if it's missing. The build scripts run plain `cargo build`
  and rely on that file.
- MinGW-w64 for `dlltool` and `windres`, for example WinLibs:
  `winget install BrechtSanders.WinLibs.POSIX.MSVCRT`, with its `mingw64\bin`
  folder on `PATH`. If `dlltool` isn't on `PATH`, copy
  `.cargo/config.toml.example` to `.cargo/config.toml` and set the path there.
- For the installer: Inno Setup 6.7.3 or later
  (`winget install JRSoftware.InnoSetup`) and Windows PowerShell 5.1.

```powershell
cargo test
cargo build --release          # target\release\warden.exe
powershell -ExecutionPolicy Bypass -File installer\build-setup.ps1
                               # dist\Warden-Setup-<version>.exe
```

`installer\build-installer.ps1` builds only the plain Inno installer, under
the same file name, so run one script or the other.

Optional:

- `WARDEN_CATALOGUE_URL` (set at build time, an `https://` address ending in
  `/`) turns on Hardware knowledge updates from that address. Without it,
  online updates are off and the built-in catalogue is used.
- `--features test-instance` builds a test version that, with
  `WARDEN_TEST_INSTANCE` set and a scratch `LOCALAPPDATA`, runs beside an
  installed Warden with its own data. Never use it for release builds.

## Contributing

Bug reports and pull requests are welcome; see
[CONTRIBUTING.md](CONTRIBUTING.md). Every new tweak needs a cited source and
must be reversible.

## Security

Please report vulnerabilities privately; see [SECURITY.md](SECURITY.md).
The security model is described in
[docs/security-model.md](docs/security-model.md) and
[docs/admin-helper.md](docs/admin-helper.md).

## Support the project

Warden is free and will stay free: no ads, no telemetry, no paid tier. If it's
useful to you, you can support my work on
[Ko-fi](https://ko-fi.com/m1splace).

## Community

Join the Discord: https://discord.gg/EUmgKWxW5P

## How it's made

I build Warden on my own. The ideas and decisions are mine: I got tired of
optimizers that make changes you can't undo and don't explain what they do or
what they cost. I use AI coding tools to help write the code and gather
research, but I check the sources, add my own research and testing, and decide
what goes in. The app itself has no AI features and sends nothing to AI
services.

## License

Warden is licensed under the GNU General Public License v3.0 or later; see
[LICENSE](LICENSE). The Warden name, logo and icon are not covered by that
licence; see [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md), which also lists
third-party licences.

Warden is not affiliated with Blizzard Entertainment or any anti-cheat maker.
