# If something goes wrong

Warden saves the original value before it changes anything, so most changes
can be put back from inside Warden. This page covers how, what Warden can't
undo, and what to do if Warden itself won't start.

## Undo one change

- **Optimize > Tweaks**: switch the setting back. The power plan, corrections
  and retired settings have a **Revert** button instead.
- **Optimize > Debloat**: press **Restore** on a service or policy.
- **History**: every change is listed with its original and new value. Press
  **Restore** on the entry.

If you're not sure which change caused a problem, undo the most recent ones
first, one at a time, and check after each.

## Undo everything

**Overview > Revert everything** undoes every change Warden has in effect:
tweaks and corrections, DNS, startup apps, per-game CPU priorities, graphics
preferences, and the Debloat services and policies. It needs administrator
permission for machine-wide changes; Windows asks once.

When it finishes it tells you what was undone and anything it left. Some
settings (network adapter settings, Debloat services and policies, for
example) take effect again only after a restart; Warden names the ones that
are waiting. Use **Restart**, not Shut down: with Fast Startup, shutting down
doesn't fully restart Windows.

If Windows or a driver update changed one of Warden's settings since you
applied it, Diagnostics lists it (0.9.0 and later). Two ways to go on:

- **Keep the newer value:** press **Restore** on the change in History.
  Warden leaves the newer value alone, tells you so, and drops the original it
  had saved. **Forget** in Diagnostics only stops the reminder and keeps the
  saved original.
- **Get back the value from before Warden:** don't press Restore yet. Press
  **Re-apply** in Diagnostics first, then **Restore** in History. Debloat
  settings have no Re-apply: set the value from before Warden in Windows
  yourself.

## What undo does not cover

- **Apps removed in Debloat.** Warden records the removal in History, but
  can't put the app back: reinstall it from the Microsoft Store (the link is
  in the item's details). Removing an app also deletes that app's local data.
  A few apps Microsoft has retired (for example Cortana and Skype) can't be
  reinstalled at all; Warden says so before you confirm.
- **Resolution and refresh rate changes.** These aren't part of Revert
  everything. Change them back on Gaming & Display > Resolution and refresh
  rate, or in Windows' display settings. Each new mode is kept only if you
  confirm it within 15 seconds; closing Warden before that also puts the old
  mode back. If the old mode couldn't be put back, Overview offers it.
- **Windows repairs** (**Repair system files** and **Repair the component
  store** on System > Windows health). Windows replaces its own damaged
  files; that can't be undone.
- **Game priorities Warden can't confirm as its own.** If a per-game CPU
  priority no longer holds the value Warden wrote, Revert everything lists it
  and leaves it alone.
- **Changes other programs made.** Warden only undoes its own changes. If
  another optimizer or tweak script changed settings, Warden's Diagnostics
  may point some of them out and explain how to change them back in
  Windows, but it has no backup of what they were before.
- **Deleted benchmark imports.** You can import the CSV again.

## Use a System Restore point

A restore point is Windows' own safety net, separate from Warden's backups. It
can roll back drivers, updates and system settings.

- Warden can ask Windows for one before applying a profile (**Create a
  System Restore point first** on Optimize > Profiles), asks for one before
  changing a Debloat service or policy (not before removing an app), and has **Create a restore point…** on System > Windows
  health.
- By default, Windows makes at most one restore point in 24 hours this way.
  If one was made in the last 24 hours, Windows skips the new one without an
  error. Warden's Windows health page shows when that happened.
- Restore points work only while System Protection is on for the system
  drive. Warden's Windows health page says if it's off.

To use one: search the Start menu for **Create a restore point**, choose
**System Restore…**, pick a point from before the problem, and follow the
steps. If Windows won't start, hold **Shift** while choosing **Restart**, then
**Troubleshoot > Advanced options > System Restore**.

## If Warden won't start

If Warden stopped with an internal error, it saved a note named `crash.txt`
in its data folder. Your changes and backups are kept. Reopen Warden; if it
keeps failing, open a [bug report](https://github.com/wardenpc/warden/issues/new/choose)
and paste the note.

## Uninstalling

Use **Revert everything** first if you want Windows back as it was. If
changes are still in effect when you uninstall, the uninstaller asks:

- **Yes**: undo all of them now, then uninstall (recommended).
- **No**: keep them and uninstall. They stay as they are, and you can change
  them back in Windows yourself.
- **Cancel**: don't uninstall.

From 0.9.1 it also stops to warn you in four cases. Choose
**No** there if you want to undo changes in Warden first:

- `warden.exe` is missing, for example because an antivirus removed it
  (install Warden again to undo changes);
- `warden.exe` changed since it was installed (the same applies);
- it couldn't check whether changes are still in effect;
- it runs as another administrator than the account that is signed in
  (someone typed a different account's password). It can't undo that
  account's changes then.

It then asks whether to delete Warden's saved data (settings, History and
backups). If you kept any changes, keep the data: the backups are what let a
reinstalled Warden undo them. While Warden is making a change in another
account on the PC, the backups in `%ProgramData%\Warden` stay either way, and
the uninstaller says so.

A silent uninstall (`/SILENT` or `/VERYSILENT`) asks nothing and undoes
nothing. Changes stay in effect and Warden's data is kept, with a note
`Warden was uninstalled - changes still in effect.txt` in
`%LOCALAPPDATA%\Warden`. To undo them, install Warden again and choose
**Revert everything** on Overview.

## Where Warden keeps its data

| Folder | What's in it | Who can change it |
| --- | --- | --- |
| `%LOCALAPPDATA%\Warden` | Settings, History, profiles, benchmarks, backups of per-user changes, `crash.txt` | You and programs you run |
| `%ProgramData%\Warden` | Backups of machine-wide changes (registry, power plan, network adapters, DNS, game priorities) | Windows and administrators only; you can read it |

Settings > About shows the data folder's path. Don't edit or delete these
files by hand while changes are in effect: without the backups, Warden can't
put things back.
