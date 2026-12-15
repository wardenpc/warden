# Restart into the BIOS from Warden

Status: **deferred** (2026-12-14). Nothing was built that writes firmware variables or
restarts the PC. Evidence: `research_notes/firmware-restart-bitlocker-inno.md`, section 1 (Microsoft's
documentation for `shutdown`, `InitiateShutdownW`, `SetFirmwareEnvironmentVariableExW` and
`GetFirmwareType`; the UEFI specification for `OsIndications`).

## What the research found

- Windows has no unprivileged "restart to firmware" call. `shutdown /r /fw` and Windows' own Advanced
  startup both set bit 0 of the UEFI variable `OsIndications` and then restart. Setting a firmware
  variable needs **SeSystemEnvironmentPrivilege**, which only administrators hold. Even the elevated
  token has it disabled until the program turns it on. On this PC, an elevated read without turning
  it on failed with error 1314.
- Writing `OsIndications` doesn't change any BIOS setting. It is a one-time request that the
  firmware clears at the next start. It is still a write to firmware storage (NVRAM), made with
  administrator rights.
- On legacy BIOS or CSM boot (`GetFirmwareType` = Bios) it can't work. The user has to press the
  vendor's key at power-on.

## What 0.7.0 has now

The BIOS guide shows Windows' own route (Settings > System > Recovery > Advanced startup > Restart
now > Troubleshoot > Advanced options > UEFI Firmware Settings), and each vendor's key, from the
manual where Warden has it. This needs no privilege, and Windows asks the user before restarting.

## Options

1. **Keep the written route only (current).** No new privileged code. The cost is a few more clicks
   for the user.
2. **A button that opens Settings > Recovery** (`ms-settings:recovery`). No privilege; Windows still
   does the restart and asks first. It needs a small shell-open helper, which Warden doesn't have
   yet. Low risk.
3. **A "Restart to BIOS" helper request.** The elevated helper checks UEFI, turns on the privilege,
   checks `OsIndicationsSupported` bit 0, sets bit 0 of `OsIndications` and restarts with
   `InitiateShutdownW`; it clears the bit again if the restart call fails. The UI asks for confirmation
   first (unsaved work, BitLocker key). This is the fastest for the user. It adds a new
   administrator operation that writes firmware storage, and it can only be fully tested on real
   hardware (Sandbox has no real firmware variables).

**Recommendation: option 2 for 0.7.0, and option 3 only if it is wanted later**, as its own reviewed
helper request. Option 3 is a new privileged boundary, so it is the maintainer's decision, not a
development default, and it would be tested only on hardware set aside for it.
