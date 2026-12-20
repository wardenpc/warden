# Changelog

## 0.9.0 - 2026-12-19

### Added
- **A fallback download for PCs whose antivirus blocks the setup.** Each release now also has
  `Warden-Setup-<version>-plain.exe`: the standard Inno Setup installer that the setup program runs
  inside it, with the same Warden, install folder and uninstaller, just without Warden's own setup
  window. Some antivirus engines flag the setup program by machine learning, because it is an
  unsigned program that carries a compressed installer inside it. In our tests Microsoft Defender
  has flagged the setup program at times but not the standard installer. Use it only if your
  antivirus blocks the setup program, and check its SHA-256 the same way.
- **Startup apps: notes for OneDrive and Edge.** Their rows get a Note tag that explains, on hover,
  what turning them off does: OneDrive keeps your files and only pauses syncing until you open it;
  Edge's Startup boost is safe to turn off, and Edge has its own switch for it.
- **Overview: one line for Windows settings away from their defaults.** When Diagnostics finds
  settings that other optimizers or debloat tools commonly leave behind (IPv6, network throttling,
  timer and scheduling values, update pauses, UAC, disabled core services, PATH, hosts file, Store
  and Gaming Services), Overview shows a single line with the count and Review, which opens
  Diagnostics with each of them expanded. It never claims which program made the change, and on a
  work or school PC (or an edition such as LTSC) some of these may be set on purpose.
- **Diagnostics: Windows folders missing from the system PATH.** When the machine-wide PATH lacks
  System32 (Needs attention) or Windows' other own folders (Windows, Wbem, WindowsPowerShell;
  Informational), a card names each missing folder, what stops working without it and how to add it
  back. Tools that rewrite environment variables can drop them (LTT Labs saw this after a debloat
  tool in November 2026). Read only.
- **Diagnostics: hosts file blocks Microsoft service servers.** An Informational card when the hosts
  file blocks Microsoft's update, Store, activation, sign-in or Xbox servers (a common
  "anti-telemetry" change that can stop Windows Update, Store downloads or Game Pass working), listing
  the names. Ordinary ad-blocking entries stay quiet. Read only.
- **Diagnostics: IPv6 turned off or limited.** An Informational card when IPv6's
  DisabledComponents value is set to anything other than Windows' default (0) or Microsoft's
  recommended "Prefer IPv4 over IPv6" (0x20). Microsoft doesn't recommend turning IPv6 off; the
  card quotes that, notes the five-second startup delay the incorrect 0xFFFFFFFF value causes, and
  explains how to go back. Read only; Warden never changes this value.
- **Diagnostics: Windows mouse-stutter fix not installed.** On Windows 11 24H2, 25H2 and 26H2,
  an Informational card when the build is older than Microsoft's October 2026 update (KB5127648,
  build x.9711), which "fixes an issue that could cause mouse input to stutter in some games". Read
  only, from the build number; quiet on other Windows versions and once the update is installed.
- **Diagnostics: stability check.** Warden looks at the last 14 days of hardware errors and stop
  errors in the System event log and sorts them by how much they say: fatal hardware errors, stop
  error 0x124, the same stop code twice and the same corrected error repeating are strong signs;
  a single other stop error (a driver crash, say), one-off corrected errors and PCI Express
  corrected errors are weak ones; display driver timeouts Windows recovers from (LiveKernelEvent)
  aren't counted. One hardware error alone is shown as a lead to look into, not proof, and is
  never marked critical; only repeated ones are. Strong signs point to the BIOS guide, because overclocks,
  undervolts and EXPO or XMP profiles are the usual tuning behind them. Crash dumps are named by
  file name only. Read-only, no admin needed, advice only. This replaces the separate fatal,
  corrected and PCI Express hardware error results.
- **Connection check: one verdict, and a "connection busy" pre-check.** The connection check on
  Network > Connection diagnostics now also runs a short traceroute to find your ISP's first router
  and pings it once a second, watches this PC's own traffic, and adds an IPv6 line. It ends with one
  plain verdict: home network, busy connection, ISP, route, or looks healthy. Before the check or
  the bufferbloat test starts, Warden samples the adapters for 3 seconds; if something is
  downloading or uploading it says so, names possible sources it can see without administrator
  rights (Windows Update, Delivery Optimization, BITS, the Microsoft Store install service, a Steam
  game update; a service that's running isn't proof it's the one downloading) and lets you run
  anyway. Read-only and started by you; nothing on the PC changes.
- **Latency monitor: Wi-Fi scan spikes.** When your internet connection runs over Wi-Fi, the
  latency monitor now listens for the background Wi-Fi scans Windows reports and, once it has seen
  at least 5 lag spikes, says how many came right after a scan ("6 of 7 lag spikes came right after
  a Wi-Fi scan"), compared with what chance alone would give. Some Wi-Fi adapters pause traffic
  while they scan; Ethernet avoids it. Read-only: Warden never starts a scan, needs no admin or
  location access, and changes no Wi-Fi setting.
- **Diagnostics: settings changed since Warden applied them.** Each time Warden starts, it checks
  that the changes you applied are still in place. If Windows or something else put one back, a
  finding lists which settings changed and the likely cause: a feature update (for example 25H2),
  a cumulative update, a network or graphics driver update (a network driver reinstall resets the
  adapter's settings), or a change outside Warden. Microsoft Defender's definition updates don't
  count. Warden never changes anything back on its own: Re-apply first shows exactly what it would
  write, and Revert still restores the values you had before Warden. Re-applying a setting for the
  whole PC asks for administrator permission, as applying it did. The check itself needs no
  administrator rights and keeps a small record of Windows and driver versions in Warden's folder.
- **Diagnostics: wired link speed set by hand.** Warden now notes when an Ethernet adapter's Speed &
  Duplex setting is fixed instead of Auto Negotiation, a common leftover from tweak packs that
  gives no gaming benefit and can make the router's side fall back to half duplex. A link fixed to
  half duplex is flagged as worth fixing. Advice only: Warden doesn't change the setting.
- **Diagnostics: Intel I225-V and I226-V Ethernet.** When one of these carries your internet
  connection, Warden shows Intel's known disconnect issue with the driver version and the
  Energy-Efficient Ethernet state. Information only: it applies only if you actually see drops, and
  then Intel's order is a driver update first, Energy-Efficient Ethernet off second.
- **Copy system report.** System > Hardware has a button that copies a plain-text summary for bug
  reports and help requests: Windows version, hardware models, driver versions, what Warden changed
  and findings that need attention. It leaves out names, IP and MAC addresses, network names and
  serial numbers.
- **Diagnostics: network offloads turned off.** Warden notes when checksum or large-send offloads
  on your internet adapter are off although its driver has them on by default, a common tweak-pack
  leftover that Microsoft advises against. It lists each one with its default. Turning
  them back on lowers CPU work per packet and won't change your ping.
- **Investigations: driver time per processor.** Recordings now also track interrupt and DPC time on
  each logical processor, since Windows handles most device interrupts on one or a few of them and
  the whole-system total can hide one that drivers keep busy. When the same processor spends 10% or
  more of its time in drivers for at least 30 seconds and a tenth of the recording, Warden names it
  (CPU numbers as in Task Manager) and lists the usual sources: network, Wi-Fi, audio and USB
  drivers. Advice only: driver updates, a wired comparison and LatencyMon to name the driver, never
  interrupt-mode or affinity tweaks. Older saved recordings still open, without this check.
- **Mouse polling rate.** Gaming & Display > Gaming configuration has a Measure button: move the
  mouse for five seconds and Warden shows the band it reports at (125-500 Hz, about 1000 Hz, or
  2000 Hz and up), with what that means. It only counts the mouse input Warden's own window already
  receives, only while you measure: no driver, no hook, nothing in the background. Warden can't
  change the rate; that's set in the mouse's own software.
- **Diagnostics: frame cap for 360-500 Hz monitors.** For a monitor running at 360-500 Hz, Warden
  suggests the refresh-scaled cap that NVIDIA Reflex is reported to use (about 327 FPS at 360 Hz,
  439 at 500 Hz) for players who use G-SYNC or FreeSync. Information only: Windows doesn't say
  whether variable refresh is on, so the advice says up front that it assumes G-SYNC or FreeSync
  is on, and that the cap doesn't apply if it's off.
- **Restore network offload defaults.** The offloads finding now has an Apply button (also on
  Optimize > Tweaks > Network when it applies): it sets only the offloads listed there back to the
  value your adapter's driver uses by default, then restarts the adapter, so the connection drops
  for a few seconds. It needs administrator permission (Windows asks). Warden asks first, asks you
  to close games, and refuses while a full-screen game is in front. Revert puts back exactly the
  values you had. If the adapter doesn't restart properly, Warden puts the previous values back and restarts it again, so nothing is left half
  changed; the same goes for Revert, which keeps its backup so you can try again. If even putting
  the values back fails, Warden keeps its backup and says so.
- **Bufferbloat test: download and upload at once, and a check that the line was full.** The test
  can add a last phase that downloads and uploads at the same time, using the same speed caps and
  per-phase data limits. It's off by default because it roughly doubles the data a test uses
  (about 270 MB instead of 135 MB with the default caps); the card and the confirmation show the
  maximum before you start. Results show the
  95th percentile ping rise next to the grade, which stays based on the median. When the load
  reached your speed cap, hit a data limit, or the combined phase fell well short of the speeds
  each direction reached on its own, the grade is marked as possibly understating bufferbloat
  instead of looking certain. The fix it points to is unchanged: Smart Queue Management (SQM) on
  your router.
- **Names for accessibility tools.** Warden's buttons, switches, filter chips, status labels,
  section titles and table cells now carry their names for Windows accessibility tools such as Voice
  Access (Windows UI Automation). It's only active while such a tool asks for it. Screen readers
  aren't tested and aren't supported yet.
- **Keep a changed setting as it is ("Forget").** Under the details of "Settings changed since
  Warden applied them", each changed setting has a Forget button (it asks once more). Warden then
  stops reporting that setting until you apply it with Warden again. Nothing on your PC, in the
  backups or in History changes: only Warden's own record of what it saw.
- **Overview: one line when settings changed back.** When settings you applied with Warden are no
  longer in place, Overview shows a single line saying how many, with Review to open the details
  on Diagnostics, scrolled to them. Nothing is shown when everything is still in place.
- **Diagnostics: Windows Update, UAC and other settings other tools leave behind.** Warden now
  notices when Windows Update is paused far beyond the 5 weeks Settings allows, when a policy turns automatic updates off, and
  when User Account Control is off, set to never ask, or prompting outside the secure desktop.
  Some optimisers and custom Windows builds change these and uninstalling them doesn't change
  them back. Warden only reads them and explains how to undo them in Windows; it never changes
  them itself, and it says so when a work or school PC may have them set on purpose.
  It also notes when another tool turned off Windows' network throttling limit (NetworkThrottlingIndex);
  that limit doesn't affect ping, and Warden stays quiet when its own Experimental setting did it.
  It also notes when the Microsoft Store isn't installed for your account (some Windows editions
  and work PCs come without it), and when Gaming Services is only half there: the app installed
  with a service missing or set to Disabled, or its services left behind without the app. Not
  having Gaming Services at all is normal without the Xbox app, so that stays quiet. Warden's own
  Debloat never removes either one.
- **Diagnostics: antivirus off, and Vanguard's Memory Integrity requirement.** A warning when
  Microsoft Defender's real-time protection is off and Windows lists no other antivirus. The Memory
  Integrity card now says, when it's off, that Riot Vanguard can refuse to start games without it
  (error VAN: RESTRICTION 5). Both are read-only.

### Changed
- **A lighter, cleaner look.** Cards on dark themes are filled instead of outlined (light themes
  keep a thin outline), with slightly rounder corners. Statuses such as Applied or Informational are
  a coloured dot and the word instead of a tinted capsule. The selected page in the sidebar is a
  soft highlight without the bar at its edge. Overview's stat cards have small icons, and the
  Competitive readiness score is a ring with the number inside. Text contrast is unchanged or
  better on every theme.
- **Live ping is off until you start it.** Warden used to start pinging `1.1.1.1` as soon as
  Overview opened. Now it sends nothing until you press Start on DNS and latency, and it remembers
  your choice between launches (Stop turns it off again). Overview shows "Off" until then.
  Suggested by a Reddit reader.
- **Undoing an older Warden's changes now always asks first.** If you upgrade from an older Warden
  (0.3 to 0.6), Warden no longer undoes that version's changes to your own settings (such as Game Mode or
  startup apps) on its own when it starts. Like settings for the whole PC, they now wait for you:
  a message lists them once, and Review (or History > Restore older settings) lets you put each
  one back or keep it as it is. Warden still checks each setting first and only puts it back if it
  is still the way the older version left it. Nothing on your PC changes until you choose.
  Revert everything on Overview counts as that choice and puts all of them back, settings for the
  whole PC included (Windows asks for administrator permission). The uninstaller's "Yes: undo all of
  them now" puts back the ones for your own account; ones for the whole PC stay as they are.
- **No hidden PowerShell when Warden starts.** Warden used to start a hidden PowerShell to read
  your hardware, gaming and security settings, DNS servers and network adapters, at launch and when
  some pages opened. It now asks Windows directly instead: faster (the hardware read went from about
  4 seconds to about 1), and it leaves nothing behind in PowerShell's own folders. PowerShell now
  runs only when you start an action that needs it, such as changing DNS servers.
- **Memory compression shows "Not checked" unless Warden runs as administrator.** Windows only
  shares this setting with administrators. Warden used to guess it from Windows' own Memory
  Compression process, but Warden no longer looks at other programs' processes at all (see
  "What it doesn't do" in the README), so the card now says plainly that it wasn't checked, and how
  to check it yourself.

