# Known issues

Things you might run into with Warden, and what to do about each. If your
problem isn't here, see the [FAQ](FAQ.md), [If something goes wrong](recovery.md)
or [SUPPORT.md](../SUPPORT.md).

## Installing and starting

- **"Windows protected your PC" when you run the installer.** Warden isn't
  code-signed yet, so SmartScreen warns about each new version. Check the
  SHA-256 first (the [FAQ](FAQ.md) shows how), then choose **More info > Run
  anyway**.
- **Smart App Control blocks Warden.** On PCs where Smart App Control is on
  (enforcing), Windows blocks unsigned apps it doesn't recognise and offers no
  way to run them. Warden can't run there until it's signed, and it won't ask
  you to turn Smart App Control off.
- **Warden's window doesn't open.** Warden needs working graphics (OpenGL 2.0
  or later) for its window. Over some Remote Desktop sessions, without a
  graphics driver, or while a driver is being installed, Windows can't provide
  that. From 0.9.0 Warden shows a message explaining this; older versions close
  with no message. Update or reinstall your graphics driver, or start Warden on
  the PC itself with the screen on.
- **Only tested on Windows 11.** Warden is built for Windows 10 1607 or later,
  but it has only been tested on Windows 11.
- **Warden can't save if its own folder was moved with a junction.** If
  `%LOCALAPPDATA%\Warden` is a junction or symbolic link to another place,
  Warden refuses to save there and says the folder "is a link or junction to
  another location", so nothing can redirect what it writes. Settings, History
  and changes that need a saved backup don't work until it's a normal folder
  again: close Warden, delete the link, and move the real folder back.

## After you apply changes

- **A Windows or driver update undid a change.** Updates sometimes put
  settings back. From 0.9.0, Diagnostics lists tweaks and Debloat settings
  that are no longer in place, with Forget and, for tweaks, Re-apply. It doesn't check DNS,
  startup apps, game priorities or graphics preferences.
- **No restore point was made.** Windows makes at most one restore point in 24
  hours this way and skips the new one without an error. See
  [Use a System Restore point](recovery.md#use-a-system-restore-point).
- **Some things aren't undone by Revert everything:** removed apps (and their
  local data), resolution and refresh rate changes, and the two Windows
  repairs. The full list is in [What undo does not cover](recovery.md#what-undo-does-not-cover).

## Settings other tools changed

Warden only reports these; it doesn't change them for you. Each card on
Diagnostics explains how to put the setting back.

- **IPv6 turned off, Microsoft servers blocked in the hosts file, Windows
  folders missing from PATH, Store or Gaming Services removed.** These are
  common after "debloat" and "anti-telemetry" tools, and can stop Windows
  Update, Store downloads, Game Pass or installed tools from working. From
  0.9.0 Overview shows how many such settings it found.
