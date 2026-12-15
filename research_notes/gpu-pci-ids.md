# GPU PCI device IDs: desktop discrete cards (AMD RDNA 2-4, NVIDIA Ampere/Ada/Blackwell, Intel Arc)

Researched 2026-12-14. Read-only research for the offline hardware knowledge table.
Windows reports the adapter as `PCI\VEN_xxxx&DEV_yyyy&SUBSYS_ssssvvvv&REV_rr`. This file maps `DEV_yyyy` (and for AMD, `REV_rr`) to chip and architecture.

## Sources (row keys)

| Key | Source | Notes |
|---|---|---|
| P | PCI ID Repository, `pci.ids` v2.2, file header `Version: 2026.12.14`: https://pci-ids.ucw.cz/v2.2/pci.ids (browse: https://pci-ids.ucw.cz/read/PC/1002, /10de, /8086) | Community-maintained; gives chip codename + product names. |
| L | libdrm `amdgpu.ids` (device id + revision id -> marketing name): https://gitlab.freedesktop.org/mesa/drm/-/raw/main/data/amdgpu.ids | Used by Mesa/Linux to name AMD cards. Authoritative for revision splits. |
| K-A | Linux kernel `amdgpu_drv.c` PCI table: https://raw.githubusercontent.com/torvalds/linux/master/drivers/gpu/drm/amd/amdgpu/amdgpu_drv.c | RDNA 2 ids listed per chip; RDNA 3+ use a class-based catch-all (see below). |
| M-A | Mesa `amd_family.h` (chip -> GFX level / RDNA gen): https://gitlab.freedesktop.org/mesa/mesa/-/raw/main/src/amd/common/amd_family.h | |
| N | NVIDIA Linux driver 620.73.04 README, Appendix "Supported NVIDIA GPU Products": https://download.nvidia.com/XFree86/Linux-x86_64/620.73.04/README/supportedchips.html | Official; lists device id per product, no codename. |
| K-N | Linux nouveau `nvkm/engine/device/base.c` (codename -> family GA100/AD100/GB20x): https://raw.githubusercontent.com/torvalds/linux/master/drivers/gpu/drm/nouveau/nvkm/engine/device/base.c | |
| I | Intel dGPU docs, i915 table: https://dgpu-docs.intel.com/legacy/supported-hardware/i915-driver-gpus.html and Xe table: https://dgpu-docs.intel.com/legacy/supported-hardware/xe-driver-gpus.html | Official Intel; id, name, architecture, codename. |
| K-I | Linux kernel `include/drm/intel/pciids.h`: https://raw.githubusercontent.com/torvalds/linux/master/include/drm/intel/pciids.h | Groups DG2 ids by die (G10/G11/G12) and BMG (G21 + others). |

Fetch problems: the Intel support article 000005520 has no device ids (only support product ids). The non-legacy dgpu-docs URLs are a meta-refresh to the `legacy/` pages above. WebFetch returned empty for dgpu-docs (JS-heavy). The raw HTML via curl had the tables.

"Both" in the Source column means the row is confirmed by two independent sources. "P only" means only pci.ids has it. Treat those as lower confidence.

---

## AMD (vendor 0x1002)

Codename to architecture (M-A): Navi 21/22/23/24 = GFX10.3 = **RDNA 2**. Navi 31/32/33 = GFX11 = **RDNA 3**. GFX1200 ("Radeon 9060") / GFX1201 ("Radeon 9070") = GFX12 = **RDNA 4**. pci.ids calls these Navi 44 / Navi 48.

### RDNA 2 (RX 6000)

| Dev id | Chip | Arch | Products (rev id -> name, from L) | Source |
|---|---|---|---|---|
| 73A5 | Navi 21 | RDNA 2 | C0 RX 6950 XT | P, L, K-A |
| 73AF | Navi 21 | RDNA 2 | C0 RX 6900 XT | P, L, K-A |
| 73BF | Navi 21 | RDNA 2 | C0 RX 6900 XT; C1 RX 6800 XT; C3 RX 6800 | P, L, K-A |
| 73DF | Navi 22 | RDNA 2 | C0 RX 6750 XT; C1/C5 RX 6700 XT; DF/FF RX 6700; D5/E5 RX 6750 GRE 12GB; C2/C3 RX 6800M, CF RX 6700M (mobile) | P, L, K-A |
| 73EF | Navi 23 | RDNA 2 | C1 RX 6650 XT; C0 RX 6800S, C2 RX 6700S, C3 RX 6650M, C4 RX 6650M XT (mobile) | P, L, K-A |
| 73FF | Navi 23 | RDNA 2 | C1 RX 6600 XT; C7 RX 6600; CF RX 6600 LE; DF RX 6750 GRE 10GB; C3 RX 6600M, CB RX 6600S (mobile) | P, L, K-A |
| 7424 | Navi 24 | RDNA 2 | 00 RX 6300 | P, L, K-A |
| 743F | Navi 24 | RDNA 2 | C1 RX 6500 XT; C7/D7 RX 6400; others mobile (6500M, 6550M, 6450M, 6300M, 6550S) | P, L, K-A |

