# Hardware knowledge tables: chipsets, board vendors, board-name parsing

Research notes for `src/knowledge/chipset.rs` and `src/knowledge/boards.rs` (design:
`docs/design/v0.7-hardware-intelligence.md` section 4). Researched 2026-12-13.

How to read this file:

- Every fact has a source next to it. **Primary** means the chipset maker's or board vendor's own page or
  manual. **Secondary** means something else (Linux kernel source, LibreHardwareMonitor source, a review,
  a retailer) and is labelled as such.
- **UNVERIFIED** means no primary source was found. Under the design rules the table must return `None`
  (unknown) for these, not a guess.
- Vendor manuals were read as text (pdftotext) from the vendor's own download server. Page numbers are
  the manual's printed page numbers.
- Rule reminder (design section 4): unknown means unknown; local detection beats the table; scope is
  gaming desktops; every row cites a source.

Source keys used in the tables (full URLs):

| Key | URL | Kind |
|---|---|---|
| AMD-AM4 | https://www.amd.com/en/products/processors/chipsets/am4.html (fetched 2026-12-13) | Primary |
| AMD-AM5 | https://www.amd.com/en/products/processors/chipsets/am5.html (fetched 2026-12-13) | Primary |
| AMD-AM5-2024 | http://web.archive.org/web/20240528184416/https://www.amd.com/en/products/processors/chipsets/am5.html (AMD's own page, archived 2024-05-28; the live page no longer lists B650/B650E) | Primary (archived) |
| AMD-PR-2022 | https://www.amd.com/en/newsroom/press-releases/2022-8-29-amd-launches-ryzen-7000-series-desktop-processors-.html | Primary |
| AMD-PR-2024 | https://www.amd.com/en/newsroom/press-releases/2024-6-2-amd-unveils-next-gen-zen-5-ryzen-processors-to-p.html | Primary |
| ARK-H610 | https://www.intel.com/content/www/us/en/products/sku/218829/intel-h610-chipset/specifications.html | Primary |
| ARK-B660 | https://www.intel.com/content/www/us/en/products/sku/218832/intel-b660-chipset/specifications.html | Primary |
| ARK-H670 | https://www.intel.com/content/www/us/en/products/sku/218831/intel-h670-chipset/specifications.html | Primary |
| ARK-Z690 | https://www.intel.com/content/www/us/en/products/sku/218833/intel-z690-chipset/specifications.html | Primary |
| ARK-B760 | https://www.intel.com/content/www/us/en/products/sku/229719/intel-b760-chipset/specifications.html | Primary |
| ARK-H770 | https://www.intel.com/content/www/us/en/products/sku/229720/intel-h770-chipset/specifications.html | Primary |
| ARK-Z790 | https://www.intel.com/content/www/us/en/products/sku/229721/intel-z790-chipset/specifications.html | Primary |
| ARK-H810 | https://www.intel.com/content/www/us/en/products/sku/241150/intel-h810-chipset/specifications.html | Primary |
| ARK-B860 | https://www.intel.com/content/www/us/en/products/sku/241152/intel-b860-chipset/specifications.html | Primary |
| ARK-Z890 | https://www.intel.com/content/www/us/en/products/sku/237777/intel-z890-chipset/specifications.html | Primary |
| ARK-800 | https://www.intel.com/content/www/us/en/ark/products/series/237776/intel-800-series-desktop-chipsets.html | Primary |
| ARK-ALL | https://www.intel.com/content/www/us/en/ark/products/series/46645/desktop-chipsets.html | Primary |
| ASUS-800-BIOS | https://dlcdnets.asus.com/pub/ASUS/mb/13MANUAL/E25269_AMD_800_Series_BIOS_manual_EM_WEB.pdf (E25269, First Edition, December 2024) | Primary |
| ASUS-FAQ-MEM | https://www.asus.com/support/faq/1042256/ | Primary |
| ASUS-FAQ-REBAR | https://www.asus.com/support/faq/1046107/ | Primary |
| MSI-AM5-BIOS | https://download-2.msi.com/archive/mnu_exe/mb/AMDAM5BIOS.pdf (AMD AM5 series BIOS User Guide) | Primary |
| MSI-AM5-800-BIOS | https://download-2.msi.com/archive/mnu_exe/mb/AMDAM5800BIOS_English.pdf (AMD 800 series BIOS User Guide) | Primary |
| MSI-I800-BIOS | https://download-2.msi.com/archive/mnu_exe/mb/Intel800BIOS_English.pdf (Intel 800 series BIOS User Guide, "Version 1.0, 2024/10") | Primary |
| GB-AMD800-BIOS | https://download.gigabyte.com/FileList/Manual/mb_manual_amd800-bios_e_20260512.pdf | Primary |
| GB-Z790-BIOS | https://download.gigabyte.com/FileList/Manual/mb_manual_Z790-AORUS-XTREME-X-ICE_BIOS_e.pdf | Primary |
| GB-REBAR | https://www.gigabyte.com/WebPage/785/NVIDIA_resizable_bar.html (seen via search snippet; the site refused automated fetch) | Primary (snippet) |
| ASR-AMD800 | https://download.asrock.com/Manual/Software/AMD%20X870/Software_BIOS%20Setup%20Guide_English.pdf ("Version 1.1, Published February 2026") | Primary |
| ASR-B860 | https://download.asrock.com/Manual/Software/Intel%20B860/Software_BIOS%20Setup%20Guide_English.pdf ("Version 1.0, Published August 2024") | Primary |
| ASR-FAQ-CAM | https://www.asrock.com/support/faq.asp?id=498 (search snippet only; site blocks automated fetch) | Primary (snippet) |
| BIO-B650MXC | https://www.biostar-usa.com/upload/Manual/AB65A-M5S(B650MXC%20PRO)_(EN+RU+KR+TC)_230802.pdf | Primary |
| NZXT-XMP | https://nzxt.com/blogs/news/how-to-enable-xmp-expo | Primary |
| NZXT-B650E-ADV | https://support.nzxt.com/hc/en-us/articles/24745516726555 (N7 B650E Advanced overview) | Primary |
| NZXT-B650E-OC | https://support.nzxt.com/hc/en-us/articles/23408027260699 (N7 B650E Overclocking overview) | Primary |
| MS-BASEBOARD | https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-baseboard | Primary (Microsoft) |
| K-ASUSEC | https://github.com/torvalds/linux/blob/0c2bc7e77f8a46125d6da37a048612fe7dd4be24/drivers/hwmon/asus-ec-sensors.c | Secondary (Linux kernel, pinned commit) |
| K-NCT | https://github.com/torvalds/linux/blob/0c2bc7e77f8a46125d6da37a048612fe7dd4be24/drivers/hwmon/nct6775-platform.c | Secondary (Linux kernel, pinned commit) |
| K-GBWMI | https://github.com/torvalds/linux/blob/v6.1/drivers/platform/x86/gigabyte-wmi.c | Secondary (Linux kernel v6.1; the board list was later removed) |
| K-MSILAP | https://github.com/torvalds/linux/blob/0c2bc7e77f8a46125d6da37a048612fe7dd4be24/drivers/platform/x86/msi-laptop.c | Secondary (Linux kernel, pinned commit) |
| LHM-ID | https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/920c78236589abfe7431eb077495ffc7603424bd/LibreHardwareMonitorLib/Hardware/Motherboard/Identification.cs | Secondary (real SMBIOS strings reported by users, pinned commit) |
| LHM-SIO | https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/920c78236589abfe7431eb077495ffc7603424bd/LibreHardwareMonitorLib/Hardware/Motherboard/SuperIOHardware.cs | Secondary (pinned commit) |

