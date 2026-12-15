# Restart to firmware setup, BitLocker state without admin, Inno Setup version

Research date: 2026-12-14. Read-only: no firmware variable was written and nothing was restarted. Local checks were read-only calls on a reference PC (Windows 11 Pro), noted as "Local check".

Source key (cited as [Sn] below):

- [S1] shutdown command: https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/shutdown
- [S2] InitiateShutdownW: https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-initiateshutdownw
- [S3] SetFirmwareEnvironmentVariableExW: https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setfirmwareenvironmentvariableexw
- [S4] GetFirmwareEnvironmentVariableExW: https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwareenvironmentvariableexw
- [S5] GetFirmwareType: https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwaretype
- [S6] FIRMWARE_TYPE: https://learn.microsoft.com/en-us/windows/win32/api/winnt/ne-winnt-firmware_type
- [S7] "Modify firmware environment values" user right: https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/security-policy-settings/modify-firmware-environment-values
- [S8] "Shut down the system" user right: https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/security-policy-settings/shut-down-the-system
- [S9] How UAC works: https://learn.microsoft.com/en-us/windows/security/application-security/application-control/user-account-control/how-it-works
- [S10] UEFI 2.10 spec, Boot Manager (globally defined variables): https://uefi.org/specs/UEFI/2.10/03_Boot_Manager.html
- [S11] UEFI 2.10 spec, Runtime Services (OsIndications bits): https://uefi.org/specs/UEFI/2.10/08_Services_Runtime_Services.html
- [S12] Boot to UEFI mode or legacy BIOS mode: https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/boot-to-uefi-mode-or-legacy-bios-mode
- [S13] Distinguishing fast startup from wake-from-hibernation: https://learn.microsoft.com/en-us/windows-hardware/drivers/kernel/distinguishing-fast-startup-from-wake-from-hibernation
- [S14] Win32_EncryptableVolume: https://learn.microsoft.com/en-us/windows/win32/secprov/win32-encryptablevolume
- [S15] BitLocker overview / device encryption: https://learn.microsoft.com/en-us/windows/security/operating-system-security/data-protection/bitlocker/
- [S16] BitLocker recovery overview: https://learn.microsoft.com/en-us/windows/security/operating-system-security/data-protection/bitlocker/recovery-overview
- [S17] BitLocker FAQ: https://learn.microsoft.com/en-us/windows/security/operating-system-security/data-protection/bitlocker/faq
- [S18] BitLocker countermeasures: https://learn.microsoft.com/en-us/windows/security/operating-system-security/data-protection/bitlocker/countermeasures
- [S19] BitLocker operations guide: https://learn.microsoft.com/en-us/windows/security/operating-system-security/data-protection/bitlocker/operations-guide
- [S20] Suspend-BitLocker: https://learn.microsoft.com/en-us/powershell/module/bitlocker/suspend-bitlocker
- [S21] manage-bde protectors: https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/manage-bde-protectors
- [S22] Device encryption in Windows (Microsoft Support): https://support.microsoft.com/en-us/windows/device-encryption-in-windows-cf7e2b6f-3e70-4882-9532-18633605b7df
- [S23] Microsoft Q&A, BitLocker shell property empty on IoT LTSC: https://learn.microsoft.com/en-us/answers/questions/5959260/system-volume-bitlockerprotection-shell-property-r
- [S24] Inno Setup 6 what's new: https://jrsoftware.org/files/is6-whatsnew.htm
- [S25] Inno Setup 6.2 what's new: https://jrsoftware.org/files/is6.2-whatsnew.htm
- [S26] Inno Setup 7 what's new (also carries 6.3/6.4 history): https://jrsoftware.org/files/is7-whatsnew.htm
- [S27] Inno Setup download page: https://jrsoftware.org/isdl.php
- [S28] CVE-2025-15595 record (CVE.org API): https://cveawg.mitre.org/api/cve/CVE-2025-15595
- [S29] CVE-2025-15595 at NVD: https://nvd.nist.gov/vuln/detail/CVE-2025-15595
- [S30] jrsoftware/issrc security tab: https://github.com/jrsoftware/issrc/security