Kernel chip-family names (K-A): Navi 21 = SIENNA_CICHLID (0x73A0-0x73BF), Navi 22 = NAVY_FLOUNDER (0x73C0-0x73DF), Navi 23 = DIMGREY_CAVEFISH (0x73E0-0x73FF), Navi 24 = BEIGE_GOBY (0x7420-0x743F). Workstation ids in these ranges (73A1/73A2/73A3/73AB/73AE, 73E1/73E3, 7421-7423) are RDNA 2 Pro/V-series cards and are not listed above.

### RDNA 3 (RX 7000)

| Dev id | Chip | Arch | Products (rev id -> name, from L) | Source |
|---|---|---|---|---|
| 744C | Navi 31 | RDNA 3 | C8 RX 7900 XTX; CC RX 7900 XT; CE RX 7900 GRE; CF RX 7900M (mobile) | P, L |
| 747E | Navi 32 | RDNA 3 | C8 RX 7800 XT; FF RX 7700 XT; DB RX 7700; D8 RX 7800M (mobile) | P, L |
| 7480 | Navi 33 | RDNA 3 | CF RX 7600; C0 RX 7600 XT; C2 RX 7650 GRE; 00 Pro W7600; C1 RX 7700S, C3 RX 7600S, C7 RX 7600M XT (mobile) | P, L |
| 7499 | Navi 33 | RDNA 3 | C0 RX 7400; C1 RX 7300; 00 Pro W7400 | P, L |
| 749F | Navi 33 | RDNA 3 | "Radeon RX 7500" (P only). No entry in L. UNVERIFIED product name. | P only |

Also Navi 33: 7481 ("Steam Machine", rev C7 per L, not an add-in card), 7483 (RX 7600M, mobile). Navi 31/32 workstation ids: 7448, 7449, 744A, 744B, 745E, 7460, 7461, 7470.

### RDNA 4 (RX 9000)

| Dev id | Chip | Arch | Products (rev id -> name, from L) | Source |
|---|---|---|---|---|
| 7550 | Navi 48 (Mesa: GFX1201) | RDNA 4 | C0 RX 9070 XT; C3 RX 9070; C2 RX 9070 GRE | P, L |
| 7551 | Navi 48 | RDNA 4 | C0 Radeon AI PRO R9700; C1 AI PRO R9700S; C8 AI PRO R9600D (workstation) | P, L |
| 7590 | Navi 44 (Mesa: GFX1200) | RDNA 4 | C0 RX 9060 XT; C1 RX 9060 XT LP; C7 RX 9060; CF RX 9050; DF RX 9050 4GB | P, L |

---

## NVIDIA (vendor 0x10DE)

Codename prefix to architecture (K-N): GA10x = card type GA100 = **Ampere**. AD10x = AD100 = **Ada Lovelace**. GB20x = GB20x = **Blackwell**. The codename for each id comes from P. N confirms the id-to-product pairing. The NVIDIA README has no rows split by revision. Its sub-rows are split by subsystem id and are mobile OEM entries only.

### Ampere (RTX 30, desktop)

| Dev id | Chip | Products | Source |
|---|---|---|---|
| 2203 | GA102 | RTX 3090 Ti | Both (P, N) |
| 2204 | GA102 | RTX 3090 | Both |
| 2205 | GA102 | RTX 3080 Ti 20GB | P only. UNVERIFIED as a retail product. |
| 2206 | GA102 | RTX 3080 | Both |
| 2207 | GA102 | RTX 3070 Ti (GA102 variant) | Both |
| 2208 | GA102 | RTX 3080 Ti | Both |
| 220A | GA102 | RTX 3080 12GB (N: "RTX 3080") | Both |
| 2216 | GA102 | RTX 3080 LHR | Both |
| 2414 | GA103 | RTX 3060 Ti | Both |
| 2482 | GA104 | RTX 3070 Ti | Both |
| 2484 | GA104 | RTX 3070 | Both |
| 2486 | GA104 | RTX 3060 Ti | Both |
| 2487 | GA104 | RTX 3060 | Both |
| 2488 | GA104 | RTX 3070 LHR | Both |
| 2489 | GA104 | RTX 3060 Ti LHR | Both |
| 248C / 248D / 248E | GA104 | RTX 3070 Ti / 3070 / 3060 Ti | P only |
| 24C7 | GA104 | RTX 3060 8GB | Both |
| 24C8 | GA104 | RTX 3070 GDDR6X | P only |
| 24C9 | GA104 | RTX 3060 Ti GDDR6X | Both |
| 2501 | GA106 | RTX 3060 | P only |
| 2503 | GA106 | RTX 3060 | Both |
| 2504 | GA106 | RTX 3060 LHR | Both |
| 2507 | GA106 | RTX 3050 | Both |
| 2508 | GA106 | RTX 3050 OEM | Both |
| 2509 | GA106 | RTX 3060 12GB Rev. 2 | P only |
| 2544 | GA106 | RTX 3060 | Both |
| 2582 | GA107 | RTX 3050 (P: 8GB) | Both |
| 2583 | GA107 | RTX 3050 4GB | P only |
| 2584 | GA107 | RTX 3050 (P: 6GB) | Both |