### New hardware support
- **Handhelds.** Warden recognises the ROG Ally and Ally X, Legion Go and Legion Go S, and the
  Steam Deck running Windows. The BIOS guide treats them like laptops with the maker's own BIOS
  (no ASUS desktop board steps on an Ally), and graphics drivers point to the device maker: AMD
  says its Adrenalin package doesn't support handhelds.
- **Older and laptop graphics named.** GTX 900, 10 and 16, RTX 20, RX 400/500, RX Vega, Radeon
  VII and RX 5000 cards, plus laptop GeForce and Arc chips, now get their exact chip. Arc laptop
  chips (A370M and others) are no longer taken for built-in graphics.
- **Graphics driver support status, from the makers.** For GeForce cards on Maxwell, Pascal or
  Volta, an Informational finding says NVIDIA moved them to security-only updates through
  October 2028; for RX 400/500, RX Vega and Radeon VII, that AMD lists them in a separate driver
  package. Each cites the maker's page. A driver's age never produces a finding.
- **Motherboards in the BIOS guide: 98, up from 85.** 13 popular boards with recovery steps from
  their manuals, including the MSI B650 GAMING PLUS WIFI and B850 GAMING PLUS WIFI, ASUS ROG STRIX
  B650-A, B850-A and X870-A GAMING WIFI, and Gigabyte B650 GAMING X AX and B760 GAMING X AX.

### Security
- **Warden only loads Windows' own DLLs.** `warden.exe` and the setup window load system libraries
  only from System32, so a DLL planted next to them (for example in Downloads) is never loaded.
- **Uninstalling with someone else's administrator password no longer deletes the wrong Warden data.** If
  a standard user uninstalled Warden and typed an administrator's password, "delete my data" removed the
  administrator's Warden folder and left the user's own. Now the uninstaller leaves the signed-in user's
  folder in place, names it so they can delete it themselves (it may still hold records of changes in
  effect), and puts the "changes still in effect" note there instead of in the administrator's folder.
  When Warden runs as administrator and can't tell which account is signed in (possible under Windows'
  Administrator Protection), it now plays safe and treats you as a different account from the
  administrator: it leaves your per-user settings and your Warden folder alone rather than risk
  changing the wrong account's.
- **Bufferbloat test: curl reads no settings from your user folders.** The test runs Windows' own
  curl. It now starts curl with Warden's clean environment and tells it to skip curl's settings file
  (`.curlrc`). Before, if you started Warden as administrator, a settings file planted in your user
  folders by another program could have changed where curl connected or written files.

### Fixed
- **No more empty "Warden speed test" folder left on a drive.** Closing Warden during a storage speed
  test on a drive other than the system drive could leave that empty folder at the drive's root. Warden
  now removes the folder when it closes, and a leftover one when it next starts. An empty one left by
  an older Warden goes after your next speed test on that drive. It only ever removes the folder when it is empty, and never deletes files: Windows
  removes Warden's test file itself. A folder with anything of yours in it is left alone. If the drive
  was unplugged in the meantime, Warden remembers the folder until the drive is back.
- **A misspelled section in the backup file no longer loses its records.** If a section name in
  `backup.json` was changed (by a hand edit or disk damage), Warden ignored that section and the next
  change saved the file without it, losing the original values needed to undo. Such a file is now
  handled like any damaged backup: a copy is kept, nothing is saved over it, and Warden explains what
  to do.
- **A window that can't open now says so.** If Windows can't provide working graphics for Warden's
  window (a missing or updating graphics driver, Remote Desktop, no active display), Warden shows a
  message explaining the likely cause instead of closing with no sign. Nothing on the PC is changed.