---

## 1. Restart into UEFI firmware setup

### 1.1 `shutdown /r /fw`

- `/fw`: "Combining this option with a shutdown option causes the next restart to go to the firmware user interface." [S1] So it goes with `/r` (or `/s`). `shutdown /a /fw` clears a pending boot-to-firmware request [S1].
- `/t` is not required. The default timeout is **30 seconds**, and **any `/t` greater than 0 implies `/f`**, which force-closes apps without warning [S1]. So `/r /fw` alone gives a 30-second countdown and then force-closes apps. Use `/t 0` to restart now without the implied force, or show a longer timeout to the user, knowing that apps get force-closed.
- Privilege: the documented requirement is only the "Shut down the system" user right [S1]. **Gap in the docs:** asking for a boot to firmware means writing the `OsIndications` firmware variable (1.3), and that write needs SE_SYSTEM_ENVIRONMENT_NAME [S3], which only Administrators hold [S7]. The page doesn't say whether `/fw` needs elevation. Expect `shutdown /r /fw` to fail with access denied when unelevated, and run it from the elevated helper. (Not tested here, because testing would restart the PC.)
- Undocumented: what `/fw` does on a legacy-BIOS boot or on firmware that doesn't support the request.

### 1.2 InitiateShutdownW

- Documented flags: SHUTDOWN_FORCE_OTHERS 0x1, FORCE_SELF 0x2, RESTART 0x4, POWEROFF 0x8, NOREBOOT 0x10, GRACE_OVERRIDE 0x20, INSTALL_UPDATES 0x40, RESTARTAPPS 0x80, HYBRID 0x200 [S2]. **None of them is for firmware.** No documented flag means "SHUTDOWN_RESTART plus boot to firmware". The documented API route is two steps: write `OsIndications` (1.3), then call `InitiateShutdownW(NULL, msg, 0, SHUTDOWN_RESTART, reason)`.
- Privilege: "the calling thread must have the SE_SHUTDOWN_NAME privilege ... By default, users can enable the SE_SHUTDOWN_NAME privilege on the computer they are logged onto" [S2]. On client PCs the right's default holders are Administrators, Backup Operators and **Users** [S8]. So a standard, unelevated token holds SeShutdownPrivilege, but it's **disabled**. Turn it on with AdjustTokenPrivileges before the call, or you get ERROR_ACCESS_DENIED [S2].
- Pitfalls [S2]:
  - A grace period above 0 needs SHUTDOWN_FORCE_SELF, or the call returns ERROR_INVALID_PARAMETER.
  - A reason code of 0 is logged as an unplanned shutdown and can make shutdown slower, so pass a planned SHTDN_REASON_*.
  - Success means only that the request was accepted. Apps or the system can still cancel the shutdown.
- Local check: even in an elevated session, both SeShutdownPrivilege and SeSystemEnvironmentPrivilege show as "Disabled" in `whoami /priv`. So the helper must enable each one it uses.

### 1.3 OsIndications through SetFirmwareEnvironmentVariableExW

