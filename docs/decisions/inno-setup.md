# Inno Setup version for release builds

Status: **recommendation** (2026-12-14).

Evidence: `research_notes/firmware-restart-bitlocker-inno.md`, section 3, which cites the Inno Setup 6
and 7 change logs (https://jrsoftware.org/files/is6-whatsnew.htm and
https://jrsoftware.org/files/is7-whatsnew.htm).

## Where things stand

- The development PC has **Inno Setup 6.7.3** (from `unins000.exe` and `whatsnew.htm` in
  `%LOCALAPPDATA%\Programs\Inno Setup 6`; `ISCC.exe` carries no version resource).
- `installer/warden.iss` refuses to build with anything older than 6.7.3 (audit D4).
- The latest 6.x is **6.7.4** (2026-10-28). Inno Setup 7.1.1 came out the same day and is now the line
  the project recommends, but 6.x is still patched. No end-of-support date is published.
- The only published CVE, CVE-2025-15595 (DLL hijacking, 6.2.1 and earlier), was fixed in 6.2.2. No
  later CVE or GitHub advisory was found.

## Why 6.7.4 matters for Warden

Since 6.7.0, Setup turns on Windows' RedirectionGuard for itself. Before 6.7.4, every program Setup
started also inherited it, which the change log calls a bug. Warden's installer starts Warden at the
end of setup ("Launch Warden", `[Run]` with `postinstall runasoriginaluser`, `warden.iss` line 62). Built
with 6.7.0 to 6.7.3, that first Warden refuses to follow junctions and symbolic links that the user
created. A Warden started from Start or the desktop doesn't. A user with a junctioned folder could see
something on the first run that never happens again.

**Severity: low.** The inherited mitigation makes that first run stricter, not less safe, and
Warden's own folder checks don't rely on following user links. It is a behaviour difference, not a
security hole. Nobody has seen it in Warden yet; this is from the change log, not reproduced.

## Recommendation

1. Install **Inno Setup 6.7.4** from https://jrsoftware.org/isdl.php when convenient. It
   is a developer tool on the build PC only.
2. After that, raise the guard in `installer/warden.iss` to `EncodeVer(6, 7, 4)` with the message
   "6.7.4 or later". Note "RedirectionGuard no longer inherited by the post-install launch (6.7.4)" in
   the comment. This is a one-line change and needs no script changes. **Not done yet**: with 6.7.3
   installed it would stop the installer from building here.
3. Don't move to Inno Setup 7 for 0.7.0. The fixes that are only in 7.1.1 (crafted archives, DLLs
   into `{sys}`, unsigned uninstaller copies) don't touch Warden's script. Plan the move as its own
   task alongside code signing, since signing changes the installer build anyway.

If 6.7.4 isn't installed before release, 0.7.0 ships built with 6.7.3. That is a known limitation (the
first-run difference above), not a blocker.
