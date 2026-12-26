# FAQ

Short answers to the questions people ask most. If yours isn't here, see
[SUPPORT.md](../SUPPORT.md).

## Windows or my antivirus warns about Warden. Is it safe?

Warden's builds aren't code-signed yet, so Windows SmartScreen shows
"Windows protected your PC" for a new download, and some antivirus products
are more suspicious of unsigned programs. A warning doesn't mean the file is
harmful, and the absence of one doesn't prove it's safe. Check the file
instead:

1. Download only from
   [GitHub Releases](https://github.com/wardenpc/warden/releases). That is the
   only place Warden is published. The download is a setup program,
   `Warden-Setup-<version>.exe`. Each release also has a fallback,
   `Warden-Setup-<version>-plain.exe` (see below).
2. Compare its SHA-256 with the one listed on the release:

   ```powershell
   Get-FileHash .\Warden-Setup-0.9.1.exe -Algorithm SHA256
   ```

3. Only if the two match, choose **More info > Run anyway**.

Warden will never ask you to turn off your antivirus or SmartScreen, or to
add Warden as an exclusion in your antivirus, and is never shipped as a
password-protected ZIP. Fake "FPS booster" malware uses exactly those tricks.
If a download or a guide asks for any of them, it isn't Warden.

If your antivirus quarantines or deletes Warden, leave it in quarantine and
don't add an exclusion. Check that the file came from
[GitHub Releases](https://github.com/wardenpc/warden/releases) and that its
SHA-256 matches the release, then report it to your antivirus vendor as a false
positive. Use Warden again only once your antivirus no longer flags it.

The source code is public, so anyone can read what it does. The
[Code signing policy](../CODE_SIGNING_POLICY.md) explains what will be signed
once a signing provider is in place.

### Why do some antivirus tools flag the installer?

We scan every release on VirusTotal before it's published, and link the
results in its release notes. The pattern so far: `warden.exe`, the program
itself, isn't flagged (0.9.0: 0 of 68 engines), while the installers are
flagged by a few engines. Those labels (for example Unsafe, Malicious,
BehavesLike.ObfuscatedPoly, or Microsoft's names ending in `!ml`) are
machine-learning guesses, not names of known malware, and they change from one
scan to the next. A release isn't published while Microsoft Defender flags it.

Why the installers: they're unsigned programs that carry a compressed copy of
Warden inside them, and malware uses the same shape. The setup program carries
the standard installer inside it, which adds one more layer of that shape. In
VirusTotal's sandboxes neither made network connections or changed anything
outside its own temporary folder.

**The fallback download.** `Warden-Setup-<version>-plain.exe` is that standard
Inno Setup installer on its own: the same Warden, install folder and
uninstaller, without Warden's own setup window. Microsoft
Defender has flagged each of the two at times, and not always both: before
0.9.1 only the setup program, with 0.9.1 only this installer. Use it only if
your antivirus blocks the setup program, check its SHA-256 against the release
the same way, and still never add an exclusion.

What will fix it: code signing, which Warden doesn't have yet, and reporting
each false positive to the vendor. Until then, check the file's SHA-256 as
shown above.

### Windows says Smart App Control blocked Warden

Smart App Control (Windows Security > App & browser control) only lets apps
run that Microsoft's cloud service recognises or that are signed with a
trusted certificate. Warden isn't signed yet, so on a PC where Smart App
Control is on (enforcing), Windows blocks it and offers no "run anyway". Turning
Smart App Control off lowers your PC's protection, so Warden doesn't ask you to.
Until Warden is signed, it can't run on those PCs
([Microsoft: Smart App Control](https://learn.microsoft.com/windows/apps/develop/smart-app-control/overview)).

## Can Warden get me banned?

Warden only changes Windows' own settings: registry values, power plans,
network adapter settings, DNS, startup approval, display modes, and per-app
options that Windows applies itself. Debloat can also remove preinstalled
apps. A few of the registry values aren't documented by Microsoft; Warden's
[evidence review](optimizations.md) says which.

Warden never lists, opens, reads, writes, injects into or hooks a game
process, installs no driver and no background service, and never changes game
files or touches anti-cheat software. When you pick a game for CPU
priority, it reads the start of that .exe file to check that it is 64-bit.
Frame-time data comes only from files you record with other tools.

That keeps the risk low, but no tool can promise that every anti-cheat will
accept every Windows setting, and Warden doesn't. Some anti-cheat software
needs certain Windows security features on; for example, Riot Vanguard can
refuse to start games when it can't confirm Memory Integrity is running, and
Warden's Memory Integrity card in Diagnostics says so when it's off. Warden
never turns Memory Integrity off. If a game or its anti-cheat objects to something, revert
that change (see [recovery.md](recovery.md)).

## Is this the same Warden as Blizzard's anti-cheat?

No. This Warden is an independent, open-source Windows optimizer and isn't
affiliated with Blizzard Entertainment or any anti-cheat maker.

## Does Warden collect data? Do I need an account?

No account, no telemetry, no ads. Warden sends nothing about you or your PC
anywhere. Crash notes and the system report stay on your PC until you choose
to paste them somewhere.

These are all the connections Warden makes, and when. Each one is
started by you except the last:

| What | When | Where it connects |
| --- | --- | --- |
| Check for updates | Only when you press **Check for updates** in Settings (0.9.1 and later) | One HTTPS request to GitHub (`api.github.com`) for the public list of Warden's releases. It carries Warden's version number and nothing about you or your PC. Nothing is downloaded: a new version is something you get yourself from the releases page |
| Live ping | Only after you press **Start** on Network > DNS and latency (0.9.0 and later), again at later launches until you press **Stop**, and only while the Overview or DNS and latency page is open and Warden isn't minimised | One ICMP echo (a fixed 32-byte packet with nothing about you in it) every half second to `1.1.1.1` (Cloudflare) by default, or Google, Quad9 or a target you type |
| Connection check | When you run it on Network > Connection diagnostics | ICMP echoes to your router and the public target; from 0.9.0 also a short traceroute to find your ISP's first router, echoes to it once a second, and ten echoes to Cloudflare's IPv6 address `2606:4700:4700::1111` |
| Traceroute | When you run it | ICMP echoes with increasing hop limits to the target you pick (Cloudflare, Google, Quad9 or your own) |
| DNS benchmark | When you run it | DNS lookups of common domains (google.com, youtube.com, cloudflare.com, microsoft.com, amazon.com) and of random names, sent to public resolvers (Cloudflare, Google, Quad9, OpenDNS, AdGuard and others) and to your current one |
| DNS switch | When you switch DNS in Warden | Up to three lookups of the same common domains, sent to the server you chose, to see whether it answers |
| Bufferbloat test | When you run it, after it explains what it does | Pings to the latency target, plus downloads and uploads to `speed.cloudflare.com` with Windows' own `curl.exe`, capped at 500 MB down and 150 MB up per phase |
| Repair the component store | When you confirm it on System > Windows health, and only after a check found damage | Windows itself downloads good copies of its files from Windows Update |
| Hardware knowledge updates | Never in the builds on GitHub Releases | Only builds compiled with a catalogue address check for updates (at most once a day, at startup): HTTPS requests for fixed file names of a signed catalogue of BIOS and hardware facts, with nothing about the PC in them, and it can be turned off in Settings > Hardware knowledge. The published builds have no address, so they make no such requests. |

If you type a host name instead of an address as a ping or traceroute target,
Windows looks it up through your normal DNS first. The traceroute (on its own
or inside the connection check) also asks your normal DNS for the name of each
router on the way (a reverse lookup), to show your ISP's name.

Links in the app (sources, documentation) open in your browser only when you
click them. Warden never checks for new versions of itself on its own: press
**Check for updates** in Settings (0.9.1 and later), or watch the GitHub
releases or the Discord.

## Is it really free?

Yes. Warden is free and open source under the GPL-3.0 (or later). There is no
paid tier, no ads and no bundled software. If you want to support the work,
there's a [Ko-fi](https://ko-fi.com/m1splace), and that's optional.

## Why is there no portable version?

Not yet, for safety reasons. The installer sets up a protected folder,
`%ProgramData%\Warden`, where Warden keeps the backups of machine-wide
changes. Only Windows and administrators can change that folder, so another
program on your PC can't tamper with the values Warden would write back when
you revert. A portable copy would have no such folder. See
[security-model.md](security-model.md) for the details.

## Will Warden raise my FPS or lower my ping?

Warden makes no FPS or ping promises. Most settings help consistency, if
anything, and many PCs are already set up well. Use the before-and-after test
in Performance > Benchmarks and reports to see what a change does on your PC,
and revert it if it doesn't help.
