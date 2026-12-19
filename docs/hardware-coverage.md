# Hardware coverage

What Warden knows about specific hardware, where that knowledge comes from, and how sure it is.
Last updated 2026-12-17 (knowledge catalogue version 5, generated 2026-12-17, for Warden 0.9.0).

Warden works on any 64-bit Windows 10 (1607 or later) or Windows 11 PC. Everything on this page is
**extra** knowledge: hardware that isn't listed still gets every tweak, diagnostic and benchmark
feature. What it misses is the hardware-specific detail, such as the exact BIOS menu path for your
board or your graphics card's chip name.

## How sure each fact is

**In the app**, every fact about your hardware is labelled:

| Label | Meaning |
|---|---|
| **Exact** | Read directly from Windows (for example the processor maker, or the graphics card's PCI vendor ID). |
| **Inferred** | Worked out from other facts, for example the chipset from the board's model name. Usually right, never stated as fact. |
| **Suspected** | A weaker guess, shown as one. |
| **Unverified** | Seen only in secondary sources. Shown with a warning. |

**On this page**, catalogue entries (boards, menu paths, keys) also have a source status:

| Status | Meaning |
|---|---|
| **From the manual** | Taken from the maker's own manual or documentation, with the page number where there is one. |
| **Confirmed** | From the manual **and** checked on a real PC by the maintainer or a user (see [Help confirm your board](#help-confirm-your-board)). |

No board is **Confirmed** yet. That's the first thing users can help with. (The app doesn't show this status yet; it's tracked here.)

## Motherboards (98 boards, 6 platforms)

For these boards Warden's BIOS guide gives recovery steps from the board's own manual: how to
clear the CMOS, safe boot where the board has it, and BIOS Flashback where the board has a flash
button. Boards not listed still get the general guide for their brand and platform (below).

| Platform | Chipset | Brand | Board | Flashback | Source |
|---|---|---|---|---|---|
| AM4 | B450 | ASRock | B450 Steel Legend | no | [manual](https://download.asrock.com/Manual/B450%20Steel%20Legend.pdf) |
| AM4 | B450 | ASRock | B450M Pro4 | no | [manual](https://download.asrock.com/Manual/B450M%20Pro4.pdf) |
| AM4 | B450 | ASUS | ROG STRIX B450-F GAMING II | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/SocketAM4/ROG_STRIX_B450-F_GAMING_II/E17112_ROG_STRIX_B450-F_GAMING_II_UM_WEB.pdf) |
| AM4 | B450 | ASUS | TUF GAMING B450-PLUS II | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/SocketAM4/TUF_GAMING_B450-PLUS_II/E17223_TUF_GAMING_B450-PLUS_II_UM_print_updated091620.pdf) |
| AM4 | B450 | Gigabyte | B450M DS3H | no | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b450m-ds3h_e_1101.pdf) |
| AM4 | B450 | Gigabyte | B450M DS3H WIFI | no | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b450m-ds3h-wifi-v3_1503_e.pdf) |
| AM4 | B450 | MSI | B450 TOMAHAWK MAX | yes | [manual](https://download.msi.com/archive/mnu_exe/mb/E7C02v1.5.pdf) |
| AM4 | B450 | MSI | B450 TOMAHAWK MAX II | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/M7C02v3.1-ASIA.pdf) |
| AM4 | B450 | MSI | B450-A PRO MAX | yes | [manual](https://download.msi.com/archive/mnu_exe/mb/B450-APROMAX.pdf) |
| AM4 | B550 | ASRock | B550 Steel Legend | no | [manual](https://download.asrock.com/Manual/B550%20Steel%20Legend.pdf) |
| AM4 | B550 | ASRock | B550M Pro4 | no | [manual](https://download.asrock.com/Manual/B550M%20Pro4.pdf) |
| AM4 | B550 | ASUS | ROG STRIX B550-F GAMING WIFI II | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/SocketAM4/ROG_STRIX_B550-F_GAMING_WIFI_II/E18592_ROG_STRIX_B550-F_GAMING_WI-FI_II_UM_WEB.pdf) |
| AM4 | B550 | Gigabyte | B550 AORUS ELITE AX | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b550-aorus-elite-ax_e.pdf) |
| AM4 | B550 | MSI | B550-A PRO | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/B550-APRO.pdf) |
| AM4 | B550 | MSI | MAG B550 TOMAHAWK | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/MAGB550TOMAHAWK.pdf) |
| AM4 | X570 | ASRock | X570 Steel Legend | no | [manual](https://download.asrock.com/Manual/X570%20Steel%20Legend.pdf) |
| AM4 | X570 | ASUS | TUF GAMING X570-PLUS | no | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/SocketAM4/TUF_GAMING_X570-PLUS/E15235_TUF_GAMING_X570-PLUS_UM_WEB.pdf) |
| AM4 | X570 | Gigabyte | X570 AORUS ELITE | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_x570-aorus-elite-wifi_1002_e_v1.pdf) |
| AM4 | X570 | MSI | MAG X570 TOMAHAWK WIFI | yes | [manual](https://download.msi.com/archive/mnu_exe/mb/E7C84v1.1.pdf) |
| AM5 | B650 | ASRock | B650 Steel Legend WiFi | yes | [manual](https://download.asrock.com/Manual/B650%20Steel%20Legend%20WiFi.pdf) |
| AM5 | B650 | ASRock | B650M Pro RS (also B650M Pro RS WiFi) | yes | [manual](https://download.asrock.com/Manual/B650M%20Pro%20RS.pdf) |
| AM5 | B650 | ASRock | B650M-HDV/M.2 | yes | [manual](https://download.asrock.com/Manual/B650M-HDVM.2.pdf) |
| AM5 | B650 | ASUS | ROG STRIX B650-A GAMING WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/Socket%20AM5/ROG%20STRIX%20B650-A%20GAMING%20WIFI/E20268_ROG_STRIX_B650-A_GAMING_WIFI_UM_WEB.pdf) |
| AM5 | B650 | ASUS | TUF GAMING B650-PLUS WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/Socket%20AM5/TUF%20GAMING%20B650-PLUS%20WIFI/E21902_TUF_GAMING_B650-PLUS_WIFI_UM_V3_WEB.pdf) |
| AM5 | B650 | ASUS | TUF GAMING B650M-PLUS WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/Socket%20AM5/TUF_GAMING_B650M-PLUS_WIFI/E20197_TUF_GAMING_B650M-PLUS_WIFI_UM_WEB.pdf) |
| AM5 | B650 | Gigabyte | B650 AORUS ELITE AX | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b650-aorus-elite-ax_1204_e.pdf) |
| AM5 | B650 | Gigabyte | B650 EAGLE AX (also B650 EAGLE) | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b650-eagle-ax_1202_e.pdf) |
| AM5 | B650 | Gigabyte | B650 GAMING X AX (also B650 GAMING X) | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b650-gaming-x-series_1502_e.pdf) |
| AM5 | B650 | MSI | B650 GAMING PLUS WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/B650GAMINGPLUSWIFI.pdf) |
| AM5 | B650 | MSI | MAG B650 TOMAHAWK WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/MAGB650TOMAHAWKWIFI.pdf) |
| AM5 | B650 | MSI | MAG B650M MORTAR WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/MAGB650MMORTARWIFI.pdf) |
| AM5 | B650 | MSI | PRO B650-P WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/PROB650-PWIFI.pdf) |
| AM5 | B650 | MSI | PRO B650-S WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/PROB650-SWIFI.pdf) |
| AM5 | B650 | MSI | PRO B650M-A (also PRO B650M-A WIFI) | yes | [manual](https://download.msi.com/archive/mnu_exe/mb/PROB650M-AWIFI.pdf) |
| AM5 | B650E | ASUS | ROG STRIX B650E-F GAMING WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/Socket%20AM5/ROG_STRIX_B650E-F_GAMING_WIFI/E23880_ROG_STRIX_B650E-F_GAMING_WIFI_UM_V4_WEB.pdf) |
| AM5 | B850 | ASRock | B850 LiveMixer WiFi | yes | [manual](https://download.asrock.com/Manual/B850%20LiveMixer%20WiFi.pdf) |
| AM5 | B850 | ASRock | B850 Steel Legend WiFi | yes | [manual](https://download.asrock.com/Manual/B850%20Steel%20Legend%20WiFi.pdf) |
| AM5 | B850 | ASRock | B850M Pro RS (also B850M Pro RS WiFi) | yes | [manual](https://download.asrock.com/Manual/B850M%20Pro%20RS.pdf) |
| AM5 | B850 | ASRock | B850M Steel Legend WiFi | yes | [manual](https://download.asrock.com/Manual/B850M%20Steel%20Legend%20WiFi.pdf) |
| AM5 | B850 | ASRock | B850M-X | yes | [manual](https://download.asrock.com/Manual/B850M-X.pdf) |
| AM5 | B850 | ASUS | ROG STRIX B850-A GAMING WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/SocketAM5/ROG_STRIX_B850-A_GAMING_WIFI/E26438_ROG_STRIX_B850-A_GAMING_WIFI_EM_v3_WEB.pdf) |
| AM5 | B850 | ASUS | ROG STRIX B850-F GAMING WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/SocketAM5/ROG_STRIX_B850-F_GAMING_WIFI/E24372_ROG_STRIX_B850-F_GAMING_WIFI_EM_WEB.pdf) |
| AM5 | B850 | ASUS | TUF GAMING B850-PLUS WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/SocketAM5/TUF_GAMING_B850-PLUS_WIFI/E25809_TUF_GAMING_B850-PLUS_WIFI_UM_V2_WEB.pdf) |
| AM5 | B850 | Gigabyte | B850 AORUS ELITE WIFI7 (also B850 AORUS ELITE WIFI7 ICE) | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b850-aorus-elite-wf7_1103_e.pdf) |
| AM5 | B850 | Gigabyte | B850 EAGLE WIFI6E and B850 GAMING WIFI6 | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b850-eagle-wf6e-gaming-wf6_1004_e.pdf) |
| AM5 | B850 | Gigabyte | B850M GAMING X WIFI6E | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b850m-gx-wf6e_1103_e.pdf) |
| AM5 | B850 | MSI | B850 GAMING PLUS WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/B850GAMINGPLUSWIFI_English.pdf) |
| AM5 | B850 | MSI | MAG B850 TOMAHAWK MAX WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/MAGB850TOMAHAWKMAXWIFI_English.pdf) |
| AM5 | B850 | MSI | MAG B850 TOMAHAWK WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/MAGB850TOMAHAWKWIFI_English.pdf) |
| AM5 | B850 | MSI | PRO B850-P WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/PROB850-PWIFI_English.pdf) |
| AM5 | X870 | ASRock | X870 Steel Legend WiFi | yes | [manual](https://download.asrock.com/Manual/X870%20Steel%20Legend%20WiFi.pdf) |
| AM5 | X870 | ASUS | ROG STRIX X870-A GAMING WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/SocketAM5/ROG_STRIX_X870-A_GAMING_WIFI/E26407_ROG_STRIX_X870-A_GAMING_WIFI_EM_V3_WEB.pdf) |
| AM5 | X870 | ASUS | TUF GAMING X870-PLUS WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/SocketAM5/TUF_GAMING_X870-PLUS_WIFI/E25811_TUF_GAMING_X870-PLUS_WIFI_EM_V2_WEB.pdf) |
| AM5 | X870 | Gigabyte | X870 AORUS ELITE WIFI7 (also X870 AORUS ELITE WIFI7 ICE) | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_x870-aorus-elite-wifi7_1203_e.pdf) |
| AM5 | X870 | MSI | MAG X870 TOMAHAWK WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/MAGX870TOMAHAWKWIFI_English.pdf) |
| AM5 | X870E | ASUS | ROG STRIX X870E-E GAMING WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/SocketAM5/ROG_STRIX_X870E-E_GAMING_WIFI/E26676_ROG_STRIX_X870E-E_GAMING_WIFI_EM_V4_WEB.pdf) |
| AM5 | X870E | MSI | MAG X870E TOMAHAWK WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/MAGX870ETOMAHAWKWIFI_English.pdf) |
| LGA1151 | Z390 | ASRock | Z390 Pro4 | no | [manual](https://download.asrock.com/Manual/Z390%20Pro4.pdf) |
| LGA1151 | Z390 | ASUS | PRIME Z390-A | no | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/LGA1151/PRIME_Z390-A/E15017_PRIME_Z390-A_UM_V2_WEB.pdf) |
| LGA1151 | Z390 | Gigabyte | Z390 AORUS PRO | no | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_z390-aorus-pro_wifi_1001_190708_e.pdf) |
| LGA1151 | Z390 | Gigabyte | Z390 UD | no | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_z390-ud_v2_e.pdf) |
| LGA1200 | B460 | ASRock | B460M Pro4 | no | [manual](https://download.asrock.com/Manual/B460M%20Pro4.pdf) |
| LGA1200 | B460 | Gigabyte | B460M DS3H | no | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b460m-ds3h_e_1003.pdf) |
| LGA1200 | B460 | MSI | MAG B460 TOMAHAWK | no | [manual](https://download.msi.com/archive/mnu_exe/mb/M7C81v1.2-ASIA.pdf) |
| LGA1200 | B560 | ASRock | B560M Pro4 | no | [manual](https://download.asrock.com/Manual/B560M%20Pro4.pdf) |
| LGA1200 | B560 | Gigabyte | B560M DS3H | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b560m-ds3h-ac_e_v1.pdf) |
| LGA1200 | B560 | MSI | MAG B560 TOMAHAWK WIFI | no | [manual](https://download.msi.com/archive/mnu_exe/mb/MAGB560TOMAHAWKWIFI_MAGB560TORPEDO.pdf) |
| LGA1200 | Z490 | ASUS | PRIME Z490-A | no | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/LGA1200/PRIME_Z490-A/E17233_PRIME_Z490-A_UM_V2_WEB.pdf) |
| LGA1200 | Z490 | Gigabyte | Z490 AORUS ELITE | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_z490-aorus-elite-ac_1001_e.pdf) |
| LGA1200 | Z490 | MSI | MAG Z490 TOMAHAWK | no | [manual](https://download.msi.com/archive/mnu_exe/mb/E7C80v1.1.pdf) |
| LGA1700 | B760 | ASRock | B760M PG Lightning | no | [manual](https://download.asrock.com/Manual/B760M%20PG%20Lightning.pdf) |
| LGA1700 | B760 | ASRock | B760M Pro RS | no | [manual](https://download.asrock.com/Manual/B760M%20Pro%20RS.pdf) |
| LGA1700 | B760 | ASUS | PRIME B760M-A WIFI | no | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/LGA1700/PRIME_B760M-A_WIFI/E21693_PRIME_B760M-A_WIFI_UM_WEB.pdf) |
| LGA1700 | B760 | ASUS | ROG STRIX B760-F GAMING WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/LGA1700/ROG_STRIX_B760-F_GAMING_WIFI/E21380_ROG_STRIX_B760-F_GAMING_WIFI_UM_V2_WEB.pdf) |
| LGA1700 | B760 | ASUS | TUF GAMING B760M-PLUS WIFI | no | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/LGA1700/TUF_GAMING_B760M-PLUS_WIFI/E21633_TUF_GAMING_B760M-PLUS_WIFI_UM_WEB.pdf) |
| LGA1700 | B760 | Gigabyte | B760 GAMING X AX (also B760 GAMING X and both DDR4 versions) | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b760-gx-series_1302_e.pdf) |
| LGA1700 | B760 | Gigabyte | B760M DS3H | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b760m-ds3h-series_1304_e.pdf) |
| LGA1700 | B760 | Gigabyte | B760M DS3H (AX and DDR4 variants) (also B760M DS3H AX, B760M DS3H DDR4, B760M DS3H AX DDR4) | no | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b760m-ds3h-series_1304_e.pdf) |
| LGA1700 | B760 | MSI | B760 GAMING PLUS WIFI | no | [manual](https://download-2.msi.com/archive/mnu_exe/mb/B760GAMINGPLUSWIFI.pdf) |
| LGA1700 | B760 | MSI | MAG B760 TOMAHAWK WIFI | no | [manual](https://download.msi.com/archive/mnu_exe/mb/MAGB760TOMAHAWKWIFI.pdf) |
| LGA1700 | B760 | MSI | PRO B760M-A WIFI | no | [manual](https://download.msi.com/archive/mnu_exe/mb/PROB760M-AWIFI.pdf) |
| LGA1700 | Z790 | ASRock | Z790 Pro RS | no | [manual](https://download.asrock.com/Manual/Z790%20Pro%20RS.pdf) |
| LGA1700 | Z790 | ASUS | ROG STRIX Z790-E GAMING WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/LGA1700/ROG_STRIX_Z790-E_GAMING_WIFI/E21883_ROG_STRIX_Z790-E_GAMING_WIFI_UM_V2_draft1.pdf) |
| LGA1700 | Z790 | ASUS | TUF GAMING Z790-PLUS WIFI | no | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/LGA1700/TUF_GAMING_Z790-PLUS_WIFI/E21279_TUF_GAMING_Z790-PLUS_WIFI_UM_WEB.pdf) |
| LGA1700 | Z790 | Gigabyte | Z790 AORUS ELITE AX | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_z790-ae-series_1105_e.pdf) |
| LGA1700 | Z790 | MSI | MAG Z790 TOMAHAWK WIFI | yes | [manual](https://download.msi.com/archive/mnu_exe/mb/MAGZ790TOMAHAWKWIFI.pdf) |
| LGA1700 | Z790 | MSI | PRO Z790-A WIFI | yes | [manual](https://download.msi.com/archive/mnu_exe/mb/PROZ790-AWIFI.pdf) |
| LGA1851 | B860 | ASRock | B860M Pro RS | yes | [manual](https://download.asrock.com/Manual/B860M%20Pro%20RS.pdf) |
| LGA1851 | B860 | ASUS | ROG STRIX B860-F GAMING WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/LGA1851/ROG_STRIX_B860-F_GAMING_WIFI/E26432_ROG_STRIX_B860-F_GAMING_WIFI_EM_v2_WEB.pdf) |
| LGA1851 | B860 | Gigabyte | B860 EAGLE WIFI6E | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_b860-eagle-wifi6e_1007_e.pdf) |
| LGA1851 | B860 | MSI | MAG B860 TOMAHAWK WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/MAGB860TOMAHAWKWIFI_English.pdf) |
| LGA1851 | B860 | MSI | PRO B860M-A WIFI | no | [manual](https://download-2.msi.com/archive/mnu_exe/mb/PROB860M-AWIFI_English.pdf) |
| LGA1851 | Z890 | ASRock | Z890 Pro RS | yes | [manual](https://download.asrock.com/Manual/Z890%20Pro%20RS.pdf) |
| LGA1851 | Z890 | ASUS | PRIME Z890-P | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/LGA1851/PRIME%20Z890-P/E24345_PRIME_Z890-P_EM_WEB.pdf) |
| LGA1851 | Z890 | ASUS | TUF GAMING Z890-PLUS WIFI | yes | [manual](https://dlcdnets.asus.com/pub/ASUS/mb/LGA1851/TUF_GAMING_Z890-PLUS_WIFI/E24160_TUF_GAMING_Z890-PLUS_WIFI_EM_WEB.pdf) |
| LGA1851 | Z890 | Gigabyte | Z890 UD (also Z890 UD WIFI7, Z890 UD WIFI6E) | yes | [manual](https://download.gigabyte.com/FileList/Manual/mb_manual_z890-ud-series_1303_e.pdf) |
| LGA1851 | Z890 | MSI | MAG Z890 TOMAHAWK WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/MAGZ890TOMAHAWKWIFI_English.pdf) |
| LGA1851 | Z890 | MSI | PRO Z890-A WIFI | yes | [manual](https://download-2.msi.com/archive/mnu_exe/mb/PROZ890-AWIFI_English.pdf) |

**BIOS menu paths and keys by brand.** Separately from the boards above, Warden knows how to enter
the BIOS, load defaults and save a profile (32 entries), and the menu paths for the settings in its
BIOS guide, for these brands and platforms:

| Brand | AM4 | AM5 | LGA1700 (12th-14th Gen Core) | LGA1851 (Core Ultra 200S) |
|---|---|---|---|---|
| ASUS | yes | yes | yes | yes |
| MSI | yes | yes | yes | yes |
| ASRock | yes | yes | yes | yes |
| Gigabyte | yes | yes | yes | yes |
| Biostar | partial | partial | no | no |
| NZXT | no | partial | no | no |

Menu paths cover the settings each brand's manuals name clearly: ASUS 8 settings, MSI and Gigabyte 6,
ASRock 5, Biostar and NZXT 2 (memory profile and Resizable BAR). Biostar and NZXT entries are partial
because their full menu names are still missing.

## BIOS settings explained (14)

The BIOS guide is advice only: Warden never changes firmware. It explains these settings, each
with sources, risks and when it applies: BIOS version, memory profile (EXPO or XMP), Resizable BAR,
Precision Boost Overdrive, Curve Optimizer, ASRock Performance Preset, ASUS X3D Core Flex Gaming
Preset, CPPC Dynamic Preferred Cores, Memory Context Restore, Intel Default Settings profile,
processor power limits (PL1 and PL2), Intel 200S Boost, Intel Application Optimization (APO), and
keeping Secure Boot, TPM, virtualization and IOMMU on.

## Prebuilt PCs and laptops

| Maker | What Warden knows | Level |
|---|---|---|
| Dell | How to enter BIOS Setup and the boot menu (tablets too) | From the maker's documentation |
| HP | How to enter the Startup Menu, BIOS Setup (F10) and the boot menu (F9) | From the maker's documentation |
| Lenovo | How to enter BIOS Setup (ThinkPad/ThinkStation F1, desktops F1 with F12 boot menu, IdeaPad differs) | From the maker's documentation |
| Acer | How to enter BIOS Setup (F2) and the F12 boot menu, which must be enabled first | Unverified |
| Samsung | How to enter BIOS Setup (F2) | Unverified |
| Razer | How to enter BIOS Setup and the boot menu | Unverified |
| XMG (Schenker) | How to enter BIOS Setup (F2) | Unverified |

Dell, HP and Lenovo come from their support pages, read directly in 2026-12. The others come from
search summaries or manuals whose pages couldn't be cited in full, and are shown with a warning.
Menus differ by model, so there are no menu paths for prebuilts. Surface and Gigabyte laptops are
left out for now: Windows reports the same maker name for Hyper-V virtual machines and for
Gigabyte motherboards in custom PCs, so Warden couldn't tell them apart.

## Chipsets

Warden recognizes the desktop chipsets of AMD AM4 and AM5 and Intel LGA1700 and LGA1851, and
works out the chipset (and from it the socket) from the board's model name (**Inferred**). Details
and sources: [research_notes/hardware-knowledge-tables.md](../research_notes/hardware-knowledge-tables.md).

## Graphics cards

Warden names the exact chip and architecture from the card's PCI device ID for:

| Maker | Generations |
|---|---|
| AMD | Polaris (RX 400/500), Vega (RX Vega, Radeon VII), RDNA 1 (RX 5000), RDNA 2 (RX 6000), RDNA 3 (RX 7000), RDNA 4 (RX 9000); laptop RX 5000M, 6000M and 7600M where they share the desktop chip's ID |
| NVIDIA | Maxwell (GTX 750, GTX 900), Pascal (GTX 10, MX), Volta (TITAN V), Turing (GTX 16, RTX 20), Ampere (RTX 30), Ada Lovelace (RTX 40), Blackwell (RTX 50); desktop and laptop chips |
| Intel | Arc Alchemist (A-series, laptop A-series M and Arc Pro) and Battlemage (B-series) |

Sources: the PCI ID Repository for the chip; every NVIDIA ID is also in NVIDIA's own driver README
(supported products, legacy list included); AMD products from libdrm's amdgpu.ids; Intel Arc from
Intel's dGPU documentation and the Linux kernel's pciids.h. Older cards (Kepler and earlier,
pre-Polaris Radeon) and some rare IDs are still recognized by maker and name, without the exact
chip. Built-in graphics are never named as a chip, and are told apart from cards as before.
Sources and ambiguities: [research_notes/gpu-pci-ids.md](../research_notes/gpu-pci-ids.md).

**Driver support status.** Only from the graphics maker's own notice, never from the driver's age.
Shown as Informational on Diagnostics and on the Drivers page:

| Cards | What the maker says | Source |
|---|---|---|
| GeForce on Maxwell, Pascal or Volta | Last Game Ready driver October 2025; quarterly security updates through October 2028 | [NVIDIA](https://www.nvidia.com/en-us/geforce/news/gfecnt/20257/mafia-the-old-country-geforce-game-ready-driver/), read 2026-12-17 |
| Radeon RX 400/500, RX Vega, Radeon VII | Listed in a separate Adrenalin package "for Polaris & Vega", not the main one | [AMD 26.12.1 release notes](https://www.amd.com/en/resources/support-articles/release-notes/RN-RAD-WIN-26-12-1-POLARIS-VEGA.html), read 2026-12-17 |

RDNA 1 and newer, Turing and newer and all Intel Arc cards are in the makers' main driver packages,
so nothing is shown for them. Intel's support status for built-in graphics isn't covered (built-in
graphics aren't identified by chip).

## Handhelds

| Device | Recognised from | Source | Level |
|---|---|---|---|
| ASUS ROG Ally (2023) | board name RC71L | ASUS support (model RC71L), Linux asus-wmi.c | From the maker's documentation |
| ASUS ROG Ally X (2024) | board name RC72LA | ASUS support (model RC72LA), Linux asus-wmi.c | From the maker's documentation |
| Lenovo Legion Go (8APU1) | machine type 83E1 | Lenovo PSREF | From the maker's documentation |
| Lenovo Legion Go S (8APU1, 8ARP1) | machine types 83N6, 83L3 | Lenovo PSREF | From the maker's documentation |
| Valve Steam Deck (LCD, OLED) | model Jupiter, Galileo | Linux drm_panel_orientation_quirks.c | Unverified (secondary source) |

On these, the BIOS guide treats the PC like a laptop with the maker's own BIOS (no desktop board
steps, even though the Ally reports ASUS as its board maker, and no memory profile advice: the
memory is on the board), and graphics drivers point to the device maker, because AMD's Adrenalin
release notes say the package doesn't support handheld gaming devices. Not recognised yet: the ROG
Xbox Ally, Legion Go 2 and other handhelds; they get the general laptop treatment.

## Processors

The processor maker is read exactly from Windows. Processor-specific checks are documented with
their sources in [docs/optimizations.md](optimizations.md), including dual-CCD Ryzen X3D (7900X3D,
7950X3D, 9900X3D, 9950X3D), where the High Performance power plan can make games slower. The Ryzen
7 9850X3D is treated as single-CCD, and the Ryzen 9 9950X3D2 (3D V-Cache on both CCDs) as X3D without
that warning; its exact Windows name string is still unconfirmed. Intel Core Ultra 200S Plus
processors (270K Plus, 250K Plus) are included in the 200S Boost guidance.

## Known gaps

These are the most common hardware Warden doesn't have specific knowledge for yet:

- **Boards:** many popular models are covered now, but most budget and regional variants aren't,
  nor are smaller brands. Older Intel boards (LGA1151, LGA1200) have recovery facts only, no menu
  paths.
- **Graphics:** Kepler and older cards; Intel built-in graphics' support status.
- **Prebuilts and laptops:** seven makers, four of them unverified; no Surface or Gigabyte laptops
  yet. Handhelds: five devices; no ROG Xbox Ally or Legion Go 2 yet.
- **No board is Confirmed yet.**

Suggestions and corrections are welcome as GitHub issues.

## Help confirm your board

If your board is listed above, you can move it from **From the manual** to **Confirmed**: open
Warden's BIOS guide, compare what it says with your BIOS, and file a
[Board report](https://github.com/wardenpc/warden/issues/new?template=board-report.yml). It takes a
few minutes, needs no technical knowledge, and nothing is sent automatically: you choose what to
write. Please don't change BIOS settings just to test; reading the menus is enough.