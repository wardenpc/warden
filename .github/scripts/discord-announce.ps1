# Posts a published release to the Warden Discord through webhooks, as brand-green embeds from "Warden":
#   #announcements  a short card: title, top changes, download link          (DISCORD_WEBHOOK_ANNOUNCEMENTS)
#   #changelog      the full release notes, split over as many embeds as needed (DISCORD_WEBHOOK_CHANGELOG)
#   #download       one message edited in place to always show the latest      (DISCORD_WEBHOOK_DOWNLOAD,
#                   version, installer link and SHA-256                         DISCORD_DOWNLOAD_MESSAGE_ID)
# Used by .github/workflows/announce.yml, and locally to preview or test (docs/discord-announcements.md).
#
#   -ReleaseJson  a GitHub release object (tag_name, html_url, prerelease, body, assets)
#   -Only         announcements, changelog or download (default: all three)
#   -OutDir       also write each payload here as <channel>.json (for previews)
#   -DryRun       build the payloads but post nothing
#
# Webhook URLs come only from environment variables and are never printed. Mentions are off, so
# nothing in the release notes can ping anyone; the only ping is an optional role on the announcement
# (DISCORD_ROLE_ID, digits only), set on purpose by the owner. A channel without its webhook is skipped.
param(
    [Parameter(Mandatory)][string]$ReleaseJson,
    [ValidateSet('announcements', 'changelog', 'download')][string[]]$Only = @('announcements', 'changelog', 'download'),
    [string]$OutDir,
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'

$rel = Get-Content -Raw -Encoding utf8 $ReleaseJson | ConvertFrom-Json
if (-not $rel.tag_name -or -not $rel.html_url) { throw 'release JSON has no tag_name or html_url' }
if ($rel.html_url -notmatch '^https://github\.com/[^/]+/[^/]+/releases/tag/') { throw 'html_url is not a GitHub release page' }

$version = $rel.tag_name -replace '^v', ''
$beta = [bool]$rel.prerelease
$betaTag = if ($beta) { ' (beta)' } else { '' }
$green = 0x3DDC97
$repo = ($rel.html_url -split '/releases/')[0]
$avatar = ($repo -replace '^https://github\.com/', 'https://raw.githubusercontent.com/') + '/main/assets/discord-avatar.png'
$footer = @{ text = "Warden $([char]0x00B7) A better way to optimize." }
$unsigned = 'Warden isn''t code-signed yet, so Windows SmartScreen will warn you before it runs. Only download it from GitHub.'

# --- Release notes -------------------------------------------------------------------------------
# The notes are the CHANGELOG section: "### Heading" sections of "- " bullets, hard-wrapped with
# indented continuation lines. Unwrap them so Discord can flow the text, and turn headings into bold
# lines (headings are large in Discord and look out of place inside embeds).
$notes = if ($rel.body) { [string]$rel.body } else { '' }
$sections = New-Object System.Collections.Generic.List[object]
$current = [pscustomobject]@{ Heading = ''; Lines = (New-Object System.Collections.Generic.List[string]) }
$sections.Add($current)
foreach ($raw in ($notes -split "`r?`n")) {
    $line = $raw.TrimEnd()
    if ($line -match '^#{1,6}\s+(.+)$') {
        $current = [pscustomobject]@{ Heading = $Matches[1].Trim(); Lines = (New-Object System.Collections.Generic.List[string]) }
        $sections.Add($current); continue
    }
    if (-not $line) { if ($current.Lines.Count -and $current.Lines[$current.Lines.Count - 1]) { $current.Lines.Add('') }; continue }
    $isItem = $line -match '^\s*[-*]\s' -or $line -match '^\s*\d+\.\s'
    $last = $current.Lines.Count - 1
    if (-not $isItem -and $last -ge 0 -and $current.Lines[$last] -and ($raw -match '^\s' -or $current.Lines[$last] -notmatch '^\s*([-*]|\d+\.)\s')) {
        $current.Lines[$last] = $current.Lines[$last] + ' ' + $line.Trim()   # continuation of a wrapped line
    } else {
        $current.Lines.Add($(if ($isItem) { $line } else { $line.Trim() }))
    }
}
function Get-SectionText($s) { (($s.Lines -join "`n").Trim()) }
$download = $sections | Where-Object { $_.Heading -match '^download' } | Select-Object -First 1
$changes = @($sections | Where-Object { $_ -ne $download -and ((Get-SectionText $_) -or $_.Heading) -and (Get-SectionText $_) })

# Highlights: the bold lead-in of each top-level bullet ("- **Diagnostics: stability check.** ...").
$highlights = New-Object System.Collections.Generic.List[string]
foreach ($s in $changes) { foreach ($l in $s.Lines) { if ($l -match '^- \*\*(.+?)\*\*') { $h = $Matches[1].Trim().TrimEnd('.', ':'); if ($h) { $highlights.Add($h) } } } }

# --- Payloads ------------------------------------------------------------------------------------
function New-Payload($embeds, $content) {
    $p = [ordered]@{ username = 'Warden'; avatar_url = $avatar; allowed_mentions = @{ parse = @() }; embeds = @($embeds) }
    if ($content) { $p.content = $content }
    $p
}

function Build-Announcement {
    $lines = New-Object System.Collections.Generic.List[string]
    $shown = @($highlights | Select-Object -First 8)
    if ($shown.Count) {
        $lines.Add("**What's new**"); foreach ($h in $shown) { $lines.Add("- $h") }
        $more = $highlights.Count - $shown.Count
        if ($more -gt 0) { $lines.Add("- ...and $more more in the full notes") }
        $lines.Add('')
    }
    $lines.Add("**[Download Warden $version]($($rel.html_url))** (free, from GitHub)"); $lines.Add(''); $lines.Add($unsigned)
    if ($beta) { $lines.Add('This is a beta: tell us what breaks in the feedback channels.') }
    $e = [ordered]@{ title = "Warden $version is out$betaTag"; url = $rel.html_url; description = ($lines -join "`n"); color = $green
        thumbnail = @{ url = $avatar }; footer = $footer }
    if ($rel.published_at) { $e.timestamp = $rel.published_at }
    $p = New-Payload @($e) $null
    $role = $env:DISCORD_ROLE_ID
    if ($role) {
        if ($role -notmatch '^\d{5,25}$') { throw 'DISCORD_ROLE_ID must be a role id (digits only)' }
        $p.content = "<@&$role>"; $p.allowed_mentions = @{ parse = @(); roles = @($role) }
    }
    $p
}

function Split-Text([string]$text, [int]$max) {
    # Split at line breaks so no piece exceeds $max (a single overlong line is cut at a space).
    $out = New-Object System.Collections.Generic.List[string]; $buf = ''
    foreach ($l in ($text -split "`n")) {
        while ($l.Length -gt $max) { $cut = $l.LastIndexOf(' ', $max); if ($cut -lt 1) { $cut = $max }
            if ($buf) { $out.Add($buf.TrimEnd()); $buf = '' }; $out.Add($l.Substring(0, $cut)); $l = '  ' + $l.Substring($cut).TrimStart() }
        if (($buf.Length + $l.Length + 1) -gt $max) { $out.Add($buf.TrimEnd()); $buf = '' }
        $buf += $l + "`n"
    }
    if ($buf.Trim()) { $out.Add($buf.TrimEnd()) }
    $out
}

function Build-Changelog {
    # Embed descriptions hold 4096 characters and a message 6000 in all, so the notes are split
    # section by section into embeds of up to 3500 and grouped into as few messages as fit.
    $blocks = New-Object System.Collections.Generic.List[string]
    foreach ($s in $changes) {
        $body = Get-SectionText $s
        $text = if ($s.Heading) { "**$($s.Heading)**`n$body" } else { $body }
        foreach ($piece in (Split-Text $text 3500)) { $blocks.Add($piece) }
    }
    if (-not $blocks.Count) { $blocks.Add('No notes were written for this release.') }
    $blocks[$blocks.Count - 1] = $blocks[$blocks.Count - 1] + "`n`n**[Full notes and download on GitHub]($($rel.html_url))**"

    $messages = New-Object System.Collections.Generic.List[object]; $embeds = New-Object System.Collections.Generic.List[object]; $size = 0
    $title = "Warden $version changelog$betaTag"
    for ($i = 0; $i -lt $blocks.Count; $i++) {
        $e = [ordered]@{ description = $blocks[$i]; color = $green }
        if ($i -eq 0) { $e.title = $title; $e.url = $rel.html_url; $size += $title.Length }
        if (($size + $blocks[$i].Length) -gt 5500 -or $embeds.Count -ge 10) { $messages.Add((New-Payload $embeds.ToArray() $null)); $embeds.Clear(); $size = 0 }
        $embeds.Add($e); $size += $blocks[$i].Length
    }
    $embeds[$embeds.Count - 1].footer = $footer
    if ($rel.published_at) { $embeds[$embeds.Count - 1].timestamp = $rel.published_at }
    $messages.Add((New-Payload $embeds.ToArray() $null))
    $messages
}

function Build-Download {
    $exe = @($rel.assets | Where-Object { $_.name -match '^Warden-Setup-\d+(\.\d+)+\.exe$' }) | Select-Object -First 1
    $lines = New-Object System.Collections.Generic.List[string]
    $lines.Add("**Latest version: $version$betaTag**"); $lines.Add('')
    if ($exe -and $exe.browser_download_url -match '^https://github\.com/') {
        $lines.Add("**[Download $($exe.name)]($($exe.browser_download_url))**")
    }
    $lines.Add("[Release page and notes]($($rel.html_url))"); $lines.Add('')
    if ($download -and (Get-SectionText $download)) { $lines.Add((Get-SectionText $download)) } else { $lines.Add($unsigned) }
    $lines.Add(''); $lines.Add('Windows 11, free and open source (GPL-3.0). This message always shows the newest release.')
    $e = [ordered]@{ title = 'Download Warden'; url = "$repo/releases"; description = ($lines -join "`n"); color = $green
        thumbnail = @{ url = $avatar }; footer = $footer }
    if ($rel.published_at) { $e.timestamp = $rel.published_at }
    New-Payload @($e) $null
}

# --- Sending -------------------------------------------------------------------------------------
function Test-Hook([string]$hook, [string]$name) {
    if ($hook -notmatch '^https://(discord\.com|discordapp\.com|canary\.discord\.com|ptb\.discord\.com)/api/webhooks/\d+/[\w-]+$') {
        throw "$name is not a Discord webhook URL"
    }
}
function Send-Payload([string]$hook, $payload, [string]$method = 'Post', [string]$messageId) {
    $uri = if ($messageId) { "$hook/messages/$($messageId)?wait=true" } else { "$($hook)?wait=true" }
    $body = [Text.Encoding]::UTF8.GetBytes(($payload | ConvertTo-Json -Depth 8))
    for ($try = 1; $try -le 3; $try++) {
        try { return Invoke-RestMethod -Method $method -Uri $uri -ContentType 'application/json; charset=utf-8' -Body $body }
        catch {
            $status = $_.Exception.Response.StatusCode.value__
            if ($status -eq 429 -and $try -lt 3) { Start-Sleep -Seconds 5; continue }
            throw [System.Net.WebException]::new("HTTP $status")
        }
    }
}

$failed = New-Object System.Collections.Generic.List[string]
foreach ($ch in $Only) {
    $payloads = @(switch ($ch) { 'announcements' { Build-Announcement } 'changelog' { Build-Changelog } 'download' { Build-Download } })
    if ($OutDir) {
        $dir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir); [void](New-Item -ItemType Directory -Force $dir)
        $json = if ($payloads.Count -eq 1) { $payloads[0] | ConvertTo-Json -Depth 8 } else { ConvertTo-Json -InputObject @($payloads) -Depth 8 }
        [IO.File]::WriteAllText((Join-Path $dir "$ch.json"), $json, (New-Object Text.UTF8Encoding $false))
    }
    if ($DryRun) { Write-Host "Dry run: #$ch, $($payloads.Count) message(s) for Warden $version, nothing posted."; continue }

    $var = "DISCORD_WEBHOOK_$($ch.ToUpper())"
    $hook = [Environment]::GetEnvironmentVariable($var)
    if (-not $hook) { Write-Host "::warning title=Discord::$var is not set, so nothing was posted in #$ch."; continue }
    try {
        Test-Hook $hook $var
        if ($ch -eq 'download') {
            $msgId = $env:DISCORD_DOWNLOAD_MESSAGE_ID
            if ($msgId -and $msgId -notmatch '^\d{5,25}$') { throw 'DISCORD_DOWNLOAD_MESSAGE_ID must be a message id (digits only)' }
            $edited = $false
            if ($msgId) {
                try { [void](Send-Payload $hook $payloads[0] 'Patch' $msgId); $edited = $true; Write-Host "Updated the #download message for Warden $version." }
                catch { Write-Host "::warning title=Discord::Couldn't edit the #download message ($($_.Exception.Message)); posting a new one." }
            }
            if (-not $edited) {
                $m = Send-Payload $hook $payloads[0]
                Write-Host "::notice title=Discord #download::Posted a new message, id $($m.id). Save it as the repository variable DISCORD_DOWNLOAD_MESSAGE_ID so later releases edit it in place."
            }
        } else {
            foreach ($p in $payloads) { [void](Send-Payload $hook $p); Start-Sleep -Milliseconds 800 }
            Write-Host "Posted Warden $version in #$ch ($($payloads.Count) message(s))."
        }
    } catch {
        Write-Host "::error title=Discord #$ch::$($_.Exception.Message)"; $failed.Add($ch)
    }
}
if ($failed.Count) { throw "Discord posting failed for: $($failed -join ', ')" }