- **Intel 13th/14th Gen instability check: processors named without the generation.** Windows can
  name these processors without the "13th Gen" or "14th Gen" prefix (for example "Intel(R)
  Core(TM) i9-14900K"). The check now reads the generation from the processor number, so it also
  covers those PCs. The affected models are unchanged: Core i7 and i9, and i5 K/KF, on desktop; i5
  non-K, i3, mobile parts (including HX), 12th Gen and Core Ultra are still not flagged.
- **Silent uninstall no longer waits for a click.** Uninstalling with `/VERYSILENT` or `/SILENT`
  (for example from a deployment tool) used to stop at the "undo Warden's changes?" box when
  changes were still in effect, and wait. Now a silent uninstall never undoes anything: Warden's
  changes stay in effect and its data, including the backups, is kept. The uninstall log says so,
  and a file named "Warden was uninstalled - changes still in effect.txt" in
  `%LOCALAPPDATA%\Warden` explains how to put them back: install Warden again and choose Revert
  everything on Overview. If Warden is open, a silent uninstall now stops without removing
  anything (exit code 1) instead of waiting. A normal uninstall still asks, as before.
- **No more location prompt from Warden on Wi-Fi.** On Windows 11 24H2 and later, Windows treats
  Wi-Fi connection details as location information. When Warden asked for them, Windows could show
  a "let Warden access your location?" prompt, and with location off Warden showed nothing for
  Wi-Fi connections. Warden now reads only the signal strength and channel, which Windows shares
  without asking, so there's no prompt and Wi-Fi checks work with location on or off. The Wi-Fi
  standard and link rates are no longer shown, because only the location-gated request gives them.
  Warden never reads your network's name or your router's ID.
- **Wi-Fi no longer reported as "half duplex".** Wi-Fi is half duplex by design, but the network
  stability report warned about it as if it were a wired fault, and Adapter configuration showed
  "Half". The report now only judges duplex on wired links, and the page shows "Not used by Wi-Fi".
- **Row titles no longer drawn under their buttons.** In Competitive readiness, the session
  checklist, Gaming configuration and Debloat, a long title next to buttons such as Open Display
  or Details is now shortened with "…" (full text on hover) instead of running under them.
- **Keyboard use.** Pressing Tab to a control that is scrolled out of view now scrolls the page to
  it. The (i) help icons can be reached with Tab and show their help while focused. Setting names
  on Recommendations, the theme previews and the accent colours show a clear focus ring. The
  "Notify me" label on Driver health is no longer a second, invisible Tab stop.
- **Readable text on the Light theme.** Links, accent-coloured labels and the Applied, Review and
  danger badges were below the recommended contrast for small text (3.2 to 4.4 to 1). They are now
  a shade darker and reach at least 4.5 to 1. Custom accent colours on Light and Paper get the
  same treatment for text.
- **Settings Warden can't read are kept.** A settings file that is locked by another program, too
  large or not readable was loaded as defaults and then saved over. Warden now says it couldn't read
  the file, won't save changes made in that session, and leaves the file as it is.
- **A backup with the same change listed twice is treated as damaged.** Before, the second record
  silently replaced the first. Now the file is kept as it is, a copy is made, and nothing is
  restored from it until it is replaced or removed, like any other damaged backup.
- **Backup notes listed twice are no longer read as "last one wins".** Warden never writes a backup
  like this, so a repeat means the file was edited by hand or by another program. If the two copies
  of a note disagree (for example, two different previous power plans), the backup is treated as
  damaged, like a change listed twice. If they're identical, nothing is ambiguous: Warden uses the
  note once and says so before your next change. This applies to both backup files and to records
  set aside from versions before 0.7.0. The History export now shows such a file exactly as it is.
- **Saved display modes and driver history are never lost without a copy.** A damaged file is copied
  aside (`.corrupt-...json`) before it is replaced, and a file that couldn't be read is never
  replaced.
- **Clearer control outlines on the Light and Paper themes.** Text boxes, checkboxes, secondary
  buttons, filter chips and switches that are off had outlines of only about 1.4 to 1 against the
  page. They are now a darker shade of each theme's own grey, 3 to 1 on cards (the accessibility
  minimum for controls); card frames and dividers are unchanged, so both themes stay light. Dark
  themes are unchanged.
- **Fewer cut-off labels.** Summary headings on Driver health and Diagnostics no longer end in "…"
  (the cards go two by two when needed), device names, assessments, startup app names and
  recommendation reasons wrap onto a second line, and a few other labels and subtitles were
  shortened or given room. Drop-down arrows point down while closed, Profiles switches are laid out
  like the ones in Tweaks, and side-by-side adapter details line up.

## 0.8.4 - 2026-12-17

### New hardware support
- **Motherboards in the BIOS guide: 85, up from 49.** 36 new boards, with recovery steps (clear
  CMOS, safe boot, BIOS Flashback) taken from the makers' manuals:
  - **AMD AM5:** B850 and X870E boards from MSI, ASUS, Gigabyte and ASRock, including the MSI MAG
    B850 and X870E TOMAHAWK WIFI, ASUS ROG STRIX B850-F GAMING WIFI, Gigabyte B850 EAGLE and
    GAMING, and ASRock B850 Steel Legend, B850M-X and B850 LiveMixer. Also the MSI PRO B650-P WIFI.
  - **AMD AM4:** B450 and X570 boards, including the MSI B450 TOMAHAWK MAX, MAG X570 TOMAHAWK WIFI,
    ASUS TUF GAMING X570-PLUS and ROG STRIX B450-F GAMING II, Gigabyte B450M DS3H and X570 AORUS
    ELITE, and ASRock B450M Pro4 and X570 Steel Legend.
  - **Intel 9th to 11th gen (LGA1151 and LGA1200):** Z390, B460, Z490 and B560 boards from all four
    makers, such as the ASUS PRIME Z390-A and Z490-A, MSI MAG Z490 TOMAHAWK, Gigabyte Z390 AORUS
    PRO and ASRock B560M Pro4.
- **BIOS menu paths:** Gigabyte AM5 800-series boards, and Intel APO for MSI and ASRock boards.
- **Prebuilt PCs and laptops:** how to get into the BIOS on Dell, HP and Lenovo (from their
  documentation), and on Acer, Samsung, Razer and XMG (marked unverified).
- **Processors:** Ryzen 9 9950X3D2 (3D V-Cache on both CCDs) is recognized as X3D without the
  dual-CCD power plan warning, the Ryzen 7 9850X3D as single-CCD, and Core Ultra 200S Plus
  processors are covered by the 200S Boost guidance.
- **Intel Arc graphics cards** (A- and B-series, including Arc Pro): PCIe power saving is judged by
  Intel's own advice for Arc, and narrow PCIe links (some Arc B580 cards run at x1) are flagged.
  Integrated Arc graphics in laptops is not mistaken for a card.
- **Board names:** MSI names with the project code attached ("...DDR4(MS-7D91)") are recognized,
  and ASUS "(WI-FI)" boards are kept apart from their non-Wi-Fi versions.

### Added
- **Put back Windows' defaults that other tools changed**: two new corrections, offered only when
  the value was changed. Processor scheduling (`Win32PrioritySeparation`) set to long, server-style
  time slices goes back to Windows' default, 2. `FastSendDatagramThreshold`, often set to 64000 for
  "hit registration", goes back to 1024, which Microsoft says testing found best overall. Undo puts
  back your own earlier value, as with every Warden change.
- **Memory Integrity**: Diagnostics shows whether it's running, with the measured cost (about 4-5%
  in one controlled test) and why it matters for security. Information only: Warden never offers
  to turn it off.
- **Battery saver**: Diagnostics says when battery saver (Energy saver) is on, including while
  plugged in.
- **Benchmarks**: runs recorded alternately (before, after, before, after) are now judged instead of
  refused. They are the stronger test, because slow drift such as heat lands on both groups. Warden
  checks that every run sits in the group that matches the change's state when it was recorded.
- **Benchmarks**: a measured result now says how often runs of a change that does nothing would
  still separate by chance (1 in 20 with 3 runs each, 1 in 252 with 5), and before-then-after runs
  get a note about drift.
- **Board report** issue form on GitHub, for confirming that the BIOS guide matches your board.

### Changed
- **Power plan on Modern Standby PCs**: Warden's high-performance plan is shown as not supported,
  because Windows only allows Balanced-based plans there. Undo still works if it was applied before.
- **Graphics card PCIe lanes**: a card running on 1 or 2 lanes is flagged even if it only supports
  8, and cards with 8 GB of video memory or less are flagged sooner, because they lose much more on
  a narrow link.
- **Arc and PCIe power saving**: on PCs with an Intel Arc card, Maximum power savings is shown as
  healthy, as Intel recommends for Arc.
- Wording: single-channel memory, the Core Ultra 200S power plan note, Memory Integrity and timer
  resolution figures now match the evidence more closely.

### Fixed
- **Benchmark settings**: a run's settings snapshot is no longer used when Warden recorded a change
  between the capture and the import, because the snapshot then showed the new settings, not the
  run's (a "before" run could show the new power plan).

## 0.8.3 - 2026-12-15

### Fixed
- **The one-time move of records from Warden versions before 0.7** no longer skips a PC whose user
  profile is reached through a link (a profile moved to another drive) or a short 8.3 folder name.
  The profile is now resolved to its real location before the check, so a data folder that really
  is inside the profile counts as inside. A folder outside the profile is still refused, and
  nothing is moved.

### Other
- **Version information**: `warden.exe` and the setup now carry Warden's name and version in their
  file properties.
- **Builds on GitHub Actions**: each installer is built and tested on GitHub from the published
  source, with its SHA-256, so a release can be traced to the exact commit it came from.
- **README**: screenshots; says plainly that the Overview live ping runs while Overview is open, and
  that apps removed in Debloat are reinstalled from the Microsoft Store, not undone by Warden.

## 0.8.2 - 2026-12-15

### Security
- **The admin helper only works for Warden itself**: it now checks that the window asking for its
  help is running the same installed Warden program, not just a process with the right number.
  Another program that starts the helper on its own (you'd still see the Windows prompt for
  warden.exe) gets nothing from it; the helper simply closes.
- **The one-time move of records from Warden versions before 0.7** no longer trusts a folder path
  that another program could redirect: the helper asks Windows where your local app data folder is
  and only reads it if it is a real folder that is actually inside your user profile. If not,
  nothing is moved and nothing else changes.
- **The all-users Startup folder** is now looked up from Windows itself, not from a setting another
  program could change.

## 0.8.1 - 2026-12-14

### Fixed
- **Overview no longer jumps when Network stability finishes**: the row stays where it was and shows
  its result, so the rows below never move under the pointer (until you re-check or come back to
  Overview). Cut-off cells on Drivers and Adapters were re-checked on screen: hovering shows the
  full text.
- **Game Mode on a default Windows read as off**: Tweaks, Overview, Diagnostics, Recommendations,
  profiles and the Session checklist now judge it the way Windows does, as Gaming configuration
  already did. Nothing stored, or only "Game Mode on" set in Windows Settings, is on. Apply and
  Revert write and restore the same values as before.