### Ada Lovelace (RTX 40, desktop)

| Dev id | Chip | Products | Source |
|---|---|---|---|
| 2684 | AD102 | RTX 4090 | Both |
| 2685 | AD102 | RTX 4090 D | Both |
| 2689 | AD102 | RTX 4070 Ti SUPER (AD102 variant) | Both |
| 2682 | AD102 | "RTX 4090 Ti" | P only. UNVERIFIED (never a retail product as far as N shows). |
| 2687 | AD102 | RTX 4080 (AD102 variant) | P only |
| 2702 | AD103 | RTX 4080 SUPER | Both |
| 2703 | AD103 | RTX 4080 SUPER | P only |
| 2704 | AD103 | RTX 4080 | Both |
| 2705 | AD103 | RTX 4070 Ti SUPER | Both |
| 2709 | AD103 | RTX 4070 (AD103 variant) | Both |
| 2782 | AD104 | RTX 4070 Ti | Both |
| 2783 | AD104 | RTX 4070 SUPER | Both |
| 2786 | AD104 | RTX 4070 | Both |
| 2788 | AD104 | RTX 4060 Ti (AD104 variant) | Both |
| 2803 | AD106 | RTX 4060 Ti | Both |
| 2805 | AD106 | RTX 4060 Ti 16GB | Both |
| 2808 | AD106 | RTX 4060 (AD106 variant) | Both |
| 2882 | AD107 | RTX 4060 | Both |

### Blackwell (RTX 50, desktop)

| Dev id | Chip | Products | Source |
|---|---|---|---|
| 2B85 | GB202 | RTX 5090 | Both |
| 2B87 | GB202 | RTX 5090 D | Both |
| 2B8C | GB202 | RTX 5090 D v2 | Both |
| 2C02 | GB203 | RTX 5080 | Both |
| 2C05 | GB203 | RTX 5070 Ti | Both |
| 2C09 | GB203 | RTX 5070 (GB203 variant) | Both |
| 2F04 | GB205 | RTX 5070 | Both |
| 2F06 | GB205 | RTX 5060 (GB205 variant) | Both |
| 2F02 | GB205 | "RTX 5070 SUPER" | P only. Not in N 620.73.04. UNVERIFIED. |
| 2D04 | GB206 | RTX 5060 Ti | Both |
| 2D05 | GB206 | RTX 5060 | Both |
| 2D83 | GB207 | RTX 5050 | Both |

---

## Intel (vendor 0x8086)

