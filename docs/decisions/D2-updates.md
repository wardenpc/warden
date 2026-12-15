# D2: Updates

Status: **design note** (current design at the end).
Researched 2026-12-13. Sources are beside each claim; tool versions and policies change, so recheck before building.

## Where Warden stands

- No update process. Users download `Warden-Setup-x.y.z.exe` and run it over the old version; setup upgrades in
  place and keeps settings, History and backups (README, "Install").
- At the time of research Warden had **no public repository or download site**.
- Constraints: no telemetry, no background services, lightweight. The window never runs elevated; elevated work
  goes through the admin helper, which assumes the window may be compromised (`docs/admin-helper.md`).
- The security audit's D2 row already sketches a manual check: Ed25519 (minisign) signed manifest with a public
  key built into Warden, SHA-256 of the download, a version sequence to block rollback, Authenticode check once
  signed, user starts the installer, never auto-install (`docs/security-audit-v0.7.md`).

## Threats any update path must handle

| Threat | What it looks like for Warden |
|---|---|
| Channel hijack | Hosting account, DNS or CDN taken over; attacker serves their own installer. HTTPS alone doesn't help: the attacker controls the real server |
| Arbitrary installer | The client runs whatever file it is given. Setup elevates, so this is code running as administrator |
| Rollback / downgrade | Attacker serves an older, genuinely signed release with a known bug. Signatures alone don't stop it |
| Freeze | Attacker keeps serving an old manifest so the user never hears of a fix |
| Endless data | Huge response fills disk or memory |
| Key compromise | One signing key protects everything |

