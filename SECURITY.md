# Security policy

## Reporting a vulnerability

Please report security problems privately, not in a public issue.

Use GitHub's private vulnerability reporting: on
[github.com/wardenpc/warden](https://github.com/wardenpc/warden), open the
**Security** tab and choose **Report a vulnerability**. This creates a private
security advisory that only you and the maintainer can see.

Please include:

- the Warden version (Settings > About),
- the Windows version and edition,
- what an attacker needs (for example: a standard user account on the same
  PC, a file planted in a folder, a network position),
- steps to reproduce, and what happens compared with what should happen.

You'll get a reply as soon as possible. Please give a reasonable time to fix
the problem before you publish details. Fixes are credited in the changelog
unless you'd rather not be named.

## Supported versions

Only the latest release gets security fixes. Warden is in beta; please
update before reporting.

## Scope

Most interesting to us:

- **The administrator helper** (`warden.exe --helper`): the only part of
  Warden that runs with administrator rights during normal use. Anything that
  lets an unelevated program make it write, delete or run something it
  shouldn't.
- **The installer and uninstaller**, which run elevated: install folder
  checks, the uninstaller's copy-and-verify of `warden.exe`, data deletion.
- **Backups and restore**: anything that makes an elevated Warden write a
  value taken from a file the user (or another unelevated program) controls.
- **Hardware knowledge catalogue updates**: bypassing the ECDSA signature or
  SHA-256 checks, rolling back to an older catalogue, or making Warden send
  information about the PC.

Out of scope: problems that need an attacker who is already an
administrator, settings changes the user chose and confirmed, and anti-cheat
software disliking a Windows setting (please open a normal issue for that).

## Security model in brief

- The Warden window always runs as the signed-in user. Changes that need
  administrator rights go to a small helper started through Windows' normal
  prompt. It accepts only Warden's own listed changes with values from each
  setting's allowed set, and ends when Warden closes, after 5 idle minutes,
  or after 30 minutes. It never reads per-user files, except once to set
  aside records left by Warden versions before 0.7. See
  [docs/admin-helper.md](docs/admin-helper.md).
- Backups of machine-wide changes live in a protected folder under
  `%ProgramData%\Warden` that only SYSTEM and Administrators can change;
  per-user backups stay in `%LOCALAPPDATA%\Warden`. Elevated writes check for
  links and junctions first and refuse them. What is tested and what isn't is
  listed in [docs/security-model.md](docs/security-model.md).
- Warden installs no service or driver, never opens or reads game processes,
  and sends no telemetry.