- **Dual-CCD X3D power plan on Overview** now reads the active plan and its core parking setting,
  like the V-Cache check on Diagnostics: Windows' Balanced plan with core parking allowed is
  AMD's recommended setup. It no longer reports core parking as active when an "unpark" tool turned
  it off, and says "unable to verify" when the plan can't be read.
- **Energy performance preference on laptops**: Diagnostics no longer offers Apply where
  Recommendations and profiles don't (a high value can be deliberate on a laptop), and laptops and
  dual-CCD X3D processors are no longer pointed at Warden's high-performance plan.
- **Adapters page**: no longer says Warden never changes adapter settings. It says what the RSS,
  Energy-Efficient Ethernet and interrupt moderation switches change, and that they only do so when
  you turn them on.
- **Hardware-accelerated GPU scheduling**: the switch and the Gaming configuration row agree. A value
  the driver can't use is explained, a driver default that is on is captioned "On (driver default)",
  and an undocumented HwSchMode value reads as set by something else instead of off.
- "Open Tweaks" links show every setting of the category, so the linked one is never hidden by a
  filter left on Applied or Available.
- Disabled buttons on Debloat, Overview (Revert everything), Profiles, Sensor log and Resolution say
  why on hover.
- Overview's "Open" buttons use the short page names, as Diagnostics does.
- **Background recording check**: Competitive readiness, the session checklist and the configuration
  audit judged "Game DVR" by Game Bar's capture switches (GameDVR_Enabled and AppCaptureEnabled, with
  nothing stored read as on), while the Tweaks switch manages only background recording
  (HistoricalCaptureEnabled). So Overview could say "expected off, found on" with nothing to fix in
  Tweaks. All of them now read background recording through one shared reader. When it is on, the
  readiness check's action is the switch itself; an unrecognised value is "unable to verify" with no
  recommendation. The check and the checklist expectation are named "Background recording".
  A saved "Game DVR: off" expectation becomes "Background recording: off". A saved "on" (you use Game
  Bar capture) isn't carried over as an expectation, because background recording is off by default;
  the check is marked as intentional instead, so it never nags.
- **Clipped switch captions in Tweaks**: a caption next to a switch that didn't fit its column lost
  its start ("ckground recording off"). A caption now has a fixed area beside its switch, clipped
  at both edges. One that doesn't fit ends with an ellipsis at rest and never repaints. While you
  point at it, it scrolls slowly to show its end and back; with Motion reduced or in Performance
  Mode it keeps the ellipsis. The full text is on hover either way. A greyed switch (already set
  in Windows, nothing of Warden's to undo) also explains itself when you point at its caption.
- **Diagnostics agrees with Tweaks on background recording**: the gaming setup check called it
  healthy when "Record what happened" was on but Game Bar capture was off, while Tweaks offered the
  switch. It now reads the same value and offers the switch when recording is on.
- **Configuration audit**: the "Game DVR" row said Warden's switch managed values the switch never
  changes. It is now the "Background recording" row, reading the value the switch manages.
- **"Nothing to undo" hover**: for background recording it now says how to turn recording on in
  Windows, instead of "if you want it off".
- **Wider cards in Tweaks**: a row with both "Admin" and "Restart" overflowed its column, which
  moved the next columns and made each later card a little wider. The column is wider now, and a
  table cell clips its content instead of growing the row.
- **Primary buttons**: Apply, Add… and other accent buttons no longer show a light line along their
  top edge, enabled or disabled. A disabled button is drawn flat.
- **Disconnected adapters counted as active**: an adapter's last DHCP lease stays in the registry
  after it disconnects (an old phone hotspot, for one), so "Turn off TCP delayed acknowledgements"
  wrote to adapters that weren't connected and could show Partial because of them. That switch, RSS,
  Energy-Efficient Ethernet and interrupt moderation now use the adapters in use: an IPv4 address
  and connected now.
  An adapter Warden changed that disconnects keeps its backup and doesn't make the status Partial;
  with nothing connected, the status is judged on the adapters Warden changed. Revert still restores
  every adapter Warden changed, connected or not. The Adapters page lists connected adapters only.

- **Reverting an adapter setting with nothing connected** (Nagle, RSS, Energy-Efficient Ethernet,
  interrupt moderation, Wi-Fi power saving) said it had failed, although the original values were
  restored. It now says they were restored and that no connected adapter could read them back.
- **Small wording and layout fixes** from a click-through of every page: the power plan check says
  "Warden's high-performance plan isn't active" instead of naming Balanced (another high-performance plan
  may be active); "Max hops" on Connection no longer breaks across two lines; in a build without online
  updates the Online updates switch is shown off and greyed, matching the line beside it.
- **Deleting a custom profile** asks once more, like the other deletes. A "Yes, delete" step ignores
  clicks for a moment after it appears, so a double-click on Delete never deletes.
- **Details panels on Diagnostics and Investigate**: Evidence, Confidence and the other lines were
  laid out side by side, squeezing the last ones to a column one letter wide. They stack again.
- **"Leave as it is" on the older-settings screen** asks once more ("Yes, keep the current value"),
  since it forgets the older record for good. Like the deletes, the second step ignores a
  double-click.
- **A hardware read that hangs** (a stalled WMI query, say) no longer keeps Refresh disabled on
  Overview, Diagnostics, Investigate, Hardware, Drivers, Windows, BIOS guide and Adapters until
  Warden restarts. After 2 minutes Refresh works again and a note says the read timed out. A late
  result is used only if no newer read has started, so two reads never overwrite each other.
- **Older AMD graphics cards** without "RX" in the name (Radeon VII, R9 390, HD 7970) were listed as
  built-in graphics, with "built-in graphics share system memory" instead of their video memory.
  Warden now goes by the PCI device id first and uses the name only when there is no id, which
  keeps the processor's "Radeon Graphics" and "Vega 8 Graphics" built in.
- **Memory channels in the hardware profile** use the same rule as the Diagnostics memory check,
  so slot labels it can't read clearly give "unknown" rather than "dual channel" (and no
  "Memory changed" notice when the labels read differently later).

### Changed
- **Per-game anti-cheat note**: the warning on Per-game and in the confirmation is now a calm
  information note. It says what Warden does (a standard Windows option, applied by Windows when
  the game starts, with no game files, memory or anti-cheat software involved), that Warden knows of
  no bans for settings like this, and still to remove the entry if a game or its anti-cheat objects.

## 0.8.0 - 2026-12-14

### Added
- **Hardware identification with certainty**: processor, graphics (with VRAM where reliable), computer,
  motherboard, chipset, socket, BIOS and memory configuration (size, modules, slots, channels, type, rated
  and running speed), each marked Exact, Inferred or Unknown with its source. OEM placeholder strings and
  contradictory board names are Unknown, never guessed.
- **Hardware changed since the last start**: Warden saves the profile
  (`%LOCALAPPDATA%\Warden\hardware-profile.json`) and, once per start, lists processor, graphics,
  motherboard, BIOS (update or downgrade) and memory changes on Overview, with what each means. Driver
  updates, the running memory speed and adapter order are not changes. First start: saved quietly.
- **Gaming setup checks on Diagnostics** (read-only, no fix buttons):
  - Dual-CCD Ryzen X3D (7900X3D, 7950X3D, 9900X3D, 9950X3D): whether AMD's
    V-Cache driver is running and what it needs (Game Mode, Xbox Game Bar, the
    Balanced plan, core parking allowed).
  - Game Bar's "Record what happened" background recording.
  - The Windows power mode slider position (Windows 11, Balanced plan).
  - Intel Core Ultra 200S: Windows 11 24H2 or later.
  - Defender scheduled scans that may run while you play, the search
    indexer's back-off turned off by policy, memory compression off, and the
    size of the shader caches.
- **Restore Windows' TCP settings**: offered when TCP auto-tuning, ECN or the
  congestion provider (for example BBR2) differs from Windows' default; puts
  them back and restores your values exactly on Revert. In the Competitive
  and Balanced profiles.
- **Wi-Fi at full performance when plugged in**: offered on PCs connected
  over Wi-Fi whose power plan saves Wi-Fi power while plugged in; Revert
  writes back the level you had. In the Competitive profile.
- **Benchmarks: hitches at a regular spacing** are pointed out ("a pattern,
  not proof"), and a **possible shader warm-up run** (first run of a game, or
  first after a graphics driver change) is tagged and noted in comparisons.
- **Connection check** on Network > Connection diagnostics: your router and a
  public endpoint pinged together, saying whether trouble points to your home
  network or beyond your router, with where latency comes from and how to test
  a change before and after. It is in the network report and saved history,
  and History compares two checks with noise limits. Game servers are still not
  measured.
- **Simulated hardware profiles for test builds** (`WARDEN_TEST_HARDWARE`, debug test-instance builds only,
  ignored when elevated) with 16 fixtures. Simulated results are not hardware validation.

### Hardware knowledge and BIOS guide
- **Hardware knowledge catalogue.** The BIOS guide's settings, sources, menu paths, vendor keys and board
  recovery facts now come from a versioned catalogue (`data/knowledge/`) that is built into Warden, so
  everything works offline. New hardware and documentation can be added without an app update.
- **Signed online updates** (off in this build until a catalogue address is chosen): at most once a day,
  at start and in the background, Warden can fetch a newer catalogue over HTTPS, check its ECDSA signature
  and each file's SHA-256, and download only the parts that changed. Requests name fixed files only and
  never include anything about the PC; no cookies, no accounts, no telemetry. Offline or on any failure
  Warden keeps the catalogue it has. Never rolls back to an older catalogue.