- Variable: `OsIndications` in the EFI global namespace `{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}`, with attributes NV+BS+RT [S10]. In [S3] terms that is `VARIABLE_ATTRIBUTE_NON_VOLATILE|BOOTSERVICE_ACCESS|RUNTIME_ACCESS` = 0x7.
- Bit: `EFI_OS_INDICATIONS_BOOT_TO_FW_UI = 0x0000000000000001` [S11]. The OS sets it to ask the firmware to stop at its UI on the next boot. The firmware should clear the bit after acting on it, so the UI doesn't appear again on later boots [S11].
- Safe write: read the current `OsIndications` with GetFirmwareEnvironmentVariableExW, OR in bit 0, and write back 8 bytes. Other bits may already be set. Note that size 0 deletes the variable [S3].
- Privilege: "To write a firmware environment variable, the user account ... must have the SE_SYSTEM_ENVIRONMENT_NAME privilege" [S3]. Reading needs the same privilege [S4]. The right's default holder on client computers is **Administrators** only [S7]. The UAC standard-user token strips administrative privileges [S9], so an unelevated process never has it. **The elevated helper must do this**, and must enable the privilege first.
- Local check: an elevated process that hadn't enabled the privilege got error 1314 (ERROR_PRIVILEGE_NOT_HELD) reading `OsIndicationsSupported`.
- Minimum OS for the Ex functions and for GetFirmwareType is Windows 8 [S3][S5]. Warden's floor is 10.0.14393, so these are always available.

### 1.4 Telling beforehand whether boot-to-firmware is supported

1. **GetFirmwareType** returns FirmwareTypeUnknown, FirmwareTypeBios ("booted in legacy BIOS mode") or FirmwareTypeUefi ("booted in UEFI mode") [S5][S6]. Its page lists no privilege requirement [S5].
   - Local check: returned 2 (Uefi) from a process with no admin group and no SeSystemEnvironmentPrivilege (`runas /trustlevel:0x20000`).
   - **This is the unelevated gate:** offer the button only when it returns Uefi.
2. **OsIndicationsSupported** (attributes BS+RT, recreated by the firmware on every boot, read-only to the OS) has bit 0 set when the firmware supports BOOT_TO_FW_UI [S10][S11]. Reading it needs SE_SYSTEM_ENVIRONMENT_NAME [S4], so only the helper can check it. This is the definitive check. Run it in the helper just before the write, and refuse with a clear message if bit 0 is clear.
3. **Other unelevated signals.** I found nothing documented beyond GetFirmwareType. The WinPE-only `PEFirmwareType` registry value [S12] only says UEFI or BIOS, like GetFirmwareType. "Settings > Recovery > Advanced startup > Troubleshoot > Advanced options > UEFI Firmware settings" is the Windows UI for the same request [S12]. Microsoft doesn't document when Windows hides that tile.
   - Out of bounds, not recommended: NtQuerySystemInformation boot-environment classes are undocumented.

### 1.5 Legacy BIOS and CSM

- Firmware variables "are not supported on a legacy BIOS-based system". Set/GetFirmwareEnvironmentVariableEx "will always fail" there, and also when Windows was installed in legacy mode on a machine that supports both (CSM). They fail with ERROR_INVALID_FUNCTION [S3][S4].
- [S3] documents a probe: call with an empty name and a zero GUID. ERROR_INVALID_FUNCTION means legacy. A firmware error such as ERROR_NOACCESS means UEFI. The probe also needs the privilege, so GetFirmwareType is the simpler unelevated test.
- On legacy or CSM boots, Warden can't restart into setup. Tell the user to press the vendor key at power-on (Esc, Del, F1, F2, F10, F11, F12) [S12].
- Related: TPM 2.0 isn't supported in Legacy/CSM mode, and switching a legacy install to UEFI stops it booting without MBR2GPT [S15].

### 1.6 Fast Startup

- Fast Startup applies to shutdown, not restart. `shutdown /hybrid` "must be used with the /s option" [S1]. Since Windows 8, InitiateShutdown "always initiate[s] a full system shutdown if the SHUTDOWN_HYBRID flag is absent" [S2].
- Fast Startup means hibernating the kernel image and loading Hiberfil.sys on the next start [S13]. A restart with `/r` or SHUTDOWN_RESTART doesn't do that.
- So **Windows Fast Startup doesn't affect this feature**. It matters only when the user tries to reach setup by pressing a key after a normal Shut down.
- The firmware's own "fast boot" (skipping POST key handling) isn't covered by [S11]. BOOT_TO_FW_UI is the documented way around it.

