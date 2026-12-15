# AM5 BIOS menu paths from vendor documentation (MSI, ASUS, Gigabyte, ASRock)

Researched 2026-12-14 for the advisory-only BIOS guide (design: `docs/design/v0.7-debloat-and-bios.md`, Part 2).
This follows on from earlier BIOS guidance notes (not published), section 3. That
section's "curated table" was general knowledge. The tables below replace it for AM5 wherever a vendor
document was found.

## Method and labels

- Sources are vendor documents only: PDFs on the vendor download servers and vendor support pages. I read each
  PDF as text (pdftotext). Page numbers are the printed page number unless marked "PDF p." (the page index in
  the file).
- **doc-verified**: the setting name, and the menu it sits in, appear in the vendor's own document. That
  document is a *series* guide, not a per-BIOS-version guide. Every vendor says items "may vary" by board and
  BIOS version, so Warden must still say "the name may differ on your BIOS".
- **doc-verified (nesting inferred)**: the item is in the vendor document, but text extraction loses the
  visual indentation. The exact parent submenu was inferred from page order.
- **unverified**: not found in any vendor document. This includes anything known only from forums or general
  knowledge.
- Forums, Reddit and YouTube were not used for verification. Where they are mentioned, they are marked
  "community report, unverified".
- No vendor document gives a BIOS-version-to-menu mapping. None of these paths can be tied to a specific
  AGESA.

## Sources (all fetched 2026-12-14)

| ID | Document | URL |
|---|---|---|
| MSI-BRD | MSI PRO B650M-A WIFI / PRO B650M-A User Guide (multi-language; English revision history ends "Version 1.9, 2025/01"). The board's support page links this exact file. | https://download.msi.com/archive/mnu_exe/mb/PROB650M-AWIFI.pdf (served from download-2.msi.com) |
| MSI-AM5 | MSI "AMD AM5 series BIOS User Guide" (Click BIOS 5; "Version 1.0, 2022/09"). MSI-BRD p.51 links it as the board's BIOS user guide. | https://download.msi.com/archive/mnu_exe/mb/AMDAM5BIOS.pdf |
| MSI-800 | MSI "AMD 800 series BIOS User Guide" ("Version 1.0, 2024/09"; the newer UI) | https://download-2.msi.com/archive/mnu_exe/mb/AMDAM5800BIOS_English.pdf |
| MSI-SUP | MSI PRO B650M-A WIFI support page: BIOS list, CPU compatibility list, manual link | https://www.msi.com/Motherboard/PRO-B650M-A-WIFI/support |
| MSI-CBX | MSI Click BIOS X landing page | https://www.msi.com/Landing/msi-click-bios-intel-amd-motherboard |
| ASUS-600 | ASUS "PRIME / ProArt / TUF GAMING AMD 600 Series BIOS Manual", E21968, Revised Edition V3, April 2023 | https://dlcdnets.asus.com/pub/ASUS/mb/13MANUAL/PRIME_PROART_TUF_GAMING_AMD_AM5_Series_BIOS_EM_WEB_EN.pdf |
| ASUS-800 | ASUS "PRIME / ProArt / TUF GAMING AMD 800 Series BIOS Manual", E25269, First Edition, December 2024 | https://dlcdnets.asus.com/pub/ASUS/mb/13MANUAL/E25269_AMD_800_Series_BIOS_manual_EM_WEB.pdf |
| ASUS-CMOS | ASUS FAQ 1040820 "[Motherboard] How to Clear CMOS" | https://www.asus.com/us/support/faq/1040820/ |
| ASUS-REBAR | ASUS FAQ 1046107 "How to Enable Resize BAR (Resizable BAR) function" | https://www.asus.com/me-ar/support/faq/1046107/ |
| GB-600 | Gigabyte "BIOS Setup (AMD X670/B650 Series)" (file suffix 261019) | https://download.gigabyte.com/FileList/Manual/mb_manual_amd600series-bios_e_261019.pdf |
| AR-B650 | ASRock "AMD X670/B840/B650/A620/A620A Series Software/BIOS Setup Guide", Version 1.7, published December 2025. The B650M Pro RS WiFi product page links it. | https://download.asrock.com/Manual/Software/AMD%20B650/Software_BIOS%20Setup%20Guide_English.pdf |
| AR-BRD | ASRock B650M Pro RS WiFi user manual (example board, for CMOS and Flashback) | https://download.asrock.com/Manual/B650M%20Pro%20RS%20WiFi.pdf |