The Linux DMI fields `DMI_BOARD_VENDOR` / `DMI_BOARD_NAME` and Windows `Win32_BaseBoard.Manufacturer` /
`.Product` both come from SMBIOS Type 2 (Baseboard). Microsoft documents `Product` as mapping to
"SMBIOS|Type 2|Product" (MS-BASEBOARD). So strings the kernel and LHM match on are the same strings Warden
reads through WMI. The `Manufacturer` property's SMBIOS mapping is not spelled out on that page (UNVERIFIED
that it is always Type 2 Manufacturer, though in practice it is).

---

## 1. Desktop chipsets

Column meanings:

- **CPU OC**: the chipset maker's own "processor overclocking" field. For AMD this covers Precision Boost
  Overdrive: AMD's chipset page has no separate PBO column, and its footnote GD-106 classes any operation
  "outside of AMD's published specifications" as overclocking. For Intel it is ARK's "Supports Overclocking"
  field (IA = CPU core ratio, BCLK = base clock, Memory). Intel CPU overclocking also needs an unlocked (K)
  CPU: ARK says "Unlocked features are present with select chipsets and processor combinations" (ARK-Z790).
- **Mem OC**: AMD's "DDR5 memory overclocking enabled (Supports AMD EXPO)" field. For AM4 AMD has only one
  "Overclocking Enabled" column. For Intel it is ARK's "Supports Memory Overclocking" field.