- **Settings > Hardware knowledge**: online updates on or off, the catalogue version in use and where it
  came from, and the last check's result.
- **More boards and Intel PCs** (catalogue version 2; research: `docs/research/0.8-bios-amd.md`,
  `docs/research/0.8-bios-intel.md`). Documented menu paths and keys for MSI, ASUS, Gigabyte and ASRock on
  AM5 (600 and 800 series), AM4, LGA1700 and LGA1851, plus Biostar and NZXT boards, and recovery steps for
  49 exact board models (a flashback step only where the board has a flash button). Only facts read in the
  vendor's own documents are used; paths the research could see only in search snippets are left out and
  the page says no document gives them.
- **New BIOS settings**: Processor power limits (PL1 and PL2), Intel 200S Boost (about 3-7% in games,
  depending on the memory kit; Intel doesn't guarantee stability), Intel Application Optimization (detect
  and inform), ASRock's Performance Preset and ASUS's X3D Core Flex Gaming Preset. Intel Default Settings is
  never suggested on laptops. More measured sources for memory profiles and X3D processors.
- **Prebuilt and laptop PCs** (Dell, HP, Lenovo) get the maker's BIOS entry key, marked Unverified, and
  general advice only; never desktop board menus. A board name that contradicts the processor gets no
  board-specific steps.
- **The guide follows hardware changes**: after a motherboard or processor change it says so and
  describes only the new hardware; the old board's recovery steps never show. On a prebuilt the note names
  the PC ("your Dell PC (model 0H2N4R)") rather than its board part number.
- Every source shows its kind of evidence (Official, Measured, Community, Experimental) with its title; the
  footer shows the catalogue version. Vendor keys are matched by maker and platform, and a board's own
  recovery facts only for that exact model.
- **Simulated hardware matrix**: a test builds the BIOS guide for 16 simulated PCs (3 new fixtures:
  Gigabyte B850, MSI Z890, Core i9-14900K on ASUS Z790) and checks the advice against each PC's processor,
  board, chipset and graphics; a golden test covers 41 PC cases. Simulated results are not hardware
  validation.

### Debloat
- **Eight more apps**, each offered only when it's installed for your account
  (research: `docs/research/0.8-debloat.md`). Recommended: Microsoft 365 Copilot,
  and the retired Cortana and Skype. Situational: Quick Assist, Sticky Notes,
  Microsoft To Do, Mail and Calendar, and Microsoft Family Safety (Home only,
  where Windows includes it). No new services or policies: every candidate
  failed the research's tests.
- **Retired apps say they can't be reinstalled.** Cortana and Skype have no
  Store page any more; the item, the confirmation and History say so.
- **App text says removal deletes the app's local data.** Removing an app
  deletes anything it kept only on this PC (unsynced notes, local mail), and
  reinstalling from the Store doesn't bring it back.
- **Never offered, by name:** Windows Advanced Settings (the package still
  called `Microsoft.Windows.DevHome`, which Settings > System > Advanced uses),
  Bing Search, the Widgets packages, Edge, the Store, Xbox and Game Bar
  packages. Removal of any of them is refused even if asked.
- **"Looked at and not offered"** now explains Windows Search, SysMain,
  Delivery Optimization, tips and Spotlight, background apps, Edge startup
  boost, Windows AI services and Dev Home, with the research's reasons.
- Snipping Tool's text no longer promises that Game Bar capture still works
  when an older Warden's "Disable Game DVR and Game Bar capture" turned it off.

### Changed
- **High-performance power plan** is now Experimental and no longer part of
  the Competitive profile: no controlled test shows a gain in games, AMD
  dual-CCD X3D processors need Balanced, and Intel says Balanced gives full
  performance on Core Ultra 200S. Competitive Readiness no longer recommends
  it: on other processors the power-plan check shows the active plan without
  scoring it (an expected plan you set still counts), and the configuration
  audit says the same. Dual-CCD X3D processors keep their Balanced check.
- **Media playback network limit** (was "Disable network throttling"):
  rewritten to say what it really does (a Vista-era limit on incoming packets
  while sound or video plays), that it doesn't lower ping, and that the one
  measurement found higher driver latency with it off. Now Experimental and
  in no profile.
- **TCP delayed acknowledgements** (was "Reduce TCP batching"): Warden no
  longer writes TCPNoDelay, which Microsoft doesn't document there; Revert
  still restores it for anyone who applied it with 0.7. Now Experimental.
- **Game Bar background recording**: Warden now only turns off "Record what
  happened" (HistoricalCaptureEnabled), so manual clips and screenshots aren't
  touched, and offers it only while background recording is on. A 0.7 change
  (Game Bar capture off entirely) still reverts exactly, and the result now
  says Game Bar capture is back instead of reporting the revert as unverified.
- **Hardware-accelerated GPU scheduling**: Warden reads what the graphics
  driver reports. GPUs whose driver doesn't support it (for example Radeon RX
  5000 and 6000) are no longer offered it, and a driver that turns it on by
  default is shown as already configured. Supported cards corrected to NVIDIA
  GTX 10 and newer and AMD RX 7000 and newer. The configuration audit shows
  the same driver-reported state.
- Wording corrected for Game Mode (needed for dual-CCD X3D; one measured
  1% low regression), windowed games optimizations (DirectX 10 and 11 only;
  Auto HDR turns it on), maximum processor state, and the recommendation
  reasons. The README's tweak table follows the current catalogue.
- **No development version numbers in what you read.** Pages, findings, History, error messages and the
  README no longer name old Warden versions ("Warden 0.3", "retired in 0.4", "before Warden 0.6"); where an
  earlier install matters they say "an older version of Warden". A test keeps it that way.

### Interface
- **A design system behind every page**: one type scale (22 pt page titles,
  15 pt section titles, caps overlines for labels), one spacing scale, one set
  of corner radii and motion timings (`docs/design/v0.8-ui.md`).
- **Page headers** put the page's purpose on its own line under the title, so
  it wraps instead of being cut off in a narrow window. The content's right
  edge no longer jumps when a page starts to scroll, and reading pages stop at
  a comfortable width on wide windows.
- **Cards and groups**: Overview's numbers, the Diagnostics summary and the
  Monitoring panels are cards with a large primary number; readiness checks,
  findings and tweak tables sit on one surface with hairlines between rows.
  Status badges are calm tinted capsules, one width per list so titles line
  up. Row buttons follow their role: Apply is tinted with the accent, Details
  and Hide stay quiet until pointed at.
- **System monitoring** shows CPU, memory, disk and network as four cards,
  each with its value, details and a larger graph; graphs have a soft area
  under the line and mark the newest value.
- **Sidebar**: the selected page has an indicator inside its row; hover fades.
- **Shared states**: warnings and errors use one callout style (the Debloat
  notice is one), loading sections show placeholder bars, empty lists a
  clearer placeholder.
- **Performance Mode** (Settings > Appearance, off by default): no glass,
  shadows, gradients or animation, and spinners step four times a second
  instead of repainting every frame. Works with any theme; every feature
  stays; your Glass and Motion choices come back when you turn it off.
- **Two new themes**, Graphite (neutral dark grey) and Paper (warm light), and
  a deeper blue Midnight (darker and bluer than 0.7's grey-blue, so it no longer
  looks like a lighter Graphite). Saved themes and accents from 0.7 load unchanged.
- **14 accent colours** (Silver, Lime, Teal, Sky and Indigo added). Lines,
  outlines and focus rings use a stronger shade of the accent when it is too
  close to the background, so any accent stays visible on any theme.
- Animations now repaint at most about 60 times a second; before, a loading
  spinner repainted at the monitor's refresh rate (500 times a second on a
  500 Hz display).
- The Tweaks table's Requires column fits "Admin" and "Restart" side by side.
- **Every page on the same surfaces**: property lists (This PC, hardware, the BIOS guide, display details,
  restore points) are raised groups with hairlines; result lists and tables (startup apps, drivers, debloat,
  gaming setup, history, DNS and bufferbloat results, adapters, presets) are groups; Settings is a list of
  titled groups. Live ping, investigation and benchmark headline numbers are stat strips; driver counts are
  metric cards. Findings show a severity glyph and open into a panel. Monitoring graphs fill a tall window.
- **The 0.8 screens**: the hardware-changed notice and the BIOS guide's notes are callouts, unverified keys
  carry an "Unverified" badge, the BIOS guide ends with the catalogue in use, and the older-version notice is
  a dialog grouped by outcome.
- Startup apps and Adapters no longer have a second Refresh next to the page's own; Gaming setup's
  "Re-read" is the page's Refresh.
- Tables no longer run past their surface when a column is held at its minimum width.
- **Welcome and tour cover the 0.8 features**: new steps for Debloat, Diagnostics, the BIOS guide and
  Settings (Performance Mode, themes, Hardware knowledge); Overview and History mention the hardware-change
  card and Restore older settings. Driver health is part of the Diagnostics step. People who took the tour
  in an older version see a short "What's new" once (saved as `tour_seen`), with a tour of only the new
  and changed steps. Nothing is applied.