### Recommendation

The elevated helper should take one request, "restart to firmware setup", and do this:

1. Check that GetFirmwareType is Uefi.
2. Enable SeSystemEnvironmentPrivilege.
3. Read `OsIndicationsSupported` and refuse if bit 0 is clear.
4. Read `OsIndications`, OR in bit 0, and write it back with attributes 0x7.
5. Enable SeShutdownPrivilege.
6. Call `InitiateShutdownW(NULL, msg, 0, SHUTDOWN_RESTART, SHTDN_REASON_MAJOR_OTHER|SHTDN_REASON_MINOR_OTHER|SHTDN_REASON_FLAG_PLANNED)`.
7. If the shutdown call fails, clear bit 0 again.

The UI gates the button on GetFirmwareType only. Prefer this over spawning `shutdown.exe /r /fw /t 0`: it's the same result with explicit error codes and no implied `/f` (if shutdown.exe is used, `/t 0` is required to avoid the implied force). The privilege needed is administrator (SeSystemEnvironmentPrivilege). The shutdown alone could be done unelevated, but the firmware request can't.

---

## 2. BitLocker and device-encryption state of C: without admin

### 2.1 Win32_EncryptableVolume needs admin

The class page says "You must have administrator privileges" to use its methods [S14]. Its namespace is `Root\CIMV2\Security\MicrosoftVolumeEncryption`. In [S23], a standard user got Access Denied (0x80041003) from it. Changing BitLocker settings on OS and fixed drives needs Administrators membership [S17].

### 2.2 Shell property System.Volume.BitLockerProtection (unelevated)

- Key: PKEY_Volume_BitLockerProtection = `{2D15A9A1-A556-4189-91AD-027458F11A07}`, 1717, type VT_I4, display name "BitLocker status".
- **Microsoft Learn has no reference page with its values.** `props-system-volume-bitlockerprotection` returns 404 under both `/windows/shell/properties/` and `/windows/win32/properties/`. The values below come from Windows' own property schema.
- Local check: values read through `PSGetPropertyDescriptionByName` and then `IPropertyDescription::GetEnumTypeList` on Windows 11:

| Value | Schema label |
|---|---|
| (empty) | No value. Treat as unknown. |
| 1 | On |
| 2 | Off |
| 3 | Encrypting |
| 4 | Decrypting |
| 5 | Suspended |
| 6 | Locked |
| 7 | Not encryptable |
| 8 | Waiting for activation |

- These match the Control Panel states documented in [S19]: On, Off, Suspended, and Waiting for Activation ("enabled with a clear protector key and requires further action to be fully protected").
- How to read it: `SHCreateItemFromParsingName(L"C:\\")`, then `IShellItem2::GetProperty(PKEY_Volume_BitLockerProtection)`. From script: `Shell.Application`, `.NameSpace(17).ParseName('C:\').ExtendedProperty('System.Volume.BitLockerProtection')`.
- Local check: C: returned a value from the table from an elevated process, and from a `runas /trustlevel:0x20000` process with no admin group and no special privileges. That process still ran at High integrity, so this isn't a true medium-integrity standard-user test. Re-check from a real standard account or the unelevated Warden UI.
- Caveat: one report [S23] says a standard user on Windows 11 IoT Enterprise LTSC 26100 got VT_EMPTY, even though the same code returns 1 on Pro and Enterprise. Treat empty as "unknown", never as "off".
- Mapping for Warden findings:
  - 1 = protected.
  - 5 = suspended. Firmware changes won't cause recovery, but the volume key sits on disk in the clear [S17].
  - 3 or 4 = conversion in progress. Defer firmware advice until it finishes.
  - 8 = encrypted but not protected (clear key).
  - 2 or 7 = nothing to protect.
  - 6 = locked (not expected for C: while Windows runs).

### 2.3 Device encryption (Home)

