# Discord release announcements

When a release is **published** on GitHub, `.github/workflows/announce.yml` posts it to three
channels of the Warden Discord through webhooks. Every message is posted as "Warden" with the Warden
avatar, as brand-green cards with the footer "Warden · A better way to optimize.":

| Channel | What it gets |
|---|---|
| #announcements | A short card: "Warden 0.9.0 is out (beta)", up to 8 headlines from the release notes (the bold lead-in of each top-level bullet), the download link, the unsigned-build note, and for betas a line asking testers to report what breaks. |
| #changelog | The full release notes, unwrapped for Discord, with each "### Heading" as a bold line. Long notes are split over several cards and messages (Discord allows 4096 characters a card and 6000 a message); the last card links to GitHub. The "### Download" section goes to #download instead. |
| #download | One message, edited in place on every release, so the channel always shows the newest version: the installer link, the release page, and the release notes' "### Download" section (SHA-256, VirusTotal, how to check the hash). |

Draft releases are never announced. The workflow reads the release and posts messages; it never
builds, changes or deletes anything. Mentions are off, so nothing in the release notes can ping
anyone. The only ping is an optional role on the announcement (below). A channel whose webhook isn't
set is skipped with a warning, and a failure in one channel doesn't stop the others.

## Setup (once)

1. In Discord, for each of #announcements, #changelog and #download: **Edit Channel >
   Integrations > Webhooks > New Webhook**, then **Copy Webhook URL**. The name and avatar set there
   don't matter; the workflow sets them.
2. On GitHub: **Settings > Secrets and variables > Actions > New repository secret**, once per
   webhook:
   - `DISCORD_WEBHOOK_ANNOUNCEMENTS`
   - `DISCORD_WEBHOOK_CHANGELOG`
   - `DISCORD_WEBHOOK_DOWNLOAD`
3. Optional ping: under **Variables**, add `DISCORD_ROLE_ID` with the id of the role to ping on
   announcements (for example "Beta testers"). In Discord, turn on Developer Mode, right-click the
   role and choose **Copy Role ID**. Leave it unset for no ping.
4. Make the #download message: **Actions > Announce release > Run workflow** with the current tag
   (for example `v0.8.4`). The run's summary shows "Posted a new message, id ...". Add that number
   as the variable `DISCORD_DOWNLOAD_MESSAGE_ID`; from then on every release edits that message
   instead of posting a new one. Pin it in #download. (This first run also posts the release in
   #announcements and #changelog. To avoid that, set up only the download secret first, run it, then
   add the other two.)

Each webhook URL is a password for posting in its channel: keep it only in the GitHub secret, never
in a file or a message. If one leaks, delete that webhook in Discord and make a new one.

## Re-announce a release

**Actions > Announce release > Run workflow**, then enter the tag (for example `v0.9.0`). It posts
in #announcements and #changelog again and refreshes #download.

## Test before going live

From the repository folder, with webhooks for private test channels (any you leave out are skipped):

```powershell
$env:DISCORD_WEBHOOK_ANNOUNCEMENTS = '<test webhook URL>'
$env:DISCORD_WEBHOOK_CHANGELOG = '<test webhook URL>'
$env:DISCORD_WEBHOOK_DOWNLOAD = '<test webhook URL>'
(Invoke-RestMethod 'https://api.github.com/repos/wardenpc/warden/releases?per_page=1')[0] | ConvertTo-Json -Depth 6 | Set-Content -Encoding utf8 release.json
.\.github\scripts\discord-announce.ps1 -ReleaseJson release.json
Remove-Item release.json; Remove-Item Env:DISCORD_WEBHOOK_*
```

Add `-DryRun -OutDir preview` to write the messages as JSON without posting, or `-Only changelog`
(or `announcements`, `download`) to post just one channel. The avatar image is served from the public
repository's `main` branch (`assets/discord-avatar.png`), so it appears only once that file has been
pushed.