### Security
- **Clean migration from Warden 0.3 to 0.6** (replaces 0.7.0's move of their records into the protected
  store, A2-02). Their per-user records are never trusted for a value to write. Warden sets them aside and
  undoes a change only if the setting is still as Warden left it: a registry setting goes back to its
  recorded value only if that is one Warden knows (otherwise to Windows' default, or it is left); DNS goes
  back to automatic only while the adapter still uses one of Warden's presets (servers listed in an old
  record are shown, never applied); the power plan only while Warden's plan is active. Each result is in
  History; anything that fails is kept and tried again at the next start, and the old records are deleted
  only when nothing is left. The window shows the result once. Settings, History, themes and benchmarks are
  kept. Upgrades from 0.7.0 are unchanged.
- A damaged older file (`dns_backup.json`, or a `backup.json` not in the current format) is kept as it is
  for recovery and reported once, in the migration notice and History, with where it is and what you can
  do.
- Records 0.7.0 moved in from 0.6 (registry and DNS entries without a note of what Warden wrote) get the
  same checks before a Revert uses them; one Warden can't check is set aside (kept for reference, never
  restored) and named in History.
- The protected store is always set up empty; a per-user `dns_backup.json` is never used for a restore.
- **Older records never change the whole PC on their own**. At start Warden only
  undoes per-user settings; every machine-wide setting from an older record (registry, DNS, power plan,
  per-game CPU priority) waits until you choose it on "Settings from an older version" (from the start-up
  notice, or History > Restore older settings), which shows the current value and the value Warden would
  write. The administrator helper only writes a value in each setting's allowed set: TRIM off, RSS off and
  HAGS forced off are never put back; where Windows' default is the answer, that default is written.
- A record this version keeps for the same setting always wins: the older record is set aside, with the
  reason.
- Revert deletes a power plan Warden created only when it is confirmed as Warden's copy of Ultimate
  Performance.

### Fixed
- Records this version makes are marked as its own, so a Revert after a partly saved change restores them
  exactly instead of treating them as an older version's. Records saved before 0.8.0
  are classified once when loaded.
- Per-game CPU priority set by Warden 0.4 to 0.6 is listed with the other older settings and can be removed
  while it still has the value Warden set; otherwise Warden names where it is and leaves it.
- A declined administrator prompt no longer brings the migration back at every start: you are told once,
  and "Restore older settings" stays on History.
- Upgrade and restore: the uninstaller no longer points to a screen in Warden for older settings it left;
  an older record overlapped by this version's is kept for reference and the text says what Revert restores;
  Apply makes Game Bar recording read Applied over a 0.7 backup; removing a v0.3 game priority restores
  Normal instead of writing the recorded value.
- Memory channels are counted per memory controller, so boards that label
  slots "Controller0-ChannelA" and "Controller1-ChannelA" are no longer
  reported as single channel; unclear labels give "unable to verify".

## 0.7.0 - 2026-12-14

### Security
- **Backups of machine-wide changes are protected** (`%ProgramData%\Warden`, only
  administrators can change it), so an elevated Revert never acts on data
  another program could have edited.
- **The window never runs as administrator.** Changes that need administrator
  rights go to a small helper that Windows asks permission for once; it accepts
  only Warden's own operations, uses no per-user files, and closes when Warden
  closes, after 5 idle minutes, or from the sidebar. "Restart as admin" is gone.
- **Custom install folders are locked before anything is written**: a folder
  must be named Warden, on one of the PC's own drives, inside a folder other
  accounts can't change; Warden won't ask for administrator permission from a
  folder that fails the check.
- **Fixes from an independent security audit** of the above:
  - The uninstaller runs only a copy of warden.exe whose SHA-256 matches the one
    setup installed, from its own private folder. A replaced or tampered
    warden.exe (or a DLL planted beside it) is never run; the uninstaller says
    why and leaves Warden's data as it is.
  - The Windows tools Warden starts (PowerShell and others) get a clean, fixed
    environment: a PowerShell module planted in the user's Documents, or .NET
    profiler variables, can't run with administrator rights.
  - The on-screen test switch exists only in test builds and is ignored by any
    elevated process.
  - The administrator helper also ends 30 minutes after it started (between
    changes), however often it is used; Windows asks again next time.
  - A drive letter made with `subst` (another folder shown as a drive) is
    refused as an install location.
  - A silent install whose folder check failed ends with exit code 9, not 0.
  - Writes an elevated Warden makes in your folders lock each folder from the
    drive down before writing, so a folder can't be swapped for a link
    between the check and the write.
- Setup must be built with Inno Setup 6.7.3 or later (its temp-folder and
  junction protections).

### New
- The System page names the graphics card's chip and architecture (for
  example "Navi 48 (RDNA 4)") when Windows reports a PCI id Warden knows (86
  desktop AMD, NVIDIA and Intel ids, sourced). It never guesses from the name.