- "Device encryption is available on all Windows versions" [S15]. Microsoft Support says it's on devices "including those running Windows Home" [S22]. Full BitLocker management needs Pro, Enterprise or Education [S15][S22].
- Since Windows 11 24H2, the DMA and HSTI/Modern Standby prerequisites are removed, so more devices qualify [S15].
- After OOBE the drive is encrypted with a **clear key**, "the equivalent of standard BitLocker suspended state". The clear key is removed only when the recovery key is backed up: to Entra ID or AD, or when an administrator signs in with a Microsoft account. "If a device uses only local accounts, then it remains unprotected even though the data is encrypted" [S15].
- Device encryption uses the same BitLocker volume state, so the same shell property applies.
- Practical reading for Home PCs:
  - 8 (Waiting for activation) = local-account device encryption. Firmware changes won't trigger recovery.
  - 1 (On) = recovery key is in the user's Microsoft account. Firmware changes can trigger recovery.
- `msinfo32` shows "Device Encryption Support: Meets prerequisites" [S15]. That's a UI check, not an API.

### 2.4 Firmware changes that trigger BitLocker recovery

From the recovery overview's list of examples [S16]:

- Turning off, disabling, deactivating or clearing the TPM
- Hiding the TPM from the OS
- TPM self-test failure
- A new motherboard or TPM
- A BIOS/UEFI firmware upgrade
- Modifying the PCRs in the TPM validation profile
- Changes to the boot manager
- PXE boot
- Turning off preboot USB support (USB-key setups)
- CD/DVD before the hard drive in the boot order
- **On TPM 1.2**, changing the boot device order

**Correction to the brief:** that page doesn't name Secure Boot or CSM. Those come from other Microsoft pages:

- **Secure Boot:**
  - "By default, BitLocker provides integrity protection for Secure Boot by utilizing the TPM PCR[7] measurement" [S18].
  - BitLocker can't bind to PCR 7 when Secure Boot is disabled or unsupported [S17].
  - Manual or non-Microsoft Secure Boot database updates need a suspend first [S17].
  - So turning Secure Boot off or on, or resetting its keys, changes PCR7. Expect recovery unless BitLocker is suspended (inferred from [S17][S18]).
- **Firmware and boot settings in general:**
  - The integrity check fails on "changing any boot configuration settings" and on changes to "the BIOS, UEFI firmware, ... option ROM, or other early boot components" [S17].
  - TPM-only protection enters recovery "if BitLocker detects changes to the BIOS or UEFI configuration" [S18].
  - Boot order "typically affects the system measurement ... a change in boot order will cause a prompt for the BitLocker recovery key" [S17].
- **CSM:**
  - TPM 2.0 isn't supported in Legacy/CSM mode, and devices with TPM 2.0 "must have their BIOS mode configured as native UEFI only" [S15].
  - Turning on CSM usually means Secure Boot is off, which changes PCR7 (inference from [S15][S17]; no page states it directly).
- **XMP, PBO and other tuning options:** no Microsoft page lists them. They fall under "BIOS or UEFI configuration" in [S18]. On PCR7-bound systems they're usually not measured into PCR7, but Warden can't know the binding unelevated. `manage-bde -protectors -get C:` reports "Uses Secure Boot for integrity validation" [S17], and it needs admin.

### 2.5 Suspend before firmware changes (RebootCount)

- `Suspend-BitLocker -MountPoint C: [-RebootCount n]`, where n is 0 to 15 [S20]:
  - Without it, n = 1 and protection resumes after the next restart.
  - 0 suspends until `Resume-BitLocker` is run.
  - "You might suspend BitLocker protection for firmware upgrades or system updates."