These are the attack classes named by [The Update Framework](https://theupdateframework.io/docs/security/).
Warden doesn't need TUF itself; it needs to answer each row.

**Privacy of a check.** Any request reveals the user's IP address and the time, and shows the server that this IP
runs Warden. If the version is in the URL or User-Agent, it reveals that too. GitHub logs "IP address, device
information, session details, date and time of requests"
([GitHub privacy statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement)).
Fetching a static manifest and comparing versions **on the PC** keeps the version private. A check that runs by
itself at every start is, in effect, a usage ping. That conflicts with "no telemetry".

## Options

### (a) No in-app updates; manual download page

- **Security:** nothing new in the app. Users rely on the download page's HTTPS, the Authenticode signature (code signing)
  and optional published SHA-256 sums.
- **Privacy:** Warden makes no request. Best possible.
- **Effort:** none in code. A release page with notes and checksums.
- **Fit:** perfect with no telemetry/no services. Weakness: users stay on old versions and miss safety fixes.

### (b) User-initiated "Check for updates" that reads a manifest and opens the download page

- One button (Settings or About). Warden fetches a small manifest over HTTPS, verifies its signature with a public
  key compiled into Warden, compares versions locally and shows "Warden x.y.z is available" with the release notes
  and a button that opens the download page in the browser. It downloads and runs nothing.
- **Security:** a hijacked host can't forge the manifest without the signing key. The worst it can do is hide an
  update (freeze) or show a link; the link only opens a page, and the installer is still checked by Windows
  (Authenticode, SmartScreen). Low risk.
- **Downgrade/freeze:** the manifest carries a version and an increasing sequence number; Warden ignores any
  manifest older than the last one it accepted and never offers a version ≤ the installed one. Optionally an
  expiry date so a frozen manifest shows "couldn't confirm you're up to date" rather than "up to date".
- **Signature:** minisign is a small, documented format; its "trusted comment" is signed and the docs suggest it for
  "preventing downgrade attacks". Ed25519 keys are supported; the current default per its site is SLH-DSA.
  [minisign](https://jedisct1.github.io/minisign/). A Rust verifier would be one small crate (to confirm when
  building; not checked here).
- **Privacy:** one request, only when the user clicks. No version in URL or User-Agent.
- **Effort:** small: an HTTPS GET (Warden already does network tests), signature check, a dialog. Plus a release
  step that signs the manifest. The manifest key is offline and separate from the Authenticode key.
- **Fit:** good. No background task, no telemetry, nothing elevated.

### (c) Download and run the new installer automatically

| Tool | What it is | Fit for Warden |
|---|---|---|
| **WinSparkle** | MIT C library, Sparkle appcast format; update files must carry an EdDSA (Ed25519) signature ([GitHub](https://github.com/vslavik/winsparkle)). Manual check: `win_sparkle_check_update_with_ui`; automatic checks are a setting, default interval one day, minimum one hour; settings in `HKCU\Software\<company>\<app>\WinSparkle` ([winsparkle.h](https://raw.githubusercontent.com/vslavik/winsparkle/master/include/winsparkle.h)) | Works with any installer. Adds a C DLL and FFI from Rust, its own UI and registry state. Can be kept manual-only. No Rust binding listed |
| **Velopack** (Squirrel successor) | Installer + updater with a Rust SDK, releases on any static host incl. GitHub ([docs](https://docs.velopack.io/)). Default `Setup.exe` installs per user to `%LocalAppData%`, "does not require elevation or use privileged directories"; per-machine only via its MSI mode ([Windows docs](https://docs.velopack.io/packaging/operating-systems/windows)). Update signature checks not described on the pages read | **Poor fit.** Replaces the Inno installer, so it would drop the locked Program Files folder (A3), the uninstaller hash check (M1) and the protected backup store, all tuned for 0.7. Per-user installs are exactly what the admin-helper design avoids |
| **Custom in Rust** | Download installer, verify, launch | Most control, most risk. See below |
| **Inno Setup built-in** | Inno 6.5+ has `DownloadTemporaryFileWithISSigVerify` and ECDSA P-256 `.issig` signatures ([what's new](https://jrsoftware.org/files/is6-whatsnew.htm), [ISSig](https://jrsoftware.org/ishelp/topic_issig.htm)) | Useful for a bootstrapper; doesn't by itself give an in-app check |

**Security risks specific to (c):**

- **Elevated execution of downloaded code.** Setup needs administrator rights, so the downloaded file runs elevated
  after a UAC prompt. If verification is wrong once, an attacker gets admin. This is the main reason to be cautious.
- **Verify-then-run gap.** The unelevated window would verify a file in a folder the user (and any program of the
  user) can write, then ask Windows to run it. Another program could swap the file in between. The admin-helper
  design already assumes the window can be driven by other programs. Mitigations: open the file exclusively while
  verifying and launching, or let the user launch it so the UAC prompt shows the verified publisher (needs code signing).
- **The helper must never launch installers.** That would add an "run this file as admin" operation to a helper
  whose whole point is a short fixed list.
- **Two signatures needed:** manifest signature (pinned key) + Authenticode on the installer with the publisher
  **pinned**. Note Artifact Signing certificates renew daily, so pin the subject name or the profile's durable EKU,
  never a thumbprint ([Certificate management](https://learn.microsoft.com/en-us/azure/artifact-signing/concept-certificate-management)).
- **Effort:** medium to large, and security-critical code to maintain.
- **Fit:** acceptable only if user-initiated and with no scheduled checks. Otherwise it becomes a background task.

### (d) winget package

- Users run `winget install` / `winget upgrade` themselves: user-initiated by design, nothing in Warden.
- **Security:** the manifest pins `InstallerSha256`; `InstallerUrl` must be HTTPS and come directly from the
  publisher's release location, no redirectors; each submission is scanned by Defender and several antivirus
  engines and reviewed by a moderator; "Microsoft reserves the right to refuse a submission".
  [MS Learn: submit to the repository](https://learn.microsoft.com/en-us/windows/package-manager/package/repository),
  [policies](https://learn.microsoft.com/en-us/windows/package-manager/package/windows-package-manager-policies).
- **Requirements to check for Warden:** silent install (Inno `/VERYSILENT`; Warden's silent install/uninstall pass in
  Sandbox per `docs/admin-helper.md`); clean uninstall ("Validation-Uninstall-Error" exists): Warden's
  uninstaller may keep changes/data on purpose, which reviewers might question; AV scans may flag a tweaking tool
  ("Binary-Validation-Error" can end in rejection). Signing is not stated as required on these pages, but an
  unsigned tool that edits the registry is more likely to fail the scans.
- **Privacy:** winget contacts Microsoft's source and the installer host, not Warden. The user chose winget.
- **Effort:** one pull request to `microsoft/winget-pkgs` per release; Microsoft's `wingetcreate` tool can automate
  it ([winget-create](https://github.com/microsoft/winget-create), not re-checked).
- **Fit:** good, once releases are hosted somewhere stable and signed.

## Requirements for any automatic path (option c, or anything later)

1. HTTPS only, no plain-HTTP fallback, size limit on every download.
2. Signed manifest verified against a public key compiled into Warden (not fetched); key kept offline.
3. Installer checked by SHA-256 from the signed manifest **and** by Authenticode with the publisher pinned
   (subject or durable EKU).
4. No downgrade: never offer or run a version ≤ installed; reject manifests older than the last accepted.
5. User-initiated: a button press, then a second confirmation before anything runs. No silent install.
6. No background task, scheduled task, service or check at startup.
7. The elevated helper never downloads or runs anything.
8. The UAC prompt for the new setup must show the verified publisher (requires code signing).
9. Failure is safe: any check fails → nothing runs, the user is sent to the download page.

## Hosting (no decision assumed)

| Host | Notes |
|---|---|
| GitHub Releases | Free; files under 2 GiB, up to 1000 assets per release ([GitHub docs](https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases)). "Anyone with read access to a repository can view" releases, so a **private** repo can't serve public downloads: needs a public repo (or a public releases-only repo). Immutable releases (GA 2025-10-28) lock assets and tags after publishing and add a release attestation ([changelog](https://github.blog/changelog/2025-10-28-immutable-releases-are-now-generally-available/)). Unauthenticated API limit is 60 requests/hour per IP ([rate limits](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api)); fetch a static manifest asset, not the API. GitHub sees users' IPs |
| Own site | The maintainer controls logs (can keep none). Costs money; the maintainer maintains TLS and the account |
| Microsoft Store | Not considered here; needs a signed EXE from a Trusted Root Program CA (see code signing) |

Whatever the host, the manifest signature is what makes the channel trustworthy, not the host.

## Comparison

| | (a) Manual | (b) Check + open page | (c) Auto download/run | (d) winget |
|---|---|---|---|---|
| Runs downloaded code elevated | No | No | **Yes** | Yes, via winget, user-started |
| Needs code signing | No (but better) | No (but better) | **Yes** | Practically yes |
| Network from Warden | None | One request on click | Requests + download | None |
| Background task | No | No | Risk if scheduled | No |
| Effort | None | Small | Medium–large | Small per release |
| Users stay current | Poor | Fair | Good | Good for winget users |

## Recommendation

1. **0.7.0:** option (a). Publish each release with notes and SHA-256 sums on one stable download page.
2. **Next minor:** option (b): a "Check for updates" button, off until clicked, no check at startup, signed
   manifest with a pinned key, version compared locally, opens the download page. Nothing is downloaded or run.
3. **After signed releases and a public host exist:** submit to winget (d).
4. **Not now:** option (c). Revisit only if users ask, and only meeting every requirement above. Don't adopt
   Velopack; it would undo the 0.7 install-folder and uninstaller protections.

## Current design

1. Warden has no update process of its own. Each release is published with notes and SHA-256 sums on one
   stable download page; users run the new setup over the old version.
2. A "Check for updates" button (option b), if added, runs only when clicked. A check at startup would be
   opt-in, off by default, and stated in the README's privacy notes.
3. Its manifest would be signed with a key the maintainer holds offline, with the public key pinned in
   Warden. If the key were lost, a new Warden version with a new key would be needed; old versions couldn't
   verify.
4. winget is considered once releases are signed, including whether the uninstaller's "keep changes/data"
   behaviour suits its review.
5. Warden never installs updates automatically (matches "no background services").
