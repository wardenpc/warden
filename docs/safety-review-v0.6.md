# Safety review: v0.6

Scope: every capability added in v0.6, checked against the project's boundaries:

- no game process enumeration or inspection, no game memory access or runtime manipulation;
- no DLL injection, API hooks or input interception;
- no interaction with anti-cheat processes, services or drivers, and no anti-cheat evasion;
- no disabling of security protections for performance, and never suggesting it;
- no undocumented kernel manipulation or unsupported interfaces, no third-party kernel drivers;
- no always-on monitoring, telemetry or services;
- every change backed up and undoable, or, where Windows can't undo it, offered only with a
  confirmation that says so.

**Verdict: all v0.6 capabilities meet the boundaries.** A source scan finds no process enumeration or
handles (`OpenProcess`, `CreateToolhelp32Snapshot`, `EnumProcesses`), memory access
(`Read/WriteProcessMemory`), injection (`CreateRemoteThread`, `VirtualAllocEx`, `QueueUserAPC`), hooks
(`SetWindowsHookEx`) or driver loading (`CreateService`, `NtLoadDriver`). `DeviceIoControl` appears only for
documented, read-only storage queries on volumes and drives (below).

## Read-only capabilities

| Capability | What it reads | Notes |
|---|---|---|
| Hardware checks (CPU topology, power plan limits, memory, PCIe, drives, display path) | `GetLogicalProcessorInformationEx`, power API, SMBIOS/WMI, SetupAPI device properties, `IOCTL_STORAGE_QUERY_PROPERTY` and related documented storage IOCTLs | No SPD or SMBus access (would need a kernel driver). Values Windows can't report are shown as unavailable, never guessed. |
| Windows health checks | Service and Windows Update event logs, pending-restart registry markers, System Protection state, restore point events 8194/8212 | Read-only. |
| Event log history | Kernel-Power, BugCheck, WHEA, display driver (TDR) and disk events, last 30 days | Read-only. |
| Memory integrity / VBS state | `Win32_DeviceGuard` | Reported as context only. Warden never recommends turning a security protection off. |
| Driver history and rollback availability | Installed driver versions; `pnputil /enum-drivers /format xml` (read-only) | Warden never installs, removes or rolls back drivers; it points to Device Manager. Same-name devices are tracked as one set, so they can't create false "driver changed" findings. |
| Network checks | Adapter link speed and error counters, Wi-Fi signal and band (WLAN API) | Read-only. |
| Investigations | System-wide PDH counters at 1 Hz, for 1 to 60 minutes the user starts | Nothing per process: GPU engine counters are deliberately not used because Windows names them by process id. Stops by itself; no background recording. |
| Folder check | Which volume and drive a user-picked folder is on | Nothing inside the folder is listed or read. |
| Benchmarks, Test a change, Scenario history | Frame-time CSV files the user exported from PresentMon or CapFrameX | Warden never launches, controls or watches those tools or the game. Capture times come from the file name the tool chose, checked against the file's saved time. |
| Sensor logs | HWiNFO CSV or CapFrameX JSON files the user recorded | Read once, only a summary kept. Warden never reads sensors itself and loads no driver. |
| Network report history | Warden's own report data | Local files only. MAC addresses and the user's own adapter and gateway addresses aren't stored. |

## Capabilities that change something

| Capability | What changes | Mechanism | Undo |
|---|---|---|---|
| Processor corrections (boost, maximum state, efficiency preference) | Values of the active power plan, back to Windows' defaults | Documented power API (the values Control Panel's advanced power settings change) | Original value backed up first; read back after writing; any failure writes the original back. Revert, History, Revert everything. |
| TRIM correction | `DisableDeleteNotify` back to enabled | Registry value | Backed up; undoable like any tweak. |
| Page file correction | `PagingFiles` back to system-managed | Registry value | Backed up; undoable. Takes effect after restart. |
| Graphics card for a program | `HKCU\...\DirectX\UserGpuPreferences`, `GpuPreference=2;` for a user-picked exe | The value Windows Settings writes | Backed up as a registry entry; undoable. The program is never opened, run or inspected. |
| Display resolution and refresh rate | The mode of one display | `ChangeDisplaySettingsExW`: tested with `CDS_TEST`, applied dynamically, saved only on Keep | 15-second countdown puts the old mode back unless the user keeps it, also when the window is hidden. A pending-change marker is offered (never applied) on the next start if Warden exits mid-change. Rotated displays are refused. GPU vendor settings are never changed. |
| Restore points | A new System Restore point, on request | Windows' own restore point creation | Managed by Windows. |
| Windows repairs | Windows component store and system files | `Repair-WindowsImage -RestoreHealth`, `sfc /scannow` | Can't be undone, so offered only after a check found damage, run only after a confirmation that says so, with admin rights, and recorded in History. |
| Storage speed test | A temporary file on the chosen drive | File created with delete-on-close | Windows deletes it even if Warden stops. |

## Testing practice

Every change path is tested with fakes (no real registry, power plan, display or Windows repair is touched
by the test suite; the real display API panics under `cfg(test)`). Real round trips run only in the admin
test harness against scratch objects (a copied power plan, never the active one). On-screen checks use a
scratch data folder; the real `%LOCALAPPDATA%\Warden` was only ever read. The one change made on real
hardware, with the maintainer's approval, was a display mode change on Display 2 that the countdown reverted.

## Known limits

- Anti-cheat compatibility can't be guaranteed by any tool; Warden keeps to documented interfaces and
  never touches games, which keeps the risk low.
- Capture start times rely on the capture tools' file naming, measured on real files; renamed
  files simply get no time. Sensor logs that cover less than 80% of a run are refused.
- The display Keep paths ("Keep", "Keep until restart") are covered by tests with a fake display but have
  not been exercised on real hardware.