- Equivalent: `manage-bde -protectors -disable C: -rc n` (0 to 15) [S21].
- The recovery overview says "initiating recovery can be avoided by temporarily suspending BitLocker protection". If suspended, BitLocker "automatically resumes protection when the device is rebooted, unless a reboot count is specified" [S16].
- On resume, BitLocker "will reseal the encryption key to the new values of the measured components that changed" [S17]. A suspend with the default count of 1, followed by restart, firmware changes and the boot into Windows, reseals to the new firmware state.
- While suspended, the key "is available in the clear" [S20]. Keep the count low: 1 per firmware trip, or 2 if the user expects to go back in.
- Needs admin [S17], so it's a helper action.
- On Entra-joined devices, resume waits up to 60 seconds for a network connection to back up the key, and may not resume if the backup fails [S17].
- Not verified: whether the BitLocker PowerShell module and manage-bde exist on Home. Probe for them in the helper rather than assuming.

### Recommendation

- **Unelevated:** read PKEY_Volume_BitLockerProtection on C: through IShellItem2 (no admin, no WMI). Treat empty as unknown.
- If the value is 1, warn before any firmware restart, and offer a helper-side `Suspend-BitLocker -RebootCount 1` (or `manage-bde -protectors -disable C: -rc 1`). Make sure the user has their recovery key (the Microsoft account page for Home).
- If the value is 5 or 8, say the drive isn't currently protected, and don't suspend.

---

## 3. Inno Setup

### 3.1 Versions as of December 2026

- **Latest 6.x: 6.7.4, released 2026-10-28** [S24].
- **Inno Setup 7 is now the recommended line:**
  - 7.1.1, released 2026-10-28, is marked "Recommended" on the download page [S27].
  - 7.2.0 preview 1 (2026-11-23) is not for production [S27].
  - 7.x history: 7.0.0-beta 2026-05-18, 7.0.2 2026-07-13, 7.1.0 2026-08-12, 7.1.1 2026-10-28 [S26].
- 6.x is still patched: 6.7.4 backports fixes from 7. No end-of-support date is published [S24].

### 3.2 Security fixes since 6.2.1

- **CVE-2025-15595:** "Privilege escalation via dll hijacking in Inno Setup 6.2.1 and ealier versions."
  - Affected ≤ 6.2.1, fixed in 6.2.2 ("Update to 6.2.2 or later").
  - CNA NCSC-FI, published 2026-03-03, CVSS 4.0 5.7 Medium [S28]. Secondary sources report the NVD score as CVSS 3.1 7.8 High [S29]; the NVD page didn't render when fetched.
  - Vendor notes [S25]:
    - 6.2.1 (2022-04-14): "further help protect against potential DLL preloading attacks" under SYSTEM.
    - 6.2.2 (2023-02-15): "further help protect against potential DLL preloading attacks."
- **Anything newer:** no other Inno Setup CVE found in CVE/NVD searches, and the issrc repo has no published GitHub security advisories and no SECURITY.md [S30]. Later hardening shipped as defense-in-depth without CVEs:
  - 6.3.0 (2024-06-09): more DLL preloading protection. Sign Tool output is always logged. New `signcheck` flag [S26].
  - 6.3.3: improved ASLR support [S26].
  - 6.4.0 (2025-01-09): encryption moved to XChaCha20 and PBKDF2-HMAC-SHA256. All internal MD5/SHA-1 use replaced with SHA-256 [S26].
  - 6.4.2: new code-signing certificate [S26].

### 3.3 What 6.5, 6.6 and 6.7.x changed

- **6.5.0 (2025-08-12)** [S24]:
  - Temp: under SYSTEM, GetTempPath2 returns a private directory. The notes call this defense-in-depth, not a fix for a known vulnerability.
  - Signing: signature verification protected against TOCTOU. The compiler now verifies more precompiled files (Setup.e32, SetupLdr.e32). New `[Files] Hash` parameter. `issigverify` can't be combined with sign or signonce; use `signcheck`.
- **6.6.0 (2025-11-11)** [S24]:
  - Temp names now use 10 random base-36 digits (was 5), generated with BCryptGenRandom.
  - Uninstall uses a random temp directory name.
  - Fixes a theoretical race where the temp directory could be swapped for a junction or symlink ("not aware of any way to practically exploit").