- **GPU slot PCIe**: what the platform specifies for the CPU-attached graphics lanes. **Guaranteed** means
  the chipset tier requires it. **Up to** means the platform allows it and the board decides. Local
  detection (the GPU's negotiated link) always beats this column.

### 1a. AMD AM4

| Chipset | Vendor | Socket | CPU OC | Mem OC | GPU slot PCIe (CPU lanes) | Source |
|---|---|---|---|---|---|---|
| A320 | AMD | AM4 | No | UNVERIFIED (AMD's single "Overclocking Enabled" column says No; AMD does not state memory OC separately) | PCIe 3.0, 1x16 | AMD-AM4 |
| B350 | AMD | AM4 | Yes | Yes (single "Overclocking Enabled" column) | PCIe 3.0, 1x16 | AMD-AM4 |
| X370 | AMD | AM4 | Yes | Yes (single column) | PCIe 3.0, 1x16 or 2x8 | AMD-AM4 |
| B450 | AMD | AM4 | Yes | Yes (single column) | PCIe 3.0, 1x16 | AMD-AM4 |
| X470 | AMD | AM4 | Yes | Yes (single column) | PCIe 3.0, 1x16 or 2x8 | AMD-AM4 |
| A520 | AMD | AM4 | No | UNVERIFIED (same as A320) | PCIe 3.0, 1x16 | AMD-AM4 |
| B550 | AMD | AM4 | Yes | Yes (single column) | PCIe 4.0, 1x16 or 2x8 ("PCIe 4.0 (Graphics and NVMe only)"). Guaranteed by the chipset, but only with a CPU that supports 4.0 (see notes) | AMD-AM4 |
| B550A | AMD (OEM variant) | AM4 | Yes | Yes (single column) | PCIe 3.0, 1x16 or 2x8 | AMD-AM4 |
| X570 | AMD | AM4 | Yes | Yes (single column) | PCIe 4.0, 1x16 or 2x8. Same CPU caveat as B550 | AMD-AM4 |

AM4 notes (all AMD-AM4 footnotes):

- "PCIe 4.0 requires a 3rd Gen Ryzen or newer processor." A Ryzen 2000 CPU on an X570 or B550 board runs
  the slot at 3.0.
- "A-Series and Ryzen processors with Radeon graphics for socket AM4 are limited to 1x8 PCIe Gen3 lanes for
  the graphics card." This is AMD's own wording. It is older than the Ryzen 5000G parts, and AMD does not
  say whether it covers them, so treat 5000G link width as UNVERIFIED here. Local link detection settles it.
- AMD-AM4 also lists X300, A300, B300 and PRO 500/560/565 (small-form-factor and OEM). They are out of scope
  and should return `None`.

### 1b. AMD AM5

| Chipset | Vendor | Socket | CPU OC (incl. PBO) | Mem OC (EXPO) | GPU slot PCIe (CPU lanes) | Source |
|---|---|---|---|---|---|---|
| A620 / A620A | AMD | AM5 | No | Yes | PCIe 4.0, 1x16 | AMD-AM5 |
| B650 | AMD | AM5 | Yes | Yes | PCIe 4.0, 1x16 or 2x8. NVMe is "1x4 PCIe 4.0 (PCIe 5.0 Optional)" | AMD-AM5-2024; AMD-PR-2022 ("optional PCIe 5.0 support") |
| B650E | AMD | AM5 | Yes | Yes | PCIe 5.0, 1x16 or 2x8. Guaranteed by the chipset tier | AMD-AM5-2024 |
| X670 | AMD | AM5 | Yes | Yes | PCIe 4.0 in AMD's table (1x16 or 2x8). AMD's 2022 launch release says X670 has "PCIe 5.0 support for storage and optional graphics support", so 5.0 graphics is up to the board | AMD-AM5 (table), AMD-PR-2022 |
| X670E | AMD | AM5 | Yes | Yes | PCIe 5.0, 1x16 or 2x8. Guaranteed | AMD-AM5 |
| B840 | AMD | AM5 | No | Yes (AMD's page attaches footnote 1, the overclocking warranty disclaimer) | PCIe 4.0, 1x16. NVMe also 4.0 only | AMD-AM5 |
| B850 | AMD | AM5 | Yes | Yes | PCIe 4.0 in AMD's table (1x16 or 2x8). Up to 5.0 depending on the board: MSI's MAG B850 TOMAHAWK WIFI datasheet lists "1x PCIe 5.0 x16 slot" | AMD-AM5; MSI datasheet https://storage-asset.msi.com/datasheet/mb/global/MAG-B850-TOMAHAWK-WIFI.pdf |
| X870 | AMD | AM5 | Yes | Yes | PCIe 5.0, 1x16 or 2x8. USB4 "STANDARD" | AMD-AM5; AMD-PR-2024 |
| X870E | AMD | AM5 | Yes | Yes | PCIe 5.0, 1x16 or 2x8. Guaranteed. USB4 "STANDARD" | AMD-AM5; AMD-PR-2024 |

AM5 notes:

- **A620 and PBO.** AMD's table says "Ryzen processor overclocking enabled: No" for A620/A620A, and AMD has
  no separate PBO column (AMD-AM5). So the table should say A620 does not support PBO. Secondary reports say
  at least one board (ASUS PRIME A620M-A) exposed PBO anyway:
  https://www.tomshardware.com/news/amd-a620-motherboards-get-unofficial-cpu-overclocking. That is
  board-specific and not AMD's position. If Warden reads a PBO state from the board, local detection wins.
  The design doc's phrase "A620 limits PBO" should read "A620: no CPU overclocking (PBO included) per AMD;
  some boards expose it anyway".
- **A620 memory.** AMD's A620 blurb says EXPO is supported "on select chipsets". The table row for
  A620 / A620A says Yes. The PRO 600 and PRO 665 rows say No.
- **PRO 600 / PRO 665** (commercial, sold through system builders): CPU OC No, Mem OC No, graphics
  "1x16 or 2x8 PCIe 4.0" (AMD-AM5). Out of gaming scope, but they appear in OEM desktops, so a row returning
  "no OC" is safe.
- AMD-AM5: "all AMD Socket AM5 motherboards are compatible with all AMD Socket AM5 processors ... (A BIOS
  update may be required for Ryzen 8000 and 9000 series processors on 600 series boards.)"
- **Newer AM5 chipsets as of 2026-12-13: none.** AMD's live AM5 page (fetched today) lists only X870E,
  X870, B850, B840, X670E, X670, A620/A620A, PRO 665 and PRO 600. An "X970E" is rumored (for example
  https://www.techpowerup.com/348831/) but has no AMD source. UNVERIFIED, do not add.
- The B650/B650E rows come from AMD's archived page because the live page dropped them. The 2022 release
  wording for B650E ("PCIe 5.0 storage support and optional graphics support") conflicts with the table,
  which lists B650E graphics as PCIe 5.0. Prefer the table (the more specific source), and remember that
  local link detection wins anyway.

### 1c. Intel LGA1700 (12th to 14th Gen Core)

| Chipset | Vendor | Socket | CPU OC (ARK "Supports Overclocking") | Mem OC | CPU PCIe port configuration (ARK, verbatim) | Launch | Source |
|---|---|---|---|---|---|---|---|
| H610 | Intel | LGA1700 | No (field absent) | No | "PCIe 5.0: 1x16" (up to; board decides) | Q1'22 | ARK-H610 |
| B660 | Intel | LGA1700 | Memory only | Yes | "PCIe 5.0: 1x16, PCIe 4.0: 1x4" (up to) | Q1'22 | ARK-B660 |
| H670 | Intel | LGA1700 | Memory only | Yes | "PCIe 5.0: 1x16 or 2x8, PCIe 4.0: 1x4" (up to) | Q1'22 | ARK-H670 |
| Z690 | Intel | LGA1700 | IA, BCLK, Memory | Yes | "PCIe 5.0: 1x16 or 2x8, PCIe 4.0: 1x4" (up to) | Q4'21 | ARK-Z690 |
| B760 | Intel | LGA1700 | Memory only | Yes | "PCIe 5.0: 1x16, PCIe 4.0: 1x4" (up to) | Q1'23 | ARK-B760 |
| H770 | Intel | LGA1700 | Memory only | Yes | "1x16+1x4 or 2x8+1x4". ARK gives no generation here, so the generation is UNVERIFIED | Q1'23 | ARK-H770 |
| Z790 | Intel | LGA1700 | IA, BCLK, Memory | Yes | "PCIe 5.0: 1x16 or 2x8, PCIe 4.0: 1x4" (up to) | Q4'22 | ARK-Z790 |

### 1d. Intel LGA1851 (Core Ultra 200S)

| Chipset | Vendor | Socket | CPU OC | Mem OC | CPU PCIe port configuration (ARK, verbatim) | Launch | Source |
|---|---|---|---|---|---|---|---|
| H810 | Intel | LGA1851 | No (field absent; blank in the series table) | No | "PCIe 5.0: 1x16" (up to) | Q1'25 | ARK-H810; ARK-800 |
| B860 | Intel | LGA1851 | Memory only | Yes | "PCIe 5.0: 1x16+1x4" (up to) | Q1'25 | ARK-B860; ARK-800 |
| Z890 | Intel | LGA1851 | IA, BCLK, Memory | Yes | "PCIe 5.0: 1x16+1x4 or 2x8+1x4 or 1x8+3x4, PCIe 4.0: 1x4" (up to) | Q4'24 | ARK-Z890; ARK-800 |

Intel notes:

- **Graphics slot generation is "up to" for every Intel row.** ARK lists the CPU port configurations the
  chipset supports. No Intel source found says a given chipset tier guarantees a 5.0 slot. Board makers
  choose (for example many B660/B760 boards wire the x16 slot at 4.0). So `gpu_slot_gen` for Intel should be
  `Max(5)`, not a guarantee. UNVERIFIED as a per-board rule.
- ARK-800 also lists Q870, W880 and W890 (commercial and workstation). They are out of scope, so return
  `None`, or add rows only if OEM desktops need them.
- **Newer Intel desktop chipsets as of 2026-12-13: none on ARK.** ARK-ALL lists the 800 Series as the newest
  (W890, B860, H810, Q870, W880, Z890). The "900 series" (Z990, Z970, B960, LGA1954, Nova Lake) appears only
  in leaks, for example
  https://www.tomshardware.com/pc-components/chipsets/intels-new-platform-for-nova-lake-chips-leaked-up-to-48-pcie-lanes-and-all-new-chipset-900-series-motherboards-with-lga1954-socket-arrive-in-late-2026.
  UNVERIFIED, do not add.
- The chipset's own downstream lanes are separate from the graphics slot: ARK "PCI Express Revision" is
  3.0 (H610), "3.0, 4.0" (600/700 series B/H/Z), "4.0" (800 series).

---

## 2. Board vendors

### 2a. Identity, BIOS key, support page

| Vendor | `Win32_BaseBoard.Manufacturer` string | Source for the string | Key to enter BIOS at boot | Source for the key | Support page URL pattern | Source for the pattern |
|---|---|---|---|---|---|---|
| ASUS | `ASUSTeK COMPUTER INC.` (exact match) | K-ASUSEC line 876 (`DMI_EXACT_MATCH(DMI_BOARD_VENDOR, "ASUSTeK COMPUTER INC.")`); K-NCT line 1576 | **Delete** or **F2** ("press <Delete> or <F2> during the Power-On Self Test (POST)") | ASUS-800-BIOS chapter 2, "Entering BIOS at startup" | `https://www.asus.com/supportonly/<model name>/helpdesk_bios/` (for example `.../supportonly/rog%20strix%20x670e-e%20gaming%20wifi/helpdesk_bios/`, which resolves to "ROG STRIX X670E-E GAMING WIFI - Support") | Fetched 2026-12-13 |
| MSI | Starts with `Micro-Star International` (full form `Micro-Star International Co., Ltd.`). Some MSI firmware reports `MSI` | LHM-ID lines 77-79 (prefix `Micro-Star International` or exactly `MSI`); K-MSILAP line 694 (full form, as a laptop's system vendor) and line 629 (`MSI` as board vendor). Exact desktop-board string not primary-verified: match the prefix | **Delete** ("Press Delete key, when the Press DEL key to enter Setup Menu, F11 to enter Boot Menu message appears") | MSI-AM5-800-BIOS; MSI-I800-BIOS ("Entering BIOS Setup") | `https://www.msi.com/Motherboard/<Model-With-Hyphens>/support` (for example `MAG-B850-TOMAHAWK-WIFI/support`) | Search-result URLs on msi.com. The site refused automated fetch (403), so the pattern was not opened directly |
| Gigabyte / AORUS | `Gigabyte Technology Co., Ltd.` | K-GBWMI line 138 (`DMI_EXACT_MATCH(DMI_BOARD_VENDOR, "Gigabyte Technology Co., Ltd.")`); LHM-ID line 57 matches prefix `Gigabyte` | **Delete** ("press the <Delete> key during the POST"). F2 inside setup switches Easy and Advanced mode; it is not an entry key | GB-AMD800-BIOS p. 2; GB-Z790-BIOS p. 2 | `https://www.gigabyte.com/Motherboard/<Model>-rev-<NN>/support` (for example `Z490-AORUS-ELITE-rev-10/support`). The revision suffix is not in SMBIOS, so the URL cannot be built reliably. Link to search instead | Search-result URLs on gigabyte.com (fetch refused, 403) |
| ASRock | `ASRock` (exact) | K-NCT line 518 (`!strcmp(board_vendor, "ASRock")`); LHM-ID line 29 (`Equals("ASRock")`) | **F2** or **Delete** ("pressing <F2> or <Del> right after you power on") | ASR-AMD800 section 3.1.1 p. 25; ASR-B860 section 3.1.1 | `https://www.asrock.com/mb/<AMD or Intel>/<Model URL-encoded>/index.asp`, BIOS list at `.../bios.html` (for example `mb/AMD/X870E%20Taichi/index.asp`) | Search-result URLs on asrock.com (site blocks automated fetch) |
| Biostar | `BIOSTAR Group` | Secondary: a dmidecode log on openbenchmarking.org shows "Base Board Information Manufacturer: BIOSTAR Group" (https://openbenchmarking.org/system/1502029-SO-KAMOZINDE91/KAMOZIN.DE/dmidecode, search snippet only, page refused fetch). LHM-ID line 34 matches prefix `Biostar` (case-insensitive) | **Delete** ("press <DEL> key to enter BIOS setup") | BIO-B650MXC (manual text, English section) | `https://www.biostar.com.tw/app/en/mb/introduction.php?S_ID=<numeric id>`. The ID is opaque and cannot be derived from the model name | biostar.com.tw search result for X870E VALKYRIE (`S_ID=1161`) |
| NZXT | UNVERIFIED (no SMBIOS dump found; retail listings say NZXT) | none | **F2** or **Delete** ("press F2 or Delete" at the splash screen) | NZXT-XMP | Per-board help-center articles (`https://support.nzxt.com/hc/en-us/articles/<id>`). Not derivable | NZXT-B650E-ADV |

### 2b. BIOS setting names

| Vendor (platform, manual) | Memory profile | Resizable BAR | Above 4G Decoding (prerequisite) | AMD Precision Boost Overdrive | Source |
|---|---|---|---|---|---|
| ASUS (AMD AM5 800 series) | Ai Tweaker > **Ai Overclock Tuner**: `[EXPO I]`, `[EXPO II]`, `[EXPO Tweaked]`, `[EXPO on the fly]`, `[DOCP I]`, `[DOCP II]`, `[DOCP Tweaked]`, `[AEMP]`. DOCP is ASUS's name for loading an XMP kit's profile on AMD | Advanced > PCI Subsystem Settings > **Re-Size BAR Support** (appears only when Above 4G Decoding is Enabled; needs CSM Disabled). EZ Mode also has a **ReSize BAR** button | Advanced > PCI Subsystem Settings > **Above 4G Decoding** | Ai Tweaker > **Precision Boost Overdrive** `[Auto] [Disabled] [Enabled] [Enhancement] [Manual] [AMD ECO Mode]`, and Advanced > AMD Overclocking > **Precision Boost Overdrive** `[Auto] [Disable] [Enabled] [Advanced]` | ASUS-800-BIOS: Ai Overclock Tuner (ch. 5), section 6.5 p. 50, ReSize BAR button (ch. 2), PBO in ch. 5 and section 6.16 (p. 87) |
| ASUS (Intel) | Ai Tweaker > **Ai Overclock Tuner** = `XMP I` / `XMP II` / `XMP Tweaked`. An EXPO-only kit shows as `DOCP` on Intel 600 series and newer | EZ Mode **Resize BAR** = On; "Launch CSM option must set to Disabled" | UNVERIFIED for Intel (the FAQ does not name it; the AMD manual puts it in PCI Subsystem Settings) | n/a | ASUS-FAQ-MEM; ASUS-FAQ-REBAR |
| ASUS (AMD AM4) | `DOCP` (the FAQ table lists DOCP for "AMD (before AM5 series)") | UNVERIFIED per-platform path | UNVERIFIED | UNVERIFIED path (an older ASUS FAQ, seen in search, gives Advanced > AMD Overclocking) | ASUS-FAQ-MEM |
| MSI (AMD AM5 600 series) | EZ Mode **A-XMP/ EXPO Profile**. OC menu items **A-XMP** and **EXPO** | Advanced > PCIe/PCI Sub-system Settings > **Re-Size BAR Support** | Same submenu: **Above 4G memory/ Crypto Currency mining** | OC > Advanced CPU Configuration > AMD Overclocking > **Precision Boost Overdrive** | MSI-AM5-BIOS (PDF pages 5, 12, 26) |
| MSI (AMD AM5 800 series) | EZ Mode **AXMP/ EXPO Profile**. Overclocking menu items **A-XMP** and **EXPO** | Advanced > PCIe Sub-system Settings > **Re-Size BAR Support** ("only available if the system supports 64-bit PCI/ PCIe decoding") | Not present as a separate item in this guide (UNVERIFIED whether it is hidden or automatic) | Overclocking > Advanced CPU Configuration > **AMD Overclocking** > **Precision Boost Overdrive** ("will appear only when the CPU supports this function") | MSI-AM5-800-BIOS pp. 8-9, 29, 36-37, 47 |
| MSI (Intel 800 series) | EZ Mode **XMP/ iEXPO Profile**. Overclocking menu item **Extreme Memory Profile (XMP)** | Advanced > PCIe Sub-system Settings > **Re-Size BAR Support** | Not present as a separate item in this guide | n/a | MSI-I800-BIOS |
| Gigabyte (AMD 800 series) | Tweaker > **XMP/EXPO Profile** (plus "EXPO AI BOOST", "XMP/EXPO High Bandwidth Support") | Settings > IO Ports > **Re-Size BAR Support** | Settings > IO Ports > **Above 4G Decoding** | Tweaker > Advanced CPU Settings > **Precision Boost Overdrive**. Tweaker also has **Precision Boost Overdrive(PBO) Enhancement** (Gigabyte's 90/80/70 °C presets) | GB-AMD800-BIOS pp. 9-10, 15 |
| Gigabyte (Intel Z790) | Tweaker > **Extreme Memory Profile (X.M.P.)** | Settings > IO Ports > **Re-Size BAR Support** | Settings > IO Ports > **Above 4G Decoding** (and "Above 4G MMIO BIOS assignment") | n/a | GB-Z790-BIOS pp. 13, 19 |
| Gigabyte (general) | n/a | "Advanced Mode > Settings > Re-Size BAR Support, choose Auto", plus CSM Support Disabled | "Advanced Mode > Settings > Above 4G Decoding, choose Enabled" | n/a | GB-REBAR (snippet) |
| ASRock (AMD 800 series) | OC Tweaker > DRAM Profile Configuration > **DRAM Profile Setting** ("Loads EXPO/XMP settings") | Advanced > PCI Configuration > **Re-Size BAR Support** | Advanced > PCI Configuration > **Above 4G Decoding** (also "Above 4GB MMIO Limit") | Advanced > **AMD Overclocking** (section 3.4.10; the guide names the menu but not the PBO item). The EZ Mode tile says "Set Precision Boost Overdrive (PBO) to Auto/Enabled" | ASR-AMD800 pp. 25-30, section 3.4.2, section 3.4.10 p. 67 |
| ASRock (Intel 800 series) | OC Tweaker > DRAM Configuration > **Load XMP Setting** `[Auto] [Profile 1] [Profile 2]` | Advanced > Chipset Configuration > **Re-Size BAR Support** | No separate item in the B860 guide (UNVERIFIED) | n/a | ASR-B860 pp. 30-70, section 3.4.2 |
| ASRock (older boards) | n/a | Branded **C.A.M** (Clever Access Memory). Appears under Advanced > Chipset Configuration once Above 4G Decoding is Enabled and CSM is disabled | Advanced > Chipset Configuration > **Above 4G Decoding** | n/a | ASR-FAQ-CAM (snippet) |
| Biostar | UNVERIFIED (reviews mention XMP/EXPO in EZ Mode, but no Biostar manual text was found) | UNVERIFIED | UNVERIFIED | UNVERIFIED | none |
| NZXT (N7 B650E) | Overclocking tab > DRAM Profile Configuration > **DRAM Profile Setting** (Automatic, or an onboard AMD EXPO / XMP / DOCP profile). The NZXT blog's EZ Mode screenshot caption says "Load XMP Setting" | Advanced > PCI Configuration > **Re-Size BAR Support** (default Enabled) | Advanced > PCI Configuration > **Above 4G Decoding** | UNVERIFIED (the overclocking overview does not name it) | NZXT-B650E-OC; NZXT-B650E-ADV; NZXT-XMP |

Vendor notes:

- NZXT N7 B650E names ("DRAM Profile Setting", "PCI Configuration", "Load XMP Setting") match ASRock's
  wording exactly. That suggests an ASRock-built board, but no NZXT or ASRock source says so. UNVERIFIED, do
  not encode.
- Menu names vary by BIOS generation inside one vendor (MSI dropped the separate Above 4G item between its
  AM5 600 and 800 guides; ASRock renamed C.A.M to Re-Size BAR Support). The table key should be
  `(vendor, platform generation)`, not vendor alone, and a missing pair returns `None`.
- Every vendor ties Re-Size BAR to CSM being disabled (ASUS-800-BIOS p. 50, ASUS-FAQ-REBAR, GB-REBAR,
  ASR-FAQ-CAM). Warden can already detect UEFI versus legacy boot locally, which is better than a table fact.

---

## 3. Board model to chipset parsing

### 3a. How model strings encode the chipset

`Win32_BaseBoard.Product` is the SMBIOS Type 2 Product string (MS-BASEBOARD). For retail boards from the
big four it usually contains the chipset name as a token. Patterns seen in real SMBIOS strings (LHM-ID,
K-ASUSEC, K-NCT, K-GBWMI):

| Vendor | Pattern | Examples (real strings) |
|---|---|---|
| ASUS | `<series> <chipset>[-variant] <suffix>`. The series is ROG STRIX, ROG CROSSHAIR, ROG MAXIMUS, TUF GAMING, PRIME, ProArt or EX. The chipset is followed by `-` or `M-` (micro-ATX) | `ROG STRIX X670E-E GAMING WIFI`, `PRIME B650M-A WIFI II`, `EX-B760M-V5 D4`, `ROG CROSSHAIR X870E HERO` |
| MSI | `<series> <chipset>[M\|I][-variant] <suffix> (MS-7xxx)`. The series is MEG, MPG, MAG, PRO or none. Older boards put the chipset first: `B550-A PRO (MS-7C56)` | `MAG B850 TOMAHAWK WIFI (MS-7E53)`, `PRO B840-P WIFI (MS-7E57)`, `B850MPOWER (MS-7E83)` |
| Gigabyte | `<chipset>[M\|I][ ]<line> <suffix>`. The line is AORUS ELITE, AORUS PRO, GAMING X, UD, DS3H and so on. Some boards add `-CF`, `-Y1`, ` DDR4`, ` V2` or ` ICE` | `B550 AORUS ELITE AX V2`, `B550I AORUS PRO AX`, `Z690M AORUS ELITE AX DDR4`, `B450M DS3H-CF` |
| ASRock | `<chipset>[M\|I] <line>`. The line is Taichi, Steel Legend, Pro RS, Nova, Lightning or Pro4. Some AM4 boards prefix `A` (`AB350`), and older gaming boards prefix `Fatal1ty` | `X870E Taichi`, `Z790 Nova WiFi`, `AB350 Pro4`, `Fatal1ty AB350 Gaming K4` |
| Biostar | `<chipset><suffix>` or `<chipset> VALKYRIE` | `X670E VALKYRIE`, `B660GTN` (vendor confirmed as Biostar in LHM-SIO lines 2777-2807) |

Suggested tokenizer (a design suggestion, not a sourced fact): uppercase the string, then search for
`A?(X870E|X870|B850|B840|X670E|X670|B650E|B650|A620|X570|B550|A520|X470|B450|X370|B350|A320|Z890|B860|H810|Z790|H770|B760|Z690|H670|B660|H610)`
followed by end of string, space, `-`, `M`, `I` or `(`. Try longer names first (`X870E` before `X870`,
`B650E` before `B650`). Return `None` if there is no match or more than one distinct chipset matches.

### 3b. Pitfalls

1. **MSI's `(MS-xxxx)` suffix.** It is MSI's board project number, not a chipset. It is also **not unique
   per board**: `MAG B850 TOMAHAWK MAX WIFI (MS-7E62)` and `MPG B850 EDGE TI WIFI (MS-7E62)` share 7E62, and
   `B550-A PRO (MS-7C56)` and `PRO B550-VC (MS-7C56)` share 7C56 (LHM-ID lines 434-435, 744, 746). Strip it
   before matching and never key a table on it. MSI's BIOS file names start with the same number (the MAG
   B850 TOMAHAWK WIFI BIOS is "7E53v1A44" per a search of msi.com's support page), which helps only if
   Warden ever links to BIOS files.
2. **No separator after the chipset.** `B850MPOWER` (MSI MPOWER line), `B550I`, `A620I AX`, `B650M`,
   `Z690M`. A `\b` word boundary after the chipset fails on all of these, so allow `M`/`I` and letters.
   `B850MPOWER` is the hardest case: the chipset is followed directly by `MPOWER`.
3. **`E` suffix is part of the chipset.** `B650E` and `X670E` are different chipsets from `B650` and `X670`
   (different PCIe guarantees, section 1b). Match `E` before stripping variant letters. ASUS adds a second
   `-E` variant after the chipset (`ROG STRIX X670E-E`, `ROG STRIX B650E-E`), so `X670E-E` means X670E,
   variant E.
4. **`-A` variant versus the `B550A` chipset.** MSI's `B550-A PRO` is a B550 board, variant A. AMD's `B550A`
   is a separate OEM chipset (AMD-AM4). Only the unhyphenated `B550A` token is the OEM chipset.
5. **ASRock's `A` prefix on AM4.** `AB350 Pro4`, `AB350M`, `Fatal1ty AB350 Gaming K4` mean B350 (LHM-ID
   lines 132-150). LHM also lists `AX370-Gaming K7` and `AX370-Gaming 5` (line 382), meaning X370.
6. **Names with no chipset at all.** `ROG CROSSHAIR VIII HERO` (an X570 board) and `ROG MAXIMUS XI HERO` (a
   Z390 board) carry only a generation numeral (K-ASUSEC line 915, LHM-ID). Return `None`. A small sourced
   model-to-chipset list could cover the common ones later, but must not be guessed from the numeral.
7. **Out-of-scope chipsets that look in-scope.** `ROG ZENITH II EXTREME` (TRX40, LHM-ID line 402), `X399
   Phantom Gaming 6`, `X399 AORUS Gaming 7`. X399/TRX40 are HEDT. They are not in the regex list, so they
   return `None`.
8. **Casing differs between sources for the same board.** The kernel has `ProArt X670E-CREATOR WIFI`
   (K-ASUSEC line 897). LHM has `PROART X670E-CREATOR WIFI` (LHM-ID line 182) and compares case-insensitively.
   Always uppercase before matching.
9. **OEM boards (Dell, HP, Lenovo, Framework) use part numbers.** Dell baseboards report codes like
   `0F6P3V` (Dell XPS 13 9370; secondary, openbenchmarking.org dmidecode search snippet:
   https://openbenchmarking.org/system/1808056-AR-DELLXPS1381/Dell%20XPS%2013%209370/dmidecode). Framework
   reports `FRANMDCP07` and similar (LHM-ID line 852). HP and Lenovo examples: UNVERIFIED (no source opened).
   These have no chipset token, so return `None`, and Warden falls back to findings that need no table.
10. **Placeholder strings.** `To be filled by O.E.M.` (LHM-ID lines 103, 881) and LHM's `Base Board Product
    Name` mean the firmware left the field blank. Return `None` and treat the manufacturer as unknown.
11. **Vendor-name normalization.** MSI may appear as `Micro-Star International Co., Ltd.` or `MSI`, and
    Gigabyte matching is done by prefix in LHM. Match on a normalized prefix, not exact equality, except for
    ASRock (`ASRock`) and ASUS (`ASUSTeK COMPUTER INC.`), where the kernel uses exact matches.

### 3c. Test vectors

Input is `Win32_BaseBoard.Product`. Every string below is a real SMBIOS Product string from the cited source
(Secondary: kernel or LHM source at a pinned commit). The vendor column is the board maker.

| # | Product string | Vendor | Expected chipset | Source (line) |
|---|---|---|---|---|
| 1 | `PRO B850M-A WIFI (MS-7E66)` | MSI | B850 | LHM-ID L724 |
| 2 | `MAG B850 TOMAHAWK WIFI (MS-7E53)` | MSI | B850 | LHM-ID L742 |
| 3 | `B850MPOWER (MS-7E83)` | MSI | B850 | LHM-ID L750 |
| 4 | `PRO B840-P WIFI (MS-7E57)` | MSI | B840 | LHM-ID L714 |
| 5 | `MPG Z890 CARBON WIFI (MS-7E17)` | MSI | Z890 | LHM-ID L704 |
| 6 | `MEG X870E GODLIKE (MS-7E48)` | MSI | X870E | LHM-ID L762 |
| 7 | `B550-A PRO (MS-7C56)` | MSI | B550 (not B550A) | LHM-ID L434 |
| 8 | `ROG STRIX X670E-E GAMING WIFI` | ASUS | X670E | LHM-ID L606 |
| 9 | `ROG STRIX B650E-E GAMING WIFI` | ASUS | B650E | K-ASUSEC L945 |
| 10 | `ROG CROSSHAIR X870E HERO` | ASUS | X870E | K-ASUSEC L927 |
| 11 | `ROG MAXIMUS Z790 HERO` | ASUS | Z790 | K-ASUSEC L939 |
| 12 | `PRIME B650M-A WIFI II` | ASUS | B650 | K-NCT L1320 |
| 13 | `EX-B760M-V5 D4` | ASUS | B760 | K-NCT L1303 |
| 14 | `B550 AORUS ELITE AX V2` | Gigabyte | B550 | K-GBWMI L145 |
| 15 | `B550I AORUS PRO AX` | Gigabyte | B550 | K-GBWMI L149 |
| 16 | `Z690M AORUS ELITE AX DDR4` | Gigabyte | Z690 | K-GBWMI L161 |
| 17 | `B450M DS3H-CF` | Gigabyte | B450 | K-GBWMI L143 |
| 18 | `B650E AORUS ELITE AX ICE` | Gigabyte | B650E | LHM-ID L564 |
| 19 | `A620I AX` | Gigabyte | A620 | LHM-ID L575 |
| 20 | `X870E Taichi` | ASRock | X870E | LHM-ID L803 |
| 21 | `Z790 Nova WiFi` | ASRock | Z790 | LHM-ID L678 |
| 22 | `AB350 Pro4` | ASRock | B350 | LHM-ID L132 |
| 23 | `Fatal1ty AB350 Gaming K4` | ASRock | B350 | LHM-ID L150 |
| 24 | `X670E VALKYRIE` | Biostar | X670E | LHM-ID L626; LHM-SIO L2807 |
| 25 | `B660GTN` | Biostar | B660 | LHM-ID L624; LHM-SIO L2780 |

Negative vectors (expected `None`):

| Product string | Why | Source |
|---|---|---|
| `ROG CROSSHAIR VIII HERO` | X570 board, but no chipset token | K-ASUSEC L915 |
| `ROG ZENITH II EXTREME` | TRX40 (HEDT, out of scope) | LHM-ID L402 |
| `To be filled by O.E.M.` | Placeholder | LHM-ID L103 |
| `FRANMDCP07` | Framework part code | LHM-ID L852 |
| `0F6P3V` | Dell part number (laptop example; OEM desktops use the same style per the Dell results seen, but no desktop dump was opened) | openbenchmarking.org snippet (secondary) |

Strings from the task brief, status:

- `PRO B650M-A WIFI (MS-7D77)`: the model exists on msi.com, and a retailer lists part number `7D77-001R`
  for it (https://youritdelivered.com/msi-7d77-001r-pro-b650m-a-wifi-amd-b650-7d77-001r, secondary). The
  exact SMBIOS string with `(MS-7D77)` is **UNVERIFIED**. It follows MSI's pattern, so it is fine as a parser
  test vector (expected B650), but not as a claim about real firmware.
- `Z790 AORUS ELITE AX`: real Gigabyte model, exact SMBIOS string UNVERIFIED (LHM-ID has `Z790 AORUS PRO X`,
  `Z790 GAMING X AX` and others, line 369 onward). Expected Z790.
- `ROG STRIX X670E-E GAMING WIFI`, `B550 AORUS ELITE AX V2`, `X870E Taichi`: verified above (#8, #14, #20).

---

## 4. Gaps worth a follow-up

1. Separate AMD statement on memory overclocking for A320/A520 (AMD-AM4 has a single overclocking column).
2. Biostar BIOS menu names (EXPO/XMP, ReBAR, Above 4G, PBO): needs a Biostar BIOS manual with a text layer.
   The X670E VALKYRIE manual is over 10 MB and was not read.
3. The NZXT SMBIOS manufacturer string, and HP and Lenovo baseboard Product examples.
4. ASUS Intel menu path for Above 4G Decoding (read an ASUS Intel 800-series BIOS manual).
5. Whether Intel ever states a guaranteed graphics-slot generation per chipset tier (none found; currently
   "up to").
6. Re-check sections 1b and 1d when AMD or Intel publish a new desktop chipset page (rumored AMD X970E and
   Intel 900 series).