- **BIOS guide** (System): advice only. Warden never changes BIOS settings or
  updates firmware. It identifies the board, BIOS version, processor, memory,
  graphics card, boot mode and Secure Boot state. It then explains the settings
  that matter for that hardware: whether a BIOS update is worth it (Warden
  can't check online for a newer one), memory profile (EXPO/XMP), Resizable BAR,
  Precision Boost Overdrive, Curve Optimizer, CPPC Preferred Cores (dual-die X3D
  only), Memory Context Restore, and Intel's Default Settings and 200S Boost.
  Each one says what it does, its benefit and the evidence, its risks, a safe
  starting value and when to keep the default. Each is classed Recommended,
  Optional, Advanced or Leave as it is. Menu paths for AM5 boards (MSI and ASUS
  600 and 800 series, Gigabyte 600 series, ASRock 600 series and B840) come
  from the vendors' manuals and cite the page; none has been checked on a real
  board yet. Where no manual documents a setting, Warden says so instead of
  guessing. Also covers how to get into the BIOS (Windows' own route through
  Settings, and the maker's key; Warden doesn't restart the PC itself),
  loading safe settings, clearing the CMOS and BIOS Flashback (board-specific
  for the MSI PRO B650M-A), and a BitLocker recovery-key warning for everyone
  (Warden doesn't read whether the drive is encrypted). Laptops and unrecognised boards get general advice
  only, and Warden never suggests turning off Secure Boot, the TPM or
  virtualization.
- **Debloat** (Optimize), for PCs used only for gaming, with a standing notice
  that it has a cost and that tests found no meaningful FPS gain from debloating
  alone. A fixed, sourced list of 11 Store apps, 8 services and the Widgets
  policy, each classed Recommended or Situational and explaining what it is,
  what stops working, the honest benefit and how to get it back. Warden offers
  an item only when it would change something on this PC (an installed app, a
  service that starts automatically or is running, the Print Spooler only with
  no real printer, the Widgets policy only on Pro and above). Services and the
  policy are changed through the administrator helper with the same exact
  backup, verification, History and Restore as tweaks, after asking Windows for
  a restore point (if Windows can't make one, the change still goes ahead and
  Warden's own record restores it); apps are removed for your account only,
  checked afterwards and recorded in History, with a link to reinstall them
  from the Store. Restoring the Widgets policy puts its value back exactly
  (removes it if it wasn't set); a policy key Warden had to create may remain,
  empty. One item at a time, each confirmed with what stops working.
  Protected components (Store, Xbox and Gaming Services, Game Bar, Defender,
  Windows Update, anti-cheat) are never offered; the page lists what Warden
  looked at and didn't offer, with the reason.

### Fixed
- **Debloat: a service that isn't installed says so.** Turning one off through
  the administrator helper (Fax, on PCs without it) is still refused with
  nothing written, but now with "isn't installed on this PC" instead of a
  generic "the helper doesn't apply" message.
- **Debloat: the Widgets item's restore text matches what Restore does.** Its
  "Restore:" line and the confirmation now say the policy value comes back
  exactly and that an empty policy key Warden had to create may remain (they
  said Restore "removes the policy").
- **Debloat: the Widgets policy says it takes effect after signing out.** The
  Restore confirmation and the messages after turning it off or restoring it
  said "after a restart"; services still say restart.
- **Revert keeps a setting you changed yourself.** If a registry setting, a
  startup entry, the DNS servers of an adapter or the power plan was changed
  after Warden's change (by you or another program), Revert, History's undo and
  Undo everything leave it as it is and say so, and restore the rest.
- **A damaged backup file is never saved over.** Warden keeps a copy, pauses
  changes and explains how to continue, instead of starting an empty backup that
  would record its own values as the originals.
- **"Restart needed" status.** A change that Windows only uses after a restart
  (GPU scheduling, MMCSS, network settings and others) now shows "Restart
  needed" instead of "Applied" until Windows restarts. Undoing it before the
  restart clears it again.
- **History export asks where to save and leaves out personal details.** The
  user profile folder, device ids (GUIDs) and local network addresses are
  replaced in the exported file, and the Save dialog says so.
- The Tweaks table's Status column no longer cuts off "Windows default".
- If an internal error stops a running test (traceroute, bufferbloat, DNS
  benchmark, investigation, live monitor, ping), the page now says so instead of
  showing it as running forever.
- **Warden won't change another account's settings by mistake.** If Warden is
  started with "Run as administrator" and a different administrator account,
  changes to per-user settings (Game Mode, Game Bar capture, your startup apps)
  are refused with an explanation, instead of changing that administrator's
  settings. The uninstaller follows the same rule.
- **An interrupted profile switch can still be undone.** Warden records the
  switch before its first step, so after a crash or forced close "Previous"
  goes back to what you had, and no profile is shown as active after a
  partial switch.
- **A power plan copy left by a crash is cleaned up.** If Warden stopped while
  copying the Ultimate Performance plan, the next apply or Revert recognises
  the copy (only when exactly one new plan with that name appeared) and
  removes it on Revert, instead of leaving it in your plan list.
- **Profiles can apply the processor and page file corrections** (they were
  blocked as "can't be backed up").
- **Saved network reports no longer contain local addresses** (router, hops,
  this PC); the on-screen report still shows them.
- CSV exports escape spreadsheet formulas that start after spaces.
- Frame-capture import limits the header, the number of applications and label
  length, so a crafted file can't use gigabytes of memory.
- An internal error leaves a short note (`crash.txt` in Warden's data folder)
  instead of closing silently.

## 0.6.0 - 2026-12-13

### New
- **New logo and app icon**: the refreshed Warden mark and wordmark on the splash
  screen, sidebar, welcome screen, window, taskbar and installer. The app icon is
  the mark on solid black.
- **Hardware checks** (Diagnostics, and Platform details on Hardware): processor
  layout read from Windows (cores, efficient cores, L3 caches), the active power
  plan's processor limits, memory channels and speed against the kit's rating,
  drive health, TRIM and free space, and Intel's 13th/14th Gen instability
  microcode (0x12F or later). Read-only; nothing is changed.
- **More hardware checks**: PCIe lanes of the graphics card and NVMe drives
  (lane count only, since link speed drops at idle by design), the monitor's
  highest refresh rate against what Windows offers, a monitor plugged into the
  motherboard while a graphics card is installed, and drive write caching.
  Platform details also shows each display's connection and capability.
- **Corrections**: when Diagnostics finds processor boost disabled, the maximum
  processor state capped, the processor set to favour efficiency, or TRIM turned
  off, Apply puts Windows' default back, backed up and undoable like any
  tweak. Profiles apply them only when there's something to correct.
- **Benchmark verdicts**: Before/After comparisons say whether a change measurably
  helped, made no difference or made things worse, or why they can't tell
  (too few runs, noisy runs, or something else changed between them).
- **Windows health page** (System): component store and system file checks, and
  Windows' own repairs, offered only after a check finds damage and run only
  after you confirm. Restore point history, and creating one on request.
- **Benchmark context**: comparisons list Windows updates installed between
  runs and Windows settings that differed (power plan, graphics driver, build,
  Game Mode, GPU scheduling, Game Bar recording, memory integrity).
- **Windows health checks** (Diagnostics): pending restart, services that keep
  failing, Windows updates that keep failing, System Protection off, and
  scheduler values changed by other tuning tools. Read-only.
- **Driver history**: the Drivers page says which version came before the current
  one and when it changed, and whether Device Manager may be able to roll back.
  Benchmark comparisons list a driver change that happened between the runs.
- **Page file check and correction**: no page file, or a fixed one that memory
  use has nearly filled, can be set back to automatic (Windows' default).
- **Graphics card for a program** (Games, PCs with built-in graphics and a
  card): sets Windows' own per-app High performance preference.
- **Folder check** (Hardware): pick a folder to see which drive it's really on
  and what that means for games. Nothing inside the folder is read.
- **Investigations** (Performance > Investigate): record the whole system for 1
  to 60 minutes while you play, then see whether the processor was held back,
  drivers took too much time, memory ran short, storage stalled or video memory
  filled up. System-wide counters only; nothing about which programs run.
- **Event log history**: unexpected restarts and stop errors, hardware errors,
  display driver resets and disk errors from the last 30 days, in Diagnostics.
- **Network checks**: wired link speed against the adapter's rating, adapter
  error rates, and Wi-Fi signal and band.
- **Storage speed test** (Hardware, on request): sequential and random speed of
  a drive in about 25 seconds, using a temporary file Windows deletes itself.
- **Memory bandwidth test** (Platform details, on request): measures read
  bandwidth in under a second and shows it against the theoretical peak, as
  evidence about the memory system rather than a prediction of frame rates.
- **Diagnostics**: one list of everything Warden checked, built by a new
  findings engine. Each finding gives its severity (Critical issue, Needs
  attention, Potential improvement, Unable to verify, Informational, Healthy),
  what was found, the evidence, how confident Warden is and why, why it
  matters, what you can do, trade-offs, how to undo it and how to check that
  it worked. Healthy checks are listed too, collapsed.
- **Overview alerts**: critical issues appear at the top of Overview. Anything
  less urgent stays on Diagnostics, so Overview doesn't fill up with minor items.
- **New navigation**: six categories (Overview, Optimize, Performance,
  Network, Gaming & Display, System). Each opens its first page and expands to
  show its pages; chevrons open and close categories. Keyboard: Up and Down move
  between rows, Right opens a category, Left goes back to it or closes it.
  History and Settings stay pinned. The sidebar scrolls when the window is short.
- **Tweaks page**: the whole catalogue on one page under Optimize, switched
  between Performance and Network.
- **Test a change** (Benchmarks): a guided before-and-after test. Say what
  you're changing and how you test, record at least 3 runs, make the change,
  record 3 more, and get a verdict: Measured benefit, No measurable
  difference, Worse or Inconclusive. Noisy runs ask for 5. Anything else that
  changed in between (drivers, Windows updates, other settings, another
  Warden change) makes it Inconclusive, and the verdict never claims a cause.
  Runs from another game aren't offered.
- **Scenario history** (Benchmarks): runs of the same game over time, split
  wherever the recorded setup changed (driver, power plan, display mode and
  more). Each step says Faster, Slower, Within variation or Not enough runs,
  and "Slower lately" flags a recent regression. Different display modes are
  never compared as if they were the same workload. Copy as text.
- **Display mode in the run setup**: each import records the displays'
  resolution and refresh rate, so comparisons and verdicts see a mode change.
- **Sensor log** (a benchmark run's details): attach an HWiNFO CSV log or a
  CapFrameX JSON capture you recorded yourself. Warden lines it up with the
  run by time and keeps only a summary: temperatures, clocks, usage and power
  (min, average, 95th percentile, max), throttle flags, and what the log is
  missing, gaps and uneven sampling. A log that doesn't cover the run is
  refused, or shown as "Whole log, not lined up" if you choose. Warden never
  records sensors itself.
- **Capture start times**: a PresentMon or CapFrameX capture imported under
  the name the tool gave it now gets its start time from that name, so runs
  are ordered by when they were captured and sensor logs can be lined up.
  Renamed files, and runs imported before this version, don't have one
  (import them again to add it).
- **Saved network reports** (DNS and latency): keep a stability report,
  rename or delete saved ones, and compare two. The comparison lists
  configuration changes (adapter, connection type, DNS) apart from changes in
  measured conditions, and says when the two can't be separated. Reports stay
  on this PC; addresses of your own adapter and router aren't stored.
- **Resolution and refresh rate** (Gaming & Display): change a display's
  mode, including 4:3 stretched presets, with a 15-second countdown that
  puts the old mode back unless you keep it.

### Changed
- Pages split by purpose: Recommendations and Profiles; DNS and latency,
  Connection diagnostics and Adapter configuration; Gaming configuration and
  Per-game settings; Hardware, Driver health and Startup apps. System
  monitoring and Benchmarks move under Performance.
- The Hardware page uses the same hardware read as the rest of Warden instead
  of a second one. Opening Hardware or Driver health no longer re-reads
  everything; Refresh does.
- A device that is turned off in Device Manager is reported as Informational
  in Diagnostics, not as a problem.
- Two devices with the same name on different driver versions (such as two
  AMD GPIO Controllers) no longer look like a driver change on every check,
  which made benchmark comparisons wrongly Inconclusive. Existing driver
  history is repaired when it is read.

### Known limitations
- The display Keep and Keep until restart paths are tested with a simulated
  display, not yet on real hardware; the countdown revert was tested on a
  real display.
- Sensor logs: MSI Afterburner logs and older CapFrameX sensor files can't be
  imported yet, and CapFrameX logs can only be attached as a whole log.
- Capture start times come from the capture tool's default file name; a
  renamed file, or a run imported before 0.6, has none.
- Refresh rates such as 59.94 Hz are listed as 59 Hz on the Resolution page.
- No tool can guarantee anti-cheat compatibility; see the README.


## 0.5.0 - 2026-12-12

### New
- **Welcome screen and tour**: a short welcome on first launch introduces Warden,
  then an optional six-step tour opens Overview, Optimizations, Networking,
  Profiles, Driver health and History in turn and highlights each one. It can
  be skipped at any point and reopened from Settings. It shows once.
- **Contextual help**: hover help for recommendation and driver statuses, DNS
  results, latency figures, and info icons on Profiles, Recommendations and
  Driver health.
- **New tagline**: "A better way to optimize." on the splash screen, the welcome
  screen, Settings, the installer and the README.
- **Visual redesign**: open, layered layouts in place of boxed cards. Pages sit
  on one content sheet over a softly lit base, sections are divided by
  hairlines, metrics read as a compact strip, and the sidebar is grouped
  (Tune, Measure, System) with a lit rail on the active page. Segoe UI with
  semibold headings, one button style with clear hover, pressed, focus and
  disabled states, and status shown by shape as well as colour.
- **Glass effects** (Settings, Appearance): menus, dropdowns, tooltips, dialogs
  and notifications are frosted (a small half-resolution blur of only what lies
  under them, drawn only while they are open). The title bar and sidebar show
  Windows' own Acrylic backdrop, tinted per theme, on Windows 11 22H2 or later
  when Windows "Transparency effects" are on; otherwise they stay opaque. The
  content area stays crisp. On by default; off gives fully opaque surfaces with
  the same layout. Applies instantly in every theme; idle CPU and GPU use are
  unchanged.
- **Installer**: the background artwork is gone; setup now uses Warden's own
  theme (the one you chose, if Warden is installed), type, buttons and layout.
- **Optimize page**: a read-only summary of this PC (CPU layout including X3D
  and CCDs, GPU with the vendor's driver version, Windows build, laptop or
  desktop, network adapters) and **recommendations** for every tweak, worked
  out locally from that hardware and the current settings: Recommended,
  Situational, Experimental, Unsupported, Already configured, Conflict
  detected or Unknown, each with its reasons. Nothing is applied automatically.
- **Profiles**: Competitive, Balanced, Stock and your own. A switch shows every
  setting first, runs a safety check (admin rights, backup and data folder
  writable, originals readable, battery, pending restart), can create a System
  Restore point, and applies each change through the same backup, rollback and
  verification as a single switch. It stops at the first failure, reports each
  step, and saves the previous configuration so it can be restored. Settings
  changed outside Warden are skipped unless you include them, and Stock
  restores only what Warden changed. Per-setting overrides are kept apart from profiles.
- **Driver health** (System): Critical attention / Worth reviewing / No action
  needed / Unknown, from device errors, missing drivers (Microsoft Basic
  Display Adapter) and verified advisories. Age, or a newer driver existing, is
  never treated as a problem. Optional, de-duplicated notifications (off by
  default). Warden never downloads or installs drivers.
- **New tweaks**: Optimizations for windowed games (Recommended), Receive Side
  Scaling back on (Recommended), Disable Energy-Efficient Ethernet (Advanced)
  and Disable interrupt moderation (Experimental). The adapter tweaks only
  touch adapters that offer the standardized setting and restore each
  adapter's exact original.
- **Adapter driver settings** (Network, read-only): RSS, RSC, interrupt
  moderation, offloads, buffers, EEE and power saving for each active adapter,
  with what each means.
- **Benchmarks**: groups of three or more runs show the run-to-run coefficient
  of variation next to the range, on screen and in both exports.
- **Performance Experimental tier**: for settings that may improve latency or
  frame-time consistency but are less established. Off by default; turning one
  on opens an opt-in showing supported hardware, evidence, trade-offs,
  restoration and how to measure it, and needs an "I understand" tick. No
  profile ever turns one on. Disable interrupt moderation moved here.
- **Dual-CCD X3D checks** (Ryzen 9 7900X3D, 7950X3D, 9900X3D, 9950X3D):
  readiness now treats Balanced as the correct plan (AMD's guidance: its core
  parking keeps games on the V-Cache cores) and flags a high-performance plan;
  a new check confirms AMD's 3D V-Cache driver is installed.
- **Benchmarks**: when runs vary by more than 5% (average FPS, 1% low or 99th
  percentile), the comparison asks for 5 or more runs per configuration.
- **Performance research**: `docs/optimizations.md` records the candidates
  evaluated, the evidence grade of each, and why most were rejected or
  deferred.

### Changed
- **Wording**: UI text, reports, the installer and the docs were rewritten to be
  shorter and plainer. Empty values show "n/a" instead of a dash.
- **Catalogue**: compact rows split into **Recommended** and **Advanced /
  Experimental** (off by default), with filters (All / Applied / Available /
  Requires restart) and a **?** popover per tweak (what it changes, how it
  works and the evidence, benefit, where it applies, trade-offs, restoration).
- **Startup apps**: a compact table with fixed columns, single-line names,
  shortened paths with the full path on hover, and search.
- **High-performance power plan** is marked unsupported on dual-CCD X3D CPUs.
  An already-active high-performance plan on these CPUs is flagged instead of
  shown as "Already configured".
- `docs/v0.4-plan.md` moved to `docs/design/v0.4-features.md` as a design
  record. The v0.5 design is in `docs/design/v0.5-architecture.md`.

### Fixed
- **Competitive Readiness could show 100 before every required check had
  finished**: unfinished checks were left out of the total, so "everything
  measured so far passed" scored 100. Unfinished required checks now stay in
  the total and earn nothing, so 100 means every required, applicable check
  finished and passed. Running diagnostics show their progress ("Testing
  9/20", DNS "3 of 8"); statuses are Optimized, Needs attention, Testing, Not
  checked, Unable to verify (no points), Unsupported and Informational (both
  left out of the score). The score line says why it is not 100 yet. A
  setting this hardware does not offer is now Unsupported, not a failure.
  Check weights are unchanged.
- **Duplicate tooltips** on long setting names (e.g. Hardware-accelerated GPU
  scheduling) and on startup apps, processes, history and other table text:
  egui adds its own full-text tooltip to a truncated label, on top of
  Warden's. Table text now has exactly one tooltip.
- **Truncated setting names**: tighter status, requirement and control
  columns, and names may use a second line before they are shortened.
- **Content under the scroll bar**: right-aligned controls and notes were
  drawn under the overlay scroll bar; scroll bars now have their own lane.
- **Square window corners** (introduced with native glass): the transparent
  window was composited with blur-behind, which Windows does not round.
  Blur-behind is now off; the backdrop shows through the extended frame and
  Windows rounds the corners again, with glass on or off.
- **Square edge beside the content sheet's rounded corner**: the glass header
  wash was a square rectangle over the rounded sheet; it now follows the same
  corner. The pill switches lost a stray highlight line along their top edge.
  The active page's sidebar rail no longer has a glow around it.
- **Background lighting**: the splash, the main window and the installer now
  share one soft light centred behind the content instead of two corner
  lights, and the light texture is smoother (256 px, Gaussian falloff that
  reaches zero at its rim), so no edges or blotches show.
- **Duplicate minimize / maximize / close buttons** with Windows transparency
  effects on: the frame was extended with the "sheet of glass" margins, which
  gave it a caption strip, and DWM drew its own caption buttons there (the
  window keeps the system-menu and min/max styles for Alt+Space, snapping and
  the taskbar). The frame is now extended from the bottom edge only, so the
  backdrop still fills the window but there is no caption strip to draw in.
- **DNS benchmark stuck at "Testing 0/0"**: the page marked the run as started
  before the worker did, so the worker refused to start. The run now has
  phases, a Cancel button, per-resolver isolation, a timeout for reading the
  current DNS and a 30-second hard deadline.

## 0.4.0 - 2026-12-12 (first test release)

### New
- **Benchmarks**: import PresentMon (1.x and 2.x) and CapFrameX CSV exports.
  Each measurement type (present interval, display interval, PresentMon 2
  frame time) is kept separate and never mixed. Metrics include average FPS,
  percentile lows and Warden-defined frame-time spikes; dropped frames are
  shown only when a file reports them. Sessions are stored locally.
- **Optimization impact reports**: compare two or more benchmark sessions
  against a baseline, with optional before/after groups of repeat runs.
  Differences are shown only between series of the same measurement type,
  with warnings for mismatched sources, applications or durations.
- **Gaming configuration audit** (read-only) and **session readiness**
  checklist with optional expectations (per-monitor resolution and refresh,
  power plan, Game Mode, Game DVR).
- **Network stability report**: separates DNS lookup time, public-endpoint
  latency (ICMP), signs of local-network and ISP routing problems. Never
  presented as game-server latency.
- **Per-game CPU priority** (Experimental; 64-bit games on a 64-bit PC): Above normal / High via
  Windows' own per-app setting, with ownership records so Warden only ever
  changes or removes values it wrote itself. Windows, security and
  anti-cheat executables are refused.
- **Minimize to tray** (Settings), with sidebar icons and a Motion setting.
- **Custom setup window**: `Warden-Setup-0.4.0.exe` shows Warden's own setup
  screen and runs the Inno Setup installer silently behind it. Inno still
  handles administrator rights, files, shortcuts, the Apps entry and the
  uninstaller. The setup window itself never runs as administrator, and
  Warden is started without administrator rights after installing.

### Changed
- The optimization catalogue is six **Situational** tweaks. None is promised
  to raise FPS or lower ping; evidence is in `docs/optimizations.md`.
- **MMCSS game priority is retired.** It can no longer be applied. If an
  earlier version applied it, Revert (and Revert everything / the
  uninstaller) still restores the original values with their original types.
- Minimum Windows version is now **Windows 10 1607 (build 14393), 64-bit**.
  The installer enforces it. Tested on Windows 11 only.
- Data files (`backup.json`, `history.json`, settings) are versioned. A
  damaged file is preserved with a timestamped copy and never saved over; a
  file from a newer Warden is opened read-only.

### Fixed
- The app showed "v0.3" in the title bar and Settings (a hard-coded label).
- The installer script did not compile (a script line that Inno's
  preprocessor read as a directive).
- A tweak whose write fails part-way puts back every value it already wrote,
  with its exact type. If anything can't be put back, the error says so, and
  the backup is kept so Revert can still restore the originals. A target
  value Warden can't rewrite with its exact type stops the apply before any
  write.

### Testing and known limitations
- 415 automated tests (plus 21 for the setup window). On the developer's PC:
  clean install, declining the administrator prompt, applying and
  selectively reverting optimizations, backup persistence, the elevated
  admin round-trip (0 failures) and uninstall with full restoration of
  Warden's changes.
- History restore and the tray were checked by hand before release.
- Partial-failure rollback is covered by unit tests only; it has **not**
  been tested through real-registry failure injection.
- Upgrading from 0.3.0 was **not** tested for this release.
- The installer is unsigned, so Windows shows an unknown publisher.
- No tool can guarantee compatibility with every anti-cheat; see README.