- **6.6.1:** new `notimestamp` flag [S24].
- **6.7.0 (2026-01-06)** [S24]:
  - Setup and Uninstall enable Windows' **RedirectionGuard** on their own processes by default (Windows 11 and Windows 10 22H2). It blocks traversal of junctions and symlinks "created by unprivileged users (or any non-elevated processes)".
  - New `/NOREDIRECTIONGUARD` and `/REDIRECTIONGUARD` switches.
- **6.7.1, 6.7.2:** nothing security-labelled. 6.7.2 says 7 installs side by side [S24].
- **6.7.3 (2026-05-26):** the example script loads powershell.exe by absolute path "for security reasons" [S24]. Doesn't affect Warden.
- **DLL preloading** in 6.5 to 6.7: no new items. The last ones were 6.3.0 and 6.2.x [S24][S25][S26].

### 3.4 What 6.7.4 fixes (2026-10-28) [S24]

1. **RedirectionGuard leaking into child processes.** Since 6.7.0, every child process inherited the mitigation, "which wasn't as documented". Children started with the user's non-elevated credentials (`[Run]` with `runasoriginaluser` or `postinstall`) no longer inherit it.
   - It's still inherited when Setup didn't request elevation (PrivilegesRequired=lowest); the notes say a future Inno Setup 7 will address that.
   - Setup doesn't, and never did, enable RedirectionGuard for the installed app.
2. **Pascal Script COM bug.** A COM object or variant array passed to an Automation method was released one time too many, which could cause access violations (seen with MSXML after a September 2026 Windows update).

**Why 1 matters for Warden:**

- `installer/warden.iss` line 62 launches `{app}\warden.exe` with `postinstall nowait skipifsilent runasoriginaluser`, and line 28 is `PrivilegesRequired=admin`. Built with 6.7.0 to 6.7.3, the first Warden run after install inherits RedirectionGuard. It then refuses to traverse user-created junctions and symlinks, so it behaves differently from a launch from Start. That could show up as a confusing first-run-only bug, for example with redirected or junctioned user folders or game libraries.
- With 6.7.4 and PrivilegesRequired=admin, it no longer inherits.
- Warden's `[Code]` doesn't use COM Automation, so fix 2 doesn't matter here.

Fixes in 7.1.1 that **are not in 6.7.4** [S24][S26]:

- Crafted .cab/.vhd/.vhdx/.vmdk archive extraction could open a file outside the archive folder. Warden doesn't extract archives.
- The compiler again errors when a `[Files]` entry installs a DLL from your own System folder to `{sys}`. Warden doesn't do this.
- The note that Uninstall and Setup's temporary self-copies are unsigned unless `SignTool` (or at least `SignedUninstaller=yes`) is set. Relevant once Warden signs releases.

### 3.5 Recommendation

- **Raise the guard to 6.7.4:** `#if VER < EncodeVer(6, 7, 4)` with the error text "6.7.4 or later". It's worth doing: a one-line change that fixes real, documented misbehaviour in exactly Warden's `runasoriginaluser` launch, with no script changes.
- Update the line 4 to 7 comment to add "RedirectionGuard no longer inherited by the runasoriginaluser launch (6.7.4)".
- Don't move to Inno Setup 7 now. 7 is recommended upstream, and it's where new fixes land first, but migration has real changes:
  - SetupArchitecture / x64 defaults
  - `TimeStampsInUTC=yes` by default
  - `AppVerName` default
  - Extended-length paths in logs
  - Compil32 renamed to ISIDE
  - Removed EnableFsRedirection [S26]
  - The relevant 7-only fixes don't touch Warden's script today.
- Plan the 7.x move as its own task, ideally alongside code signing (SignTool / SignedUninstaller). Keep a `VER` guard there too.