Architecture (I): Alchemist = **Xe-HPG**. Battlemage = **Xe2** (Intel's table says "Xe2"). The die grouping (G10/G11/G12, G21) comes from K-I.

| Dev id | Chip (K-I) | Arch | Products | Source |
|---|---|---|---|---|
| 56A0 | DG2-G10 | Xe-HPG (Alchemist) | Arc A770 | I, K-I, P |
| 56A1 | DG2-G10 | Xe-HPG (Alchemist) | Arc A750 | I, K-I, P |
| 56A2 | DG2-G10 | Xe-HPG (Alchemist) | Arc A580 | I, K-I, P |
| 56A5 | DG2-G11 | Xe-HPG (Alchemist) | Arc A380 | I, K-I, P |
| 56A6 | DG2-G11 | Xe-HPG (Alchemist) | Arc A310 | I, K-I, P |
| 56BE / 56BF | DG2-G10 (E = embedded) | Xe-HPG (Alchemist) | Arc A750E / A580E | K-I, P |
| 56BA / 56BB | DG2-G11 (embedded) | Xe-HPG (Alchemist) | Arc A380E / A310E | I, K-I, P |
| 56B1 / 56B3 | DG2-G11 / DG2-G12 | Xe-HPG (Alchemist) | Arc Pro A40/A50 / Arc Pro A60 (workstation) | I, K-I, P |
| E20B | BMG-G21 | Xe2 (Battlemage) | Arc B580 | I, K-I, P |
| E20C | BMG-G21 | Xe2 (Battlemage) | Arc B570 | I, K-I, P |
| E211 / E212 | BMG-G21 | Xe2 (Battlemage) | Arc Pro B60 / Arc Pro B50 (workstation) | I, K-I, P |
| E222 / E223 | Battlemage G31 (P) | Xe2 (Battlemage) | Arc Pro B65 / Arc Pro B70 (workstation) | I, K-I (in INTEL_BMG_IDS), P |

Other BMG ids in the kernel with no product name: E202, E209, E20D, E210, E216 (G21), E220, E221 (non-G21). pci.ids also lists E215. These are UNVERIFIED products. DG2 mobile ids (5690-5697) and Panther Lake "Arc B390/B370" (B080-B087) are mobile or integrated. Do not confuse B080-B087 with Battlemage desktop cards. They are Xe3 integrated graphics (I).

---

## Ambiguity notes

1. **AMD: one id covers several products, split by revision id.** 7550 = RX 9070 XT (rev C0), RX 9070 (C3), RX 9070 GRE (C2). 744C = 7900 XTX (C8) / XT (CC) / GRE (CE). 73BF = 6900 XT (C0) / 6800 XT (C1) / 6800 (C3). 7590 = 9060 XT (C0) / 9060 (C7) / 9050 (CF). Use `REV_xx` from the hardware id for the product name. The device id alone is enough for chip and architecture. Desktop and mobile parts also share ids (73DF, 73EF, 73FF, 743F, 7480).
2. **NVIDIA: one product spans several ids and chips.** Example: RTX 5070 = 2F04 (GB205) and 2C09 (GB203). RTX 4070 = 2786 (AD104) and 2709 (AD103). RTX 3060 = five ids across GA104 and GA106. Map by id, never by product name. NVIDIA does not use revision ids to split products in its README.
3. **pci.ids-only entries** are marked "P only". Those marked UNVERIFIED (2205, 2682, 2F02, 749F name, unnamed BMG ids) may be engineering samples, cancelled SKUs or regional or new parts. The architecture is still safe (the codename prefix is unambiguous), but the product name should not be shown as fact.
4. Ids outside these tables (new SKUs) will appear over time. pci.ids is updated daily. libdrm `amdgpu.ids` and the NVIDIA README update with each release.

## How to identify architecture robustly

- **AMD.** RDNA 2 ids fall in the kernel's per-chip ranges 0x73A0-0x73FF and 0x7420-0x743F (K-A). For RDNA 3 and later, the Linux kernel no longer lists ids. It binds any vendor-0x1002 display-class device to `CHIP_IP_DISCOVERY` and reads the GPU's IP versions from the hardware (K-A). So an offline table needs exact ids. Observed so far (P, L): RDNA 3 = 0x744x-0x749x (Navi 31/32/33), RDNA 4 = 0x7550/0x7551/0x7590. 0x74Ax-0x74Bx and 0x75Ax-0x75Bx are Instinct (CDNA) parts in the same numeric neighbourhood. So do not use broad ranges. Use the exact-id table, with "unknown AMD GPU" as the fallback. GFX level per chip: M-A.
- **NVIDIA.** Desktop ids cluster by chip: GA102 0x22xx, GA103/GA104 0x24xx, GA106/GA107 0x25xx (Ampere). AD102 0x26xx, AD103 0x27[0-1]x, AD104 0x27[8-F]x, AD106 0x28[0-7]x, AD107 0x28[8-F]x (Ada). GB202 0x2Bxx, GB203 0x2Cxx, GB206/GB207 0x2Dxx, GB205 0x2Fxx (Blackwell) (P). Every id observed in 0x2200-0x25FF is Ampere, 0x2600-0x28FF is Ada, and 0x2B00-0x2FFF is Blackwell (excluding 0x22xx-0x2Fxx HD-audio function ids, which live on a different PCI function). This holds in P, but it is an observation, not an NVIDIA guarantee. Use a range fallback only to label the architecture, flagged as inferred. The authoritative architecture is the chip's PMC_BOOT_0 value (0x17x Ampere, 0x19x Ada, 0x1Bx Blackwell, per K-N), which is not readable from user mode on Windows.
- **Intel.** Alchemist desktop/workstation = 0x56A0-0x56BF (DG2, K-I). Battlemage = 0xE20x-0xE22x (BMG, K-I). Note that 0xB08x "Arc B3x0" is Panther Lake integrated graphics, not Battlemage (I).
- **General.** Match on the vendor id first (1002 / 10DE / 8086), then the exact device id. Store the codename and architecture per id. Store the AMD product name per (id, rev). Keep an "unknown, vendor X" fallback rather than guessing. Refresh from P, L and N when updating the table.