AMD: I found no AMD consumer document that gives motherboard menu paths. AMD's EXPO page
(https://www.amd.com/en/products/processors/technologies/expo.html) and Smart Technologies page do not give
paths. AMD's Instinct guide lists "Advanced / PCI subsystem settings / Above 4G decoding", and notes that ReBAR
"may not be visible on all system BIOSes"
(https://instinct.docs.amd.com/projects/system-acceptance/en/latest/common/bios-settings.html), but that
guide is for server and Instinct platforms, not consumer AM5. AMD's names (AMD CBS, AMD Overclocking, PBO,
Curve Optimizer, CPPC Dynamic Preferred Cores) come from the AGESA setup pages, so they recur across vendors.
The vendor wrappers (MSI "OC", ASUS "Ai Tweaker", Gigabyte "Tweaker", ASRock "OC Tweaker") differ.

## MSI PRO B650M-A WIFI (example board, MS-7D77)

Reference PC: BIOS reported as 1.R0 (2026-04-22 from SMBIOS), Ryzen 7 9800X3D.

| Fact | Value | Label | Source |
|---|---|---|---|
| Manual | PRO B650M-A WIFI User Guide, revision 1.9 (2025/01). It shares one file with PRO B650M-A. | doc-verified | MSI-BRD; linked from MSI-SUP "Manual" tab |
| BIOS UI generation | Click BIOS 5 | doc-verified (manual feature list, "Special Features" p.20). Newer B650 BIOSes not confirmed (see gaps). | MSI-BRD p.20 |
| Enter BIOS | **Delete** at "Press DEL key to enter Setup Menu, F11 to enter Boot Menu" | doc-verified | MSI-BRD p.50-51 |
| Boot menu | F11 | doc-verified | MSI-BRD p.51 |
| Load optimized defaults | **F6**; also Save & Exit > Restore Defaults | doc-verified | MSI-BRD p.51-52 ("Resetting BIOS"); MSI-AM5 p.4, p.24 |
| Save / load OC profile | F9 = Save Overclocking Profile, F8 = Load Overclocking Profile; OC PROFILE menu (profiles 1-6, save/load to USB) | doc-verified | MSI-BRD p.51; MSI-AM5 p.4, p.44 |
| Clear CMOS | **JBAT1** "Clear CMOS (Reset BIOS) Jumper". Power off, unplug, short JBAT1 with a jumper cap for about 5-10 s, remove the cap, power on. No Clear CMOS button is listed (package/spec: "1x Clear CMOS jumper"). | doc-verified | MSI-BRD p.41; specs p.18-19 |
| JBAT1 location | In the "Overview of Components" diagram, JBAT1 sits along the bottom edge of the board, left of centre, between JOCFS1 (Safe Boot jumper) and JDASH1 (Tuning Controller). I read this from the diagram labels via text extraction, so Warden should tell the user to check the diagram on p.26 or the silkscreen. | doc-verified (diagram), position wording mine | MSI-BRD p.26 |
| Safe Boot jumper | **JOCFS1**: "Enabled" boots with BIOS default settings and lower PCIe (from CPU) mode. Normal (default) boots with saved settings. A recovery aid that is gentler than clearing CMOS. | doc-verified | MSI-BRD p.39 |
| BIOS Flashback | Yes: **Flash BIOS Button** on the rear I/O, plus a dedicated "Flash BIOS port" (USB). Rename the file to MSI.ROM in the USB root, connect CPU_PWR1 + ATX_PWR1, "No need to install CPU and memory", press the button, the LED flashes, and the LED goes off when done. | doc-verified | MSI-BRD p.22 (items 1-2, 10), p.53 |
| Other update paths | M-FLASH (Ctrl+F5 at POST, or the M-FLASH button in BIOS); MSI Center Live Update | doc-verified | MSI-BRD p.52-53 |
| 9800X3D minimum BIOS | **7D77v1N** (CPU compatibility list, "Ryzen 7 9800X3D ... Result 7D77v1N"). Earlier beta 7D77v1N1 (2024-10-24): "AGESA ComboAM5 1.2.0.2a ... Performance optimized for AMD Ryzen7 9800X3D". 7D77v1N released 2025-01-10. | doc-verified | MSI-SUP Compatibility tab and BIOS tab |
| Reference PC's BIOS on MSI's list | 7D77v1R, released 2026-04-27: "Fix system not shutting down when power button is pressed during boot after network wake-up. Fix some graphics cards showing a white screen." It is newer than v1N, so it supports the 9800X3D. MSI's text does not state the AGESA for v1R; the previous release v1R8 (2026-03-20) says "AGESA PI-1.3.0.0 updated" and "Implemented the anti-cheat mechanism". | doc-verified (list); AGESA for v1R is inference | MSI-SUP BIOS tab |
| Newer BIOSes (as of 2026-12-14) | v1S (2026-06-12, AGESA ComboAm5 1.3.0.1), v1T1 (2026-06-17, 1.3.0.1b), v1T2 (2026-07-06, 1.3.0.1b Patch A), v1T3 (2026-09-11, 1.3.0.1d), v1T4 (2026-12-07, 1.3.0.1f Patch A) | doc-verified | MSI-SUP BIOS tab |

Notes:
- The reference PC's SMBIOS date (2026-04-22) and MSI's listed release date (2026-04-27) differ by 5 days. The
  SMBIOS date is probably the build date. Warden should not treat this as a mismatch.
- Mapping "1.R0" to "7D77v1R" follows MSI's naming. The string mapping itself is my inference; no MSI
  document states it.
- The board manual covers only keys and reset/flash. For menu contents it points to MSI-AM5 ("BIOS User
  Guide ... AMDAM5BIOS.pdf", p.51). The paths for this board therefore come from MSI-AM5, a 2022 series
  guide written before the 9000X3D. They should be confirmed on screen; the design doc's existing
  "MSI menu names on the PRO B650M-A WIFI with BIOS 1.R0" test item still stands.

## MSI AM5 tables

### MSI Click BIOS 5 (600 series, including the example board), source MSI-AM5

| Setting | Path | Label | Source |
|---|---|---|---|
| Enter BIOS | Delete at POST | doc-verified | MSI-AM5 p.4 |
| EXPO | EZ Mode: **A-XMP/EXPO Profile** switch. Advanced: **OC > EXPO** ("Selects and loads memory EXPO profile"). | doc-verified | MSI-AM5 p.5, p.32 |
| PBO | **OC > Advanced CPU Configuration > AMD Overclocking > Precision Boost Overdrive**. AMD Overclocking "will appear when the CPU and chipset support this function". | doc-verified | MSI-AM5 p.26-27 |
| Boost override (+MHz) | Same submenu: **CPU Boost Clock Override**, then **Max CPU Boost Clock Override(+)**. These appear when PBO = Advanced. | doc-verified | MSI-AM5 p.27 |
| Curve Optimizer | Same submenu: **Curve Optimizer** (sub-menu; appears when PBO = Advanced): Curve Optimizer = All Cores / Per Core, then All Core Curve Optimizer Sign + Magnitude, or Core[n] Sign + Magnitude | doc-verified (nesting inferred) | MSI-AM5 p.27-28 |
| Resizable BAR | **SETTINGS > Advanced > PCIe/PCI Sub-system Settings > Re-Size BAR Support** | doc-verified | MSI-AM5 p.12 |
| Above 4G | Separate item in the same submenu: **Above 4G memory/ Crypto Currency mining** | doc-verified | MSI-AM5 p.12 |
| CSM | **BIOS UEFI/CSM Mode**, listed in SETTINGS > Advanced next to the power items (ErP, Restore after AC Power Loss), so probably the Power Management submenu. EZ Mode also has a "CSM/UEFI" switch (default UEFI). | doc-verified (nesting inferred) | MSI-AM5 p.15, EZ Mode p.7-9 |
| CPPC / CPPC Preferred Cores | **Not in MSI-AM5.** The guide's AMD CBS section lists only Core Performance Boost, Global C-state Control, Opcache Control, IOMMU and PCIe ARI. | unverified | MSI-AM5 p.29 |
| AMD CBS location | Documented inside the OC menu chapter, after AMD Overclocking (p.29). The exact parent (probably OC > Advanced CPU Configuration) cannot be confirmed from text extraction. | doc-verified (nesting inferred) | MSI-AM5 p.29 |
| Load optimized defaults | **F6**; Save & Exit > **Restore Defaults** | doc-verified | MSI-AM5 p.4, p.24, p.47 |
| Save / load profile | **OC PROFILE** menu: Overclocking Profile 1-6 (Set Name / Save / Load / Clear), OC Profile Save to USB / Load from USB (FAT/FAT32). Keys **F9** save, **F8** load. | doc-verified | MSI-AM5 p.4, p.44 |
| Clear CMOS | Jumper or button, per board manual (example board: JBAT1) | doc-verified (board manual) | MSI-AM5 p.47; MSI-BRD p.41 |
| Flashback | "Updating BIOS with Flash BIOS Button" (on boards that have it) | doc-verified | MSI-AM5 p.48 |

Caveats in MSI-AM5 itself (p.4, p.25): "The BIOS options and settings for each motherboard may vary slightly
with the BIOS version"; the OC menu "will vary from the motherboard you purchased".

### MSI AMD 800 series (newer UI), source MSI-800

MSI markets Click BIOS X as supporting "INTEL 800 SERIES / AMD 800 SERIES" (MSI-CBX). Its top-level menus
differ from Click BIOS 5: System Status / Advanced / Overclocking / Security / Boot / Save & Exit (MSI-800
p.27).

| Setting | Path | Label | Source |
|---|---|---|---|
| Enter BIOS | Delete | doc-verified | MSI-800 p.5; MSI-CBX |
| EXPO | EZ Mode **AXMP/EXPO Profile**; Advanced: Overclocking menu > **EXPO** | doc-verified | MSI-800 p.9, p.48 |
| PBO | **Overclocking > Advanced CPU Configuration > AMD Overclocking > Precision Boost Overdrive** | doc-verified | MSI-800 p.37-38 |
| Boost override (+MHz) | Same: **CPU Boost Clock Override**, then **Max CPU Boost Clock Override(+)** | doc-verified | MSI-800 p.39 |
| Curve Optimizer | Same: **Curve Optimizer** submenu | doc-verified | MSI-800 p.40 |
| Resizable BAR | **Advanced > PCIe Sub-system Settings > Re-Size BAR Support**. No separate Above 4G item is listed in this guide. | doc-verified | MSI-800 p.29 |
| CPPC Preferred Cores | AMD CBS > SMU Common Options exists (p.44), but the documented items are TDP/PPT/STAPM. **CPPC is not listed.** | unverified | MSI-800 p.44 |
| Load optimized defaults | **F6**; Save & Exit > Restore Defaults | doc-verified | MSI-800 p.5, p.66-67 |
| Save / load profile | EZ Mode **Profile** icon: Load(**F8**) / Save(**F9**), to BIOS ROM or USB (FAT/FAT32) | doc-verified | MSI-800 p.16-17 |
| Clear CMOS | F6, Clear CMOS jumper, or "Clear CMOS button on the rear I/O panel" if the board has one | doc-verified | MSI-800 p.67 |
| Flashback | Flash BIOS Button | doc-verified | MSI-800 p.68 |

## ASUS AM5

Sources: ASUS-600 (X670/B650/A620 PRIME/ProArt/TUF, April 2023) and ASUS-800 (X870/B850/B840 PRIME/ProArt/TUF,
December 2024). ROG and Strix manuals were not fetched; ROG boards may differ (see gaps).

| Setting | Path | Label | Source |
|---|---|---|---|
| Enter BIOS | **Delete or F2** during POST | doc-verified | ASUS-600 p.5; ASUS-800 PDF p.5 |
| EXPO | **Ai Tweaker > Ai Overclock Tuner** = [EXPO I] (timings) / [EXPO II] (complete profile), then **EXPO** profile select. ASUS-800 adds [EXPO Tweaked], [EXPO on the fly] and DOCP I/II/Tweaked. A second EXPO item also exists under Advanced > AMD Overclocking (ASUS-800). | doc-verified | ASUS-600 p.17; ASUS-800 PDF p.17-18, PDF p.79 |
| PBO | **Ai Tweaker > Precision Boost Overdrive > Precision Boost Overdrive** ([Auto]/[Disabled]/[Enabled]/[Enhancement]/[Manual]/[AMD ECO Mode] in ASUS-800). Also **Advanced > AMD Overclocking > Precision Boost Overdrive**. | doc-verified | ASUS-600 p.21, p.69; ASUS-800 PDF p.29-30, PDF p.87 |
| Boost override (+MHz) | Under the PBO submenu: **CPU Boost Clock Override** = [Enabled (Positive)], then **Max CPU Boost Clock Override(+)** | doc-verified | ASUS-600 p.22, p.70; ASUS-800 PDF p.31, PDF p.88 |
| Curve Optimizer | Ai Tweaker > Precision Boost Overdrive > **Curve Optimizer** ([Auto]/[All Cores]/[Per Core]); also under Advanced > AMD Overclocking | doc-verified | ASUS-600 p.23, p.71; ASUS-800 PDF p.31, PDF p.89 |
| Above 4G | **Advanced > PCI Subsystem Settings > Above 4G Decoding** | doc-verified | ASUS-600 p.50; ASUS-800 PDF p.50 |
| Resizable BAR | **Advanced > PCI Subsystem Settings > Re-Size BAR Support** (appears only when Above 4G Decoding = Enabled). Also an EZ/Advanced-mode top-bar **ReSize BAR** button that also disables CSM. Requires **Boot > CSM** = Disabled. | doc-verified | ASUS-600 p.50 + section 2.2 button; ASUS-800 PDF p.50; ASUS-REBAR |
| CPPC Preferred Cores | **Advanced > AMD CBS > SMU Common Options > CPPC Dynamic Preferred Cores** = [Frequency]/[Cache]/[Driver]/[Auto] (ASUS-800 only) | doc-verified (800 series) | ASUS-800 PDF p.73 |
| CPPC (600 series) | Not documented in ASUS-600 (the AMD CBS section lists Global C-state, IOMMU, etc.) | unverified | ASUS-600 p.34 |
| Load optimized defaults | **F5**; **Exit > Load Optimized Defaults** | doc-verified | ASUS-600 p.92; ASUS-800 PDF p.113 |
| Save / load profile | **Tool > ASUS User Profile**: Save to Profile (1-8), Load from Profile, Load/Save Profile from/to USB Drive | doc-verified | ASUS-600 p.89; ASUS-800 PDF p.110-111 |
| Clear CMOS | Board-specific: Clear CMOS / CLR_CMOS button, **CLRTC** 2-pin header (short 5-10 s, PC off and unplugged), or remove the battery. Afterwards F1 > set time > F5 > F10. | doc-verified (generic FAQ) | ASUS-CMOS |
| BIOS FlashBack | Board-specific. Not covered by the BIOS manuals. | unverified | n/a |

## Gigabyte AM5

Source: GB-600 (X670/B650). The AMD 800-series Gigabyte BIOS manual could not be downloaded (see gaps).

| Setting | Path | Label | Source |
|---|---|---|---|
| Enter BIOS | **Delete** during POST (**End** goes straight to Q-Flash) | doc-verified | GB-600 p.2-3 |
| EXPO | **Tweaker > XMP/EXPO Profile** | doc-verified | GB-600 p.11 |
| PBO | **Tweaker > Precision Boost Overdrive** (also "Precision Boost Overdrive (PBO) Enhancement" on Tweaker, 5 boost levels x 90/80/70 C targets) | doc-verified | GB-600 p.10-11 |
| Boost override (+MHz) | Not described in GB-600. A **Settings > AMD Overclocking** sub-menu exists but is described in one line only. | unverified | GB-600 p.19 |
| Curve Optimizer | Not described in GB-600 | unverified | n/a |
| Above 4G | **Settings > IO Ports > Above 4G Decoding** | doc-verified | GB-600 p.14-15 |
| Resizable BAR | **Settings > IO Ports > Re-Size BAR Support** | doc-verified | GB-600 p.15 |
| CSM | Boot > **CSM Support** | doc-verified | GB-600 p.23 |
| CPPC Preferred Cores | **Settings > AMD CBS** exists (one-line description); CPPC is not documented | unverified | GB-600 p.19 |
| Load optimized defaults | **Save & Exit > Load Optimized Defaults**. **F7** loads optimized defaults "for the current submenus" only. | doc-verified | GB-600 p.4, p.25 |
| Save / load profile | **Save & Exit > Save Profiles / Load Profiles** (Setup Profile 1-8, or file on HDD/FDD/USB). Load Profiles also offers the BIOS's automatic "last known good record". Keys **F3** save / **F4** load. | doc-verified | GB-600 p.4, p.25 |
| Clear CMOS | "Refer to the introductions of the battery/clear CMOS jumper/button in user's manual". Board-specific. | doc-verified (pointer only) | GB-600 p.2 |
| Flashback | **Q-Flash Plus**: update "when your system is off (S5 shutdown state)" via the Q-Flash Plus button. Availability is board-specific. | doc-verified (feature) | GB-600 p.2 |

## ASRock AM5

Source: AR-B650 (X670/B840/B650/A620/A620A, v1.7 Dec 2025); AR-BRD for one example board.

| Setting | Path | Label | Source |
|---|---|---|---|
| Enter BIOS | **F2 or Del** right after power-on | doc-verified | AR-B650 p.25 |
| EXPO | **OC Tweaker > DRAM Profile**. ASRock's text says "Loads XMP settings"; the word EXPO does not appear in the guide. | doc-verified (name), EXPO wording unverified | AR-B650 p.30 |
| PBO | Only "**Advanced > AMD Overclocking**: options for configuring CPU frequency and voltage". PBO itself is not described. | unverified (parent menu doc-verified) | AR-B650 p.66 |
| Boost override (+MHz) | Not described | unverified | n/a |
| Curve Optimizer | Not described | unverified | n/a |
| Above 4G | **Advanced > PCI Configuration > Above 4G Decoding** | doc-verified | AR-B650 p.42 |
| Resizable BAR | **Advanced > PCI Configuration > Re-Size BAR Support** | doc-verified | AR-B650 p.42 |
| CPPC Preferred Cores | **Advanced > AMD CBS > NBIO Common Options**, then **SMU Common Options** exist (p.57, p.60). The documented SMU items are TDP/PPT/Thermal/TDC/EDC/PROCHOT; **CPPC is not listed**. Community report, unverified: ASRock forum answers place "CPPC Preferred Cores" under AMD CBS > NBIO Common Options > SMU Common Options. | unverified | AR-B650 p.57, p.60; forum.asrock.com TID=112407 (community) |
| Load optimized defaults | **F9**; **Exit > Load UEFI Defaults** | doc-verified | AR-B650 p.27, p.81 |
| Save / load profile | **OC Tweaker**: Save User Default / Load User Default; Save / Load User UEFI Setup Profile to Disk | doc-verified | AR-B650 p.39 |
| Clear CMOS | Board-specific. Example B650M Pro RS WiFi: **CLRCMOS1** jumper, short the pins for 3 s. | doc-verified (example board) | AR-BRD (Clear CMOS Jumper section, board item 17) |
| Flashback | Board-specific. Example B650M Pro RS WiFi: **BIOS Flashback Button** + USB BIOS Flashback port; press about 3 s; the manual says to suspend BitLocker first. | doc-verified (example board) | AR-BRD (BIOS Flashback section) |

## Cross-vendor notes for the guide

- **Name differences by version.** The same vendor uses different menus across generations. MSI: Click BIOS
  5 "SETTINGS > Advanced > PCIe/PCI Sub-system Settings" became "Advanced > PCIe Sub-system Settings"
  (800 series), and Above 4G is no longer listed in the 800 guide. ASUS added EXPO Tweaked/on-the-fly and CPPC
  only in the 800 manual. Warden should show paths as "usually here; if not, use the BIOS search"
  (MSI Ctrl+F; ASUS and others have search) and never state a path as certain.
- **AGESA.** AMD CBS contents depend on AGESA. No vendor document maps BIOS versions to CBS items. ASRock's
  guide says items "may vary owing to different BIOS release versions or CPU installed" (p.25).
- **Correction to earlier notes.** `bios_guidance.md` section 3 cites the MSI 9950X3D blog for "CPPC Dynamic
  Preferred Cores: AMD CBS > SMU Common Options". I read that blog
  (https://www.msi.com/blog/how-to-boost-amd-ryzen-9-9950x3d-gaming-performance) on 2026-12-14. It does
  **not** mention CPPC or AMD CBS; it covers Memory Try It!, High-Efficiency Mode and X3D Gaming Mode. The
  ASUS-800 manual is the vendor source for that path, and it is ASUS-only.
- **9800X3D.** It has a single CCD, so CPPC Dynamic Preferred Cores is not a recommendation for
  it (the design table already limits it to dual-CCD X3D).
- **Safe-recovery order to present:** load optimized defaults (MSI F6 / ASUS F5 / Gigabyte Save & Exit or F7
  per submenu / ASRock F9). Then, if the board won't POST: MSI Safe Boot jumper (JOCFS1) where present, then
  clear CMOS, then Flashback.

## Gaps

1. **MSI CPPC path**: neither MSI guide (Click BIOS 5 or 800) lists CPPC or CPPC Preferred Cores. For the
   example board it is unverified.
2. **MSI AMD CBS parent menu**: documented within the OC chapter; the exact parent submenu could not be
   confirmed from the text.
3. **Example board's BIOS UI**: MSI-BRD (rev 1.9, 2025/01) says Click BIOS 5, and MSI-CBX lists Click BIOS X only
   for 800 series. Whether BIOS 7D77v1R (2026) still uses Click BIOS 5 menus is not documented; check on the
   board's screen (read-only).
4. **MSI-AM5 is from 2022** (v1.0), before Ryzen 9000X3D and later AGESAs. Items added later (X3D Gaming Mode,
   Curve Shaper, TDP to 105W, Latency Killer, named in BIOS release notes on MSI-SUP) have no documented
   path.
5. **AGESA for the example board's BIOS v1R**: not stated in MSI's release notes; v1R8 (one release earlier) states
   AGESA PI 1.3.0.0.
6. **ASUS ROG / Strix AM5 manuals**: not fetched. ROG boards use "Extreme Tweaker" naming on some models
   (general knowledge, unverified).
7. **ASUS FlashBack and Clear CMOS button locations**: per board manual only; no generic ASUS doc fetched for
   FlashBack.
8. **Gigabyte 800-series BIOS manual**: download.gigabyte.com redirected to download1.gigabyte.com, which
   returned 404 for `mb_manual_amd800-bios_e.pdf` and `_e_0822.pdf`. Gigabyte Curve Optimizer, boost override
   and CPPC paths are undocumented in GB-600.
9. **ASRock PBO, boost override, Curve Optimizer, CPPC**: AR-B650 names only the AMD Overclocking menu. Its
   EXPO item text says "XMP".
10. **AMD**: no AMD consumer document gives motherboard menu paths.
11. **Above 4G on newer MSI BIOSes**: present in MSI-AM5, absent from MSI-800. Whether current MSI 600-series
    BIOSes still show it separately is unverified.
12. **1.R0 to 7D77v1R string mapping**: inferred from MSI naming, not documented.
