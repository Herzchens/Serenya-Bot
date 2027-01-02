<div align="center">

# Serenya

A full-featured Discord music bot, engineered for efficiency.

[![Release](https://img.shields.io/github/v/release/Herzchens/Serenya-Bot?include_prereleases&label=Release&color=3B82F6)](https://github.com/Herzchens/Serenya-Bot/releases)
[![Stars](https://img.shields.io/github/stars/Herzchens/Serenya-Bot?label=Stars&color=5865F2)](https://github.com/Herzchens/Serenya-Bot/stargazers)
[![CI](https://github.com/Herzchens/Serenya-Bot/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Herzchens/Serenya-Bot/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.100.1-B7410E)](https://www.rust-lang.org/)
[![License](https://img.shields.io/github/license/Herzchens/Serenya-Bot?label=License&color=3B82F6)](LICENSE)

[Try it](#-try-it-first) · [Install](#-installation) · [Features](#-features) · [Providers](#supported-providers) · [Commands](#commands) · [Configuration](#configuration) · [Performance](#-performance) · [FAQ](#-faq) · [Issues](https://github.com/Herzchens/Serenya-Bot/issues)

</div>

Serenya is a self-hosted music bot for Discord, written in Rust. Version 2 is a rewrite that brings media resolution, audio processing, Discord voice transport and bot functionality into one application. It is designed for both small private servers and deployments with multiple simultaneous listening sessions, with built-in English and Vietnamese interfaces.

Search across music catalogs, manage queues and personal libraries, customize the sound of your tracks, and run multiple Discord bot accounts without deploying a separate audio server. [Resonare](https://github.com/Herzchens/resonare) is the built-in Rust library that finds recordings, metadata and playable audio sources; audio is decoded and processed in-process, without requiring FFmpeg or yt-dlp at runtime.

[Technical glossary](#glossary) · [Performance benchmarks](#-performance)

## Why Serenya

- **One process, no Lavalink.** Media resolution, decoding and Discord voice run inside the bot. No FFmpeg, yt-dlp or separate audio server.
- **Light on resources.** In our full-bot benchmark (25 concurrent players, simulated Discord), Serenya used about 0.03 CPU cores and 13 MiB of memory. [Methodology and limits →](#-performance)
- **Up to 10 bot accounts** in one process, with separate voice sessions and queues.
- **50 audio effects** with per-user profiles, plus tempo and pitch control.
- **English and Vietnamese** built in; each person can choose the language of their answers.

## 🎧 Try it first

Hearing is believing. Invite Serenya to your server, join a voice channel, play a few songs and judge with your own ears.

| Bot | Invite |
| --- | --- |
| Serenya Serenata | [Add to Discord](https://discord.com/oauth2/authorize?client_id=1221358862007931011) |
| Serenya Allegro | [Add to Discord](https://discord.com/oauth2/authorize?client_id=1578515475112140972) |
| Serenya Adagio | [Add to Discord](https://discord.com/oauth2/authorize?client_id=1579406835520249889) |

One is enough to start. Each bot plays in one voice channel of a server at a time, so invite more of them to listen in several channels at once. Type `/play` and the name of a song, or `/help` to look around.

These bots run on the author's server and restart now and then for updates. Keep them for as long as you like.

⭐ If you like what you hear, [give Serenya a star](https://github.com/Herzchens/Serenya-Bot): it helps others find it. Want full control over settings and updates? You can also [host your own](#-installation).

## 📦 Installation

### Requirements

- A supported 64-bit operating system (see the download table below) and writable persistent storage for configuration and SQLite data.
- For a small private deployment, start with 1 vCPU and 512 MiB–1 GiB RAM available to the host. This is a planning recommendation, not a measured minimum. Concurrent streams, transcoding, effects, caches and the number of bot accounts affect resource needs.
- Working DNS, outbound HTTPS and Discord Gateway WebSocket connections, plus bidirectional UDP traffic for Discord voice. The normal bot does not need a public HTTP server, inbound port forwarding or a separate audio server. Allow replies to outbound connections through the firewall or NAT. See [Discord voice connection requirements](https://docs.discord.com/developers/topics/voice-connections).

### 1. Download Serenya

Check [GitHub Releases](https://github.com/Herzchens/Serenya-Bot/releases) for published assets. The release workflow builds the following portable packages:

| Platform | Asset | Minimum target |
| --- | --- | --- |
| Windows x86-64 | `serenya_v2.1.0_windows.exe` | Windows 10 |
| Linux x86-64 | `serenya_v2.1.0_linux.tar.gz` | glibc 2.35 (Ubuntu 22.04, Debian 12) |
| macOS Intel & Apple Silicon | `serenya_v2.1.0_macOS.dmg` | macOS 11 |

> [!IMPORTANT]
> Release binaries are not publisher-signed or notarized (the macOS binary has an ad-hoc signature). Verify the downloaded asset against the SHA-256 hash and build provenance in the release before running it. Windows and macOS may display security warnings.

### 2. Create your Discord application

1. Open the [Discord Developer Portal](https://discord.com/developers/applications), select **New Application**, and give it a name.
2. Open **Bot → Token → Reset Token**. Copy the new token and save it securely; Discord will not display it again after you leave the page. Resetting a token invalidates the previous one.
3. In **Bot → Privileged Gateway Intents**, enable **Message Content Intent** if you want ordinary prefix commands. Otherwise set `bot.prefix-enabled: false`; slash commands and supported bot mentions still work.
4. Open **Installation**, enable **Guild Install**, and select **Discord Provided Link** under Install Link. In **Default Install Settings → Guild Install**, add `bot` and `applications.commands`.
5. Grant View Channel, Send Messages, Embed Links, Attach Files, Read Message History, Connect and Speak. Grant Manage Messages only if you want `/cleanup` to delete other users' command messages. Save the settings; Administrator is not needed.
6. Copy the install link, open it in your browser and select a server you can manage. If using the OAuth2 URL Generator instead, use the same scopes and permissions.

See [Discord's official bot setup guide](https://docs.discord.com/developers/quick-start/getting-started) for the portal screens.

### 3. Initialize and run

First run `config init` for your platform, edit the generated configuration as shown below, then run the bot.

Set your token under `bot.bot-token` in `config.yml` (or supply it through `SERENYA_TOKEN`). Set `bot.owner-id` to your Discord user ID if you need bot-owner commands. Never share the token or commit your populated configuration.

```yaml
bot:
  bot-token: "YOUR_BOT_TOKEN"
  owner-id: 0
  prefix: "s."
  prefix-enabled: true
  language: "en"
```

See [Languages and emojis](#languages-and-emojis) for localization. This is a minimal example; the generated file documents the other settings. `config init` refuses to overwrite existing files. The default configuration path is relative to the working directory; use `--config <file>` for a different path.

Serenya creates its SQLite database when needed and includes translations and emoji assets. Run `config init` before the first `run`.

#### Windows (PowerShell)

Open PowerShell in the directory containing the downloaded executable:

```powershell
.\serenya_v2.1.0_windows.exe config init
```

Edit the generated `config.yml`, then run:

```powershell
.\serenya_v2.1.0_windows.exe run
```

#### Linux

Check your glibc version with `ldd --version` (2.35 or newer is required for the prebuilt Linux binary).

```bash
tar -xzf serenya_v2.1.0_linux.tar.gz
cd Serenya-Linux
./serenya config init
```

Edit `config.yml`, then:

```bash
./serenya run
```

#### macOS

1. Verify the DMG against its published release checksum using `shasum -a 256 serenya_v2.1.0_macOS.dmg` in the download directory.
2. Open the DMG, copy its contents to a writable folder, and change to that folder in Terminal.
3. If Gatekeeper blocks the verified binary when you try to run it, check **System Settings → Privacy & Security → Open Anyway**, if offered. Follow [Apple's guidance](https://support.apple.com/en-us/102445). If macOS reports damage or malware, re-download and investigate instead of bypassing the warning. Keep Gatekeeper enabled.

Initialize the configuration:

```bash
./serenya config init
```

Edit `config.yml`, then:

```bash
./serenya run
```

### Your first five commands

Once the bot connects and registers its commands, join a voice channel and try these in Discord. For `/play`, select the `query` option and enter a song title or a supported link.

| Command | What it does |
| --- | --- |
| `/play query: Never Gonna Give You Up` | Find and play your first song |
| `/nowplaying` | Open the interactive player |
| `/queue` | View and manage the queue |
| `/filter panel` | Customize your personal audio effects |
| `/help` | Explore available commands |

### Running continuously on Linux (systemd)

For a VPS, systemd can start Serenya at boot and restart it after a failure. The following example assumes a Debian/Ubuntu host, an extracted Linux binary and a configured `config.yml`. Stop any foreground copy before starting the service.

From the directory containing the binary and configuration:

```bash
sudo adduser --system --group --home /opt/serenya serenya
sudo install -d -o serenya -g serenya -m 0750 /opt/serenya
sudo install -o root -g root -m 0755 ./serenya /opt/serenya/serenya
sudo install -o serenya -g serenya -m 0600 ./config.yml /opt/serenya/config.yml
```

If you already have a service user or installation, adapt the paths and skip account creation. For a fresh deployment, the default database is created in the working directory. To move an existing V2 installation, also move its stopped, backed-up database and any custom language files, preserving access for the service user. If using `SERENYA_TOKEN` instead of a token in the configuration, configure it securely for the service as well; a terminal's environment is not inherited automatically.

Create `/etc/systemd/system/serenya.service`:

```ini
[Unit]
Description=Serenya Discord music bot
Wants=network-online.target
After=network-online.target

[Service]
Type=simple
User=serenya
Group=serenya
WorkingDirectory=/opt/serenya
ExecStart=/opt/serenya/serenya run
Restart=on-failure
RestartSec=10s
RestartPreventExitStatus=78
TimeoutStopSec=120s
# Lets the threads that send music go first when the processor is busy.
LimitNICE=-10

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now serenya
sudo systemctl status serenya
sudo journalctl -u serenya -f
```

Exit status 78 means that starting again cannot help until you change something, such as the configuration, a token or a damaged database, so the unit above stays down then instead of restarting in a loop. A lost connection to Discord does not end the process; Serenya reconnects by itself, at most five minutes apart.

This is an example service unit, rather than a bundled installer.

### Docker

`ghcr.io/herzchens/serenya-bot` has an image of each release for x86-64 and ARM64. It has no shell and does not run as root. The configuration and the database are in `/data`, here a folder of your own:

```bash
mkdir serenya && cd serenya
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/data" ghcr.io/herzchens/serenya-bot config init
```

Edit `config.yml`, then save this as `compose.yml` beside it, with the numbers that `id -u` and `id -g` print:

```yaml
services:
  serenya:
    image: ghcr.io/herzchens/serenya-bot:latest
    user: "1000:1000"
    volumes:
      - .:/data
    restart: on-failure
    stop_grace_period: 2m
    # Lets the threads that send music go first when the processor is busy.
    ulimits:
      nice: 30
```

```bash
docker compose up -d
docker compose logs -f
```

### Updating

`serenya update` replaces the program with the newest release from this repository. It checks the SHA-256 that GitHub gives for the file and starts the new version once before anything is replaced. The old version stays beside it with `.old` at the end of its name. `serenya update --check` only looks.

A new version may change the database, so stop the bot and [back the database up](docs/CONFIGURATION.md) first. With the service above:

```bash
sudo /opt/serenya/serenya update --check
sudo systemctl stop serenya
sudo cp -a /opt/serenya/serenya.db /opt/serenya/serenya.db.before-update
sudo /opt/serenya/serenya update
sudo systemctl start serenya
```

The program keeps the name of its file. There is no file for Linux on ARM64, so build from source or use the image there. An image is updated with `docker compose pull && docker compose up -d` instead.

### Stopping and restarting

Press **Ctrl+C** in the terminal when running in the foreground. On Linux, the bot also handles SIGTERM. For a systemd deployment, use `sudo systemctl stop serenya` or `sudo systemctl restart serenya`. Wait for shutdown to finish before copying or replacing the database. Avoid force-killing the process during normal operation.

## Glossary

| Term | Meaning |
| --- | --- |
| Resonare | Serenya's media-resolution and recording-matching library |
| Metadata | Information describing a recording rather than the audio itself |
| Direct audio | Audio supplied by the original provider |
| Matched audio | Audio from another provider selected to match the recording |
| Opus | The compressed audio codec used by Discord voice |
| Passthrough | Forward compatible encoded audio without re-encoding |
| DSP | Digital signal processing, including effects and transitions |
| DAVE | Discord Audio & Video End-to-End Encryption |
| Preflight | Readiness checks before the bot starts accepting work |
| Smart Mix | Beat-matched transitions between tracks |

## 🎵 Features

Serenya combines playback, discovery, library management and administration in one process.

### Playback & voice

- **Playback control:** play a search result, URL, collection or Discord attachment. Pause, resume, skip, replay, return to previous tracks, seek, rewind or fast-forward. Use `/steer` to play a track now, next, or at a chosen queue position.
- **Voice sessions:** join, leave, reconnect and, with bot-owner authorization, move an active session to another channel while retaining it. Reconnect attempts to resume playback at its previous position.
- **24/7 mode:** stay connected while idle and return to the saved voice channel after a restart. Each bot account has its own switch in each server. When somebody drags the bot out of its 24/7 channel, another bot account that is free takes its place there, with the same station, and the first one may leave once it is done. A radio station or live stream that was playing starts again by itself; the rest of the queue is not restored.
- **Listener-aware behavior:** pause and retain the session when the channel becomes empty; disconnect after configurable timeouts where applicable. Queue ownership, track ownership, session ownership and skip voting determine who can change playback.

### Discovery & recording matching

- **Multi-provider discovery:** search tracks, albums, artists, playlists and videos where the selected provider supports them. Play, queue next or save a result from the selection interface.
- **Recording preferences:** choose from 24 vocal-language options, eight recording versions (original, cover, remix, live, instrumental, sped-up, slowed and acoustic), and three matching modes: `strict`, `exact` and `best`. When no source has exactly that recording, Serenya shows the closest ones to pick from.
- **Audio fallback:** resolve metadata-only catalog links to a matching recording on a configured audio source. The provider supplying audio may differ from the original catalog.
- **Internet radio:** find stations by name, genre, country or language, and see the current song where the station names it. Live streams are subject to different seeking and duration constraints from recorded tracks.

### Queue & player interface

- **Queue management:** remove individual entries, ranges or a user's queued tracks; move, swap, jump, shuffle, deduplicate or clear the queue. Repeat a track or the queue.
- **Interactive queue:** paginated entries, All / Mine / Others / Autoplay filters, requester and source information, waiting duration and entry-specific actions.
- **Now playing:** artwork, progress, playback status, active filters, transport and volume buttons and an advanced menu for seeking, quality, 24/7, saving, history, reconnecting, refreshing and leaving.
- **Interactive safeguards:** caller-scoped selections, confirmation for destructive actions where applicable, and permission checks on interactive controls as well as commands.

### Audio engine & effects

- **Native audio pipeline:** compatible streams encoded in Opus (Discord’s voice audio codec) can be forwarded without re-encoding (passthrough); other inputs are decoded, resampled and encoded in-process. Buffered streaming, shared decoding workers and prefetch help manage playback workloads.
- **Format coverage:** WebM, Ogg, MP3, AAC (including HE-AAC), MP4/M4A, FLAC, WAV, MKA, MP2, AIFF, CAF and HLS are represented in the audio format test suite. Support depends on the actual codec/container combination.
- **Personal effect profiles:** digital signal processing (DSP) provides 50 effects across six categories. Effects apply to tracks queued by the user who selected them; conflicting effects can be replaced after confirmation.
- **Speed & transitions:** independent tempo adjustment from 0.1× to 3.0×, pitch effects, fade-in/out, smooth transitions and crossfade. Overlapping transitions require compatible adjacent profiles and suitable tracks. Smart Mix lines up the beats and the drums of both tracks, matches their tempo and loudness, and falls back to a smooth transition when they do not fit.
- **Volume:** set it from 0% to 1000% with `/volume` or the volume row of the player, which also mutes.
- **Output quality:** six presets from Performance to Max. The user's preference takes precedence over the guild default. Target bitrate does not guarantee delivered bitrate or restore detail missing from the source.

#### Audio effects (50)

| Category | Effects |
| --- | --- |
| Spatial | `3d`, `8d`, `16d`, `surround`, `autopan` |
| Enhanced | `bassboost`, `trebleboost`, `vocalboost`, `clarity`, `denoise`, `lofi` |
| Reverb | `small`, `medium`, `large`, `bathroom`, `chamber`, `concert`, `church`, `cathedral`, `arena`, `cave`, `plate`, `spring`, `gated`, `reverse`, `shimmer`, `ambient`, `modulated`, `infinite`, `vocal` |
| Stereo | `widener`, `narrower`, `enhancer`, `swap`, `mono`, `left`, `right` |
| Speed | `nightcore`, `daycore`, `slowed`, `super-slowed`, `sped-up`, `tempo`, `pitch`, `slowed-reverb` |
| Transition | `fade-in`, `fade-out`, `smooth`, `crossfade`, `smart-mix` |

Availability is subject to the host's feature configuration and DSP resource budget. Use `/filter panel` to manage your profile, or `/filter reset` to reset a category or the entire profile.

#### Quality presets

| Preset | Target Opus bitrate |
| --- | ---: |
| Performance | 32 kbps |
| Turbo | 48 kbps |
| Balanced | 64 kbps |
| Quality (built-in default) | 160 kbps |
| Premium | 256 kbps |
| Max | 320 kbps |

### Music library & personalization

- **Playlists:** create a collection from scratch or snapshot the current queue. Add recordings, remove entries, reorder, shuffle, deduplicate, play, clone, import and export. Control visibility with private, unlisted and public playlists.
- **Favorites & listening history:** save favorites, play them as a collection, review or replay listening history, and clear or disable history. History retains up to 100 entries per user by default.
- **Personal preferences:** store the language of the bot's answers, preferred provider, vocal language, matching mode, lyrics format, output quality and autoplay preference independently from guild settings.
- **Private replies:** personal library and history responses are delivered privately where supported by the command surface.

### Lyrics & automation

- **Music only:** the parts of YouTube videos that are not music, such as the story before the song in a music video, are left out where [SponsorBlock](https://sponsor.ajay.app) knows them. Playback never waits for its answer. Servers can turn this off with `/settings guild music_only:false`. The data is under [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/): whoever runs the bot commercially must set `features.skip-segments` to `false` or ask its authors.
- **Tips:** now and then the announcement of a song says what else the bot can do, such as Smart Mix. Nothing is sent where nobody plays music. Servers can turn this off with `/settings guild hints:false`.
- **Lyrics:** retrieve plain or timestamped lyrics for a matching recording, with a choice of catalog and format. Long results can be attached as text files. Lyrics are displayed as text.
- **Recording information:** inspect metadata such as artist, album, duration, recording identifiers, language and artwork when available.
- **Autoplay & sleep:** keep playing recordings related to the newest songs in the queue, with the listening history of the session owner only to choose between ones that fit equally well, or set and cancel a timer to stop playback.

### Multiple bot accounts

- Run up to **10 Discord bot accounts in one Serenya process**, each with independent voice sessions and queues.
- Accounts share the resolver, persistent library, guild settings, resource limits and maintenance state. Prefix commands route to the account already in the caller's voice channel, otherwise to the first free account.

### Administration & self-hosting

- **Guild controls:** configure command prefix, announcements (of each song that starts, also when it repeats), vote threshold, allowed text channels, queue limits, idle timeout, quality and autoplay defaults.
- **Connection notices:** Serenya tells the listeners when the voice connection or the host is too unstable for smooth music. While packets get lost, it sends them more than once.
- **Cleanup:** remove command messages and the bot's answers from up to 2,000 recent messages with `/cleanup`; player panels in use stay.
- **Status:** shows under the bot's name how many people are listening with it, if you leave that on.
- **Logging webhooks:** send warnings and errors to a Discord channel, and optionally a list of who asked for which song, separately for each bot account if you like.
- **Operational tools:** list the servers the bot is in, inspect provider health, guild/voice diagnostics, active sessions, cache state and runtime statistics. Bot owners can run preflight (startup readiness checks), supported configuration reloads, maintenance and benchmarks. `/benchmark` samples the memory and CPU of the running process and attaches every sample as JSON; it tests providers and audio processing only when asked to with `probes`.
- **Easy to keep current:** `serenya update` installs the newest release and keeps the old program beside it; container images are available for x86-64 and ARM64.
- **Portable deployment:** embedded English and Vietnamese messages, custom TOML translations, bundled application emojis, SQLite persistence, a CLI for config initialization and validation, and provider credential management.
- **Runtime safeguards:** startup capability checks, bounded caches, stream and DSP admission limits, timeouts and playback recovery. Discord voice transport supports DAVE end-to-end encryption.

## Supported providers

Serenya uses Resonare to integrate **22 provider identifiers**. Not every music catalog supplies the audio that you hear.

**Metadata** is recording information such as title, artist, album, duration and artwork, when available. **Direct audio** comes from the selected provider itself. **Matched audio** comes from another configured audio provider after recording matching. A provider may offer both paths, depending on the recording and credentials.

| Provider | Catalog & metadata | Playback source | Credentials |
| --- | --- | --- | --- |
| YouTube | Search, tracks, collections | Direct audio | No login required; optional session |
| YouTube Music | Search, tracks, collections | Direct audio | No login required; optional YouTube session |
| Spotify | Public links; search with credentials | Matched audio only | Search requires Spotify app credentials or a supported account session |
| SoundCloud | Search, tracks, collections | Direct audio | No user-supplied key required; optional Client ID |
| Apple Music | Search, tracks, collections | Matched audio only | None required |
| Deezer | Search, tracks, collections | Matched audio only | None required |
| NetEase Cloud Music | Search, tracks, collections | Direct audio when available; matching fallback | No login required for public media; optional session |
| QQ Music | Search, tracks, collections | Matched audio without login; direct audio with eligible session | Login required for direct audio only |
| Bilibili | Search, videos, collections | Direct audio | No login required for public media; optional session |
| NicoNico | Search, videos, collections | Direct audio | None required |
| Audius | Search, tracks, collections | Direct audio | None required; optional application name |
| Jamendo | Search, tracks, collections with Client ID | Direct audio | Client ID required to enable provider |
| Audiomack | Search, tracks, collections with credentials | Direct audio | Approved application key and secret required to enable provider |
| Bandcamp | Search, tracks, collections | Direct audio | None required |
| HearThis.at | Search, tracks, collections | Direct audio | None required |
| Internet Archive | Search, media, collections | Direct audio | None required |
| Google Drive | Accessible file links; no catalog search | Direct file audio | No configured credentials; file must be accessible |
| Facebook | Links to public videos and Reels; no search | Direct audio; the full song when a Reel names it and a verified recording is found | None; videos that need a login are not supported |
| TikTok | Links to public videos and photo posts; no search | Direct audio; the full song when a video uses a released one and a verified recording is found | None; private videos are not supported |
| Twitch | Search (which Twitch refuses at times), channels, media collections | Direct live/recorded audio | None required for supported public media; a channel that records its stream in public plays without advertisements, others begin with about 30 seconds of them unless an account with Turbo or a subscription is [set up](#provider-credentials) |
| Internet radio | Station search and metadata | Direct live audio | None required |
| Direct URL | Accessible media links; no catalog search | Direct audio | No configured credentials; URL must be accessible |

Jamendo and Audiomack are automatically skipped when required credentials are absent. Spotify remains enabled for eligible public links, but is removed from the search order until search credentials are configured. QQ Music remains enabled for catalog access without a login. The default matched-audio search order is YouTube Music → YouTube → SoundCloud.

Availability varies by recording, region, account and service health. Credentials do not grant DRM bypass or redistribution rights.

### Detailed catalog search capabilities

| Provider | Track search | Album search | Artist search | Playlist search | Related recordings |
| --- | :---: | :---: | :---: | :---: | :---: |
| YouTube | ✓ | - | - | ✓ | ✓ |
| YouTube Music | ✓ | ✓ | - | ✓ | ✓ |
| Spotify | Login or app credentials | Login or app credentials | Login or app credentials | Login or app credentials | - |
| SoundCloud | ✓ | ✓ | ✓ | ✓ | ✓ |
| Apple Music | ✓ | ✓ | ✓ | - | - |
| Deezer | ✓ | ✓ | ✓ | ✓ | ✓ |
| NetEase | ✓ | ✓ | ✓ | ✓ | - |
| QQ Music | ✓ | ✓ | ✓ | - | - |
| Bilibili | ✓ | - | - | - | ✓ |
| NicoNico | ✓ | - | - | - | ✓ |
| Audius | ✓ | ✓ | ✓ | ✓ | - |
| Jamendo | Client ID | Client ID | Client ID | Client ID | - |
| Audiomack | App credentials | App credentials | App credentials | - | - |
| Bandcamp | ✓ | ✓ | ✓ | - | - |
| HearThis.at | ✓ | - | ✓ | ✓ | - |
| Internet Archive | ✓ | ✓ | - | - | - |
| Google Drive | - | - | - | - | - |
| Facebook | - | - | - | - | - |
| TikTok | - | - | - | - | - |
| Twitch | ✓ | - | ✓ | - | - |
| Internet radio | ✓ | - | - | - | - |
| Direct URL | - | - | - | - | - |

✓ = implemented without a user-supplied credential; - = not implemented. Twitch track/artist search refers to streams or videos/channels; radio search refers to stations. Collection link expansion is distinct from collection search (for example, Audiomack supports playlist links but not playlist search). Some collection links may return only limited public metadata.

### Lyrics providers

LRCLIB, NetEase, QQ Music and KuGou are enabled by default in Resonare's lyrics service. Kuwo is also implemented in Resonare, but is not part of its default catalog set. Lyrics may be plain or timestamped. Upstream catalogs and unofficial endpoints may change or become unavailable.

## Discord interface

Controls are embedded in Discord messages. The player brings together transport controls, playback progress, recording details, effects and library actions. Server admins can choose a shorter player with `/settings guild panel:compact`: the basic buttons stay, and the rest moves into its menu. Everyone can choose the form of the player for their own songs with `/settings user panel`. The queue, search selection and filter panel expose their own context-sensitive controls.

| Surface | Entry point | What you can do |
| --- | --- | --- |
| Player | `/nowplaying` | Control playback, open advanced actions, access recording information |
| Queue | `/queue` | Browse pages, filter by requester, manage individual entries |
| Discovery | `/search` or `/play` | Choose a recording, queue it next, or save it |
| Filters | `/filter panel` | Manage your personal effects and transitions |
| Library | `/playlist`, `/favorite`, `/history` | Browse and manage saved music |

Personal replies are private where supported. Buttons and menus have their own permissions and expiration times.

## Commands

**89 registered command paths across 50 top-level commands and 13 categories.** All are registered as slash commands; 78 also support prefix invocation, with a default prefix of `s.`. Mention-based invocation is supported for compatible commands. Availability depends on configuration, permissions and the command surface.

| Category | Commands |
| --- | --- |
| Playback (12) | `/play`, `/radio`, `/pause`, `/resume`, `/stop`, `/skip`, `/previous`, `/replay`, `/seek`, `/fw`, `/rw`, `/steer` |
| Voice (4) | `/join`, `/leave`, `/reconnect`, `/247` |
| Queue (9) | `/queue`, `/remove`, `/move`, `/swap`, `/jump`, `/clear`, `/shuffle`, `/loop`, `/deduplicate` |
| Discovery (1) | `/search` |
| Audio (10) | `/filter`: `spatial`, `enhanced`, `reverb`, `stereo`, `speed`, `transition`, `panel`, `reset`; `/volume`, `/quality` |
| Playlist (16) | `/playlist`: `create`, `delete`, `rename`, `list`, `info`, `add`, `remove`, `move`, `swap`, `shuffle`, `deduplicate`, `play`, `import`, `export`, `clone`, `visibility` |
| Personal (7) | `/favorite`: `add`, `remove`, `list`, `play`; `/history`: `show`, `replay`, `clear` |
| Information (3) | `/nowplaying`, `/songinfo`, `/lyrics` |
| Automation (3) | `/autoplay`; `/sleep`: `set`, `cancel` |
| Settings (3) | `/settings`: `user`, `guild`, `reset` |
| Provider (3) | `/provider`: `list`, `status`, `info` |
| System (6) | `/help`, `/ping`, `/stats`, `/about`, `/invite`, `/support` |
| Administration (12) | `/cleanup`; `/diagnostics`: `guild`, `voice`; `/admin`: `reload`, `diagnostics`, `provider-test`, `cache`, `sessions`, `preflight`, `maintenance`; `/server`: `list`; `/benchmark` |

Use `/help` to explore available commands and their options, or see the [complete command reference](docs/COMMANDS.md) for arguments, aliases, permission requirements and supported values.

## Configuration

The commented [configuration template](config.example.yml) is the reference for host-level settings. Most defaults can be omitted. Server and personal preferences can also be managed through `/settings`.

| Area | Configuration |
| --- | --- |
| `bot` | Tokens, additional accounts, owner, prefix, language, status |
| `features` | DSP, lyrics, history, playlists, import and autoplay |
| `resolver` | Providers, search and audio priority, whether a search asks which result to play, markets, request limits |
| `providers.credentials` | Optional or required provider credentials |
| `cache` | TTL, entry counts, memory budgets and stream expiry margin |
| `voice` | Idle timeout, empty-channel hold and reconnect cooldown |
| `limits` | Queue, collection, library, history, active streams and DSP budgets |
| `startup` | Per-check and total preflight timeouts |
| `logging` | Log level and optional webhooks |
| `storage` | SQLite database path |

See [Configuration & CLI reference](docs/CONFIGURATION.md) for defaults, command-line options and operating guidance.

### Provider credentials

Provider credentials are separate from your Discord bot token. They are optional for the bot as a whole; only the features listed in the [provider table](#supported-providers) require them.

| Provider | Where to obtain credentials | CLI setup target |
| --- | --- | --- |
| Spotify (search only) | [Spotify Developer Dashboard](https://developer.spotify.com/dashboard). Create an app and obtain its Client ID and Secret, subject to Spotify's eligibility requirements | `spotify-app` |
| Jamendo | [Jamendo Developer Portal](https://devportal.jamendo.com/). Register an application for a Client ID | `jamendo` |
| Audiomack | [Audiomack API documentation](https://audiomack.com/data-api/docs). Use the consumer key and secret of an approved application; approval is not guaranteed | `audiomack` |
| QQ Music, YouTube, NetEase, Bilibili | Supported account sign-in, only where you have authorization | `qqmusic`, `youtube`, `netease`, `bilibili` |
| Twitch | Optional account sign-in. An account with Turbo or a subscription to the channel gets no advertisements before a live stream | `twitch` |
| SoundCloud | Optional Client ID; no manual key required for the default path | `soundcloud` |
| Audius | Optional application name; no authentication key required | `audius` |

Spotify search also supports a configured account session.

For any supported provider, use the guided credential setup from your working directory (replace `serenya` with your platform's executable name):

```text
serenya login
serenya login --headless
serenya status
```

The headless guided flow requires a terminal. Provider-specific login can be used instead when needed. `serenya logout <provider>` removes a saved credential. Credentials are stored in the configuration file; treat it as sensitive and use only authorized access methods.

### Startup checks

When it starts, Serenya checks its codecs, storage, enabled effects and provider capabilities. Where a provider supports search and audio, the check attempts actual delivery and decoding. Other providers receive a health check. A failed provider check is retried once within the configured time budget.

These failures prevent startup, since only you can fix them:

- an invalid configuration, a refused bot token, or no enabled provider;
- a broken codec, database or audio effect;
- provider keys that the provider refused twice: Spotify, Jamendo, Audiomack, or your own SoundCloud client ID. Site cookies do not count, because those sites also ask bots to sign in for a single recording.

A provider that is only unreachable, rate limited or out of results does not. Serenya does not wait for such checks: it signs in to Discord while they go on. It then leaves a provider that failed out of searches and fallbacks, and checks it again every 300 seconds, or later if the provider asked for a longer pause. It returns to service after a check succeeds. `/provider status` shows why and since when a provider is offline, the last check and the next one. `/admin preflight` runs the checks at once. Lyrics catalogs that do not answer only produce a warning.

There is no general switch to skip preflight.

### Multiple accounts

Add `bot.instance-1` through `bot.instance-9`, or use the corresponding `SERENYA_TOKEN_1` through `SERENYA_TOKEN_9` environment variables. Invite each distinct bot account separately. The process shares server settings, library data, resolver and resource limits, while retaining separate voice sessions and queues. Every configured account must sign in successfully.

List the bots that people may invite under `bot.public-instances`, each with a `name` and an `invite-url`:

```yaml
bot:
  public-instances:
    - name: "First bot"
      invite-url: "https://discord.com/oauth2/authorize?client_id=..."
```

`/invite`, `/about` and `/help` then show a button for each. Someone who finds every bot taken is offered those that are not in the server yet. The list may name bots that run elsewhere, and an account that is not on it is never shown. Without the list, `/invite` shows `bot.invite-url`.

### Languages and emojis

English (`en`, default) and Vietnamese (`vi`) are embedded. To enable Vietnamese, edit the existing `bot` section:

```yaml
bot:
  language: "vi"
```

To customize messages, take the ones to change from [language/en.toml](language/en.toml) into `language/<code>.toml` and set `bot.language` to that code. Keep only those: a whole copy would go on showing its old text after an update. Missing keys fall back to English; preserve every placeholder and use doubled braces for literal braces. A malformed override or missing custom language file is an error. Message translations do not localize slash command names. Each person can choose English or Vietnamese for the answers they get with `settings user display`; the player panel, the announcement of a song and the notices about it are in the language of whoever requested that song, and `s.np` shows the panel in your own until the next song. Everything else that no one in particular asked for is in `bot.language`.

The built-in emoji artwork is embedded and the bot provisions missing application emojis for each account. Existing emojis are reused, not deleted. For custom artwork, use `serenya sync-emojis <folder>` with the names in [assets/emoji](assets/emoji).

## 📊 Performance

> [!NOTE]
> These are controlled benchmarks, not production capacity guarantees. Each system was tested three times with simulated Discord infrastructure and Discord Audio & Video End-to-End Encryption (DAVE) disabled. The default active-stream limit in Serenya is 50.

↓ = lower is better; ↑ = higher is better. **Bold** marks the best observed value within the same test, not statistical significance. PSS is proportional set size (memory usage including a proportional share of shared pages); p99 is the 99th percentile.

### Audio Playback Performance

*300 concurrent players. Serenya runs as a complete music bot, while competing audio servers are measured without external bot clients.*

| Metric | Serenya v2.1.0 | RezaletLink v1.8.0 | Lavalink v4.3.0 | NodeLink v3.10.0 |
| --- | ---: | ---: | ---: | ---: |
| **Serenya benchmark harness** | | | | |
| CPU cores ↓ | **0.237** | 0.560 | 0.958 | 0.608 |
| Memory (PSS) ↓ | **91.5 MiB** | 111.5 MiB | 641.4 MiB | 821.5 MiB |
| Memory (PSS), 10 players ↓ | **14.6 MiB** | 17.1 MiB | 295.7 MiB | 210.6 MiB |
| Audio delivery ↑ | 100% | 100% | 100% | 100% |
| Packet interval (p99) ↓ | **20.41 ms** | 22.36 ms | 20.53 ms | 23.19 ms |
| `play` until heard ↓ | **4.5 ms** | 33.2 ms | 140.3 ms | 56.9 ms |
| `play` until answered ↓ <sup>\*</sup> | 3.0 ms | **1.4 ms** | 78.8 ms | 8.8 ms |
| **RezaletLink rl-tools (modified)** <sup>\*\*</sup> | | | | |
| CPU cores ↓ | **0.359** | 0.897 | 1.050 | 1.015 |
| Memory (PSS) ↓ | **88.8 MiB** | 110.6 MiB | 540.8 MiB | 769.9 MiB |
| Packet delivery ↑ | 100% | 100% | 100% | 100% |
| Packet interval (p99) ↓ | **21 ms** | 22 ms | **21 ms** | 32 ms |

<sup>\*</sup> Serenya answers `play` once it has asked for the voice channel, read the song and queued it. RezaletLink is given a voice connection and answers when the command arrives, so the two answers do not measure the same work.

<sup>\*\*</sup> Serenya was the pre-release build of 28 December (`46aaa0f`) in these four rows.

PSS leaves out the music that Linux holds in network buffers. With 300 players that was 200 MiB for Serenya and 50 MiB for RezaletLink, so RezaletLink used less when both are added up. Serenya keeps about 20 more seconds of each song there, to play on when a source hangs.

### Full Music Bot Performance

*25 concurrent players. Whole-system resource consumption.*

| Metric | Serenya v2.1.0 | Red-DiscordBot v3.5.26 | MusicBot 2861810 | Muse v2.12.2 |
| --- | ---: | ---: | ---: | ---: |
| CPU cores ↓ | **0.025** | 0.138 | 0.898 | 0.617 |
| Memory (PSS) ↓ | **13.4 MiB** | 476.7 MiB | 375.1 MiB | 728.1 MiB |
| Audio delivery ↑ | **100%** | **100%** | **100%** | 99.995% |
| Packet interval (p99) ↓ | 20.22 ms | **20.12 ms** | 21.25 ms | 22.89 ms |
| Longest gap ↓ | 20.66 ms | **20.27 ms** | 22.70 ms | 25.54 ms |
| Output bitrate | 118.9 kbps | 118.9 kbps | 116.4 kbps | 99.3 kbps |

Medians of three runs on the same machine. Serenya was measured on 1 January 2027, the others on 29 December 2026. The modified `rl-tools` harness checks packet delivery, not audio content. Both audio-server tests use an Opus input. Encoding strategies and output bitrates differ in the music-bot comparison. Delivery figures are rounded.

**[Explore Full Benchmarks →](https://herzchens.github.io/Serenya-Bot/)** · [Reproduce the measurements](benchmarks/README.md)

## Architecture

Serenya is a modular, single-process application. The separate crates are libraries, not independent runtime services.

```mermaid
flowchart TD
    D[Discord commands and interactions] --> G[Gateway and command handlers]
    G --> S[Sessions and queues]
    G --> L[(SQLite library and settings)]
    S --> R[Resonare media resolution]
    R --> A[Native audio pipeline]
    A --> F[DSP and Opus output]
    A --> V[Voice transport]
    F --> V
    V --> C[Discord voice with DAVE]
```

Compatible streams can take the passthrough path; other audio uses the decoding and processing path as needed.

| Project | Role |
| --- | --- |
| **Serenya** | Discord bot, playback orchestration, user interface, sessions, audio and persistence |
| [Resonare](https://github.com/Herzchens/resonare) | Reusable Rust media resolver, recording matching and lyrics library |
| [Limare](https://github.com/Herzchens/limare) | Audio effects and transitions, with the formula of each |
| [Arsenal](https://github.com/Herzchens/Arsenal) | Maintained dependency patches, upstream fixes and dependency-level verification |

### Source layout

| Path | Responsibility |
| --- | --- |
| `src/commands`, `src/app` | Command registry, parsing and application handlers |
| `src/session`, `src/domain` | Session state, queue and authorization |
| `src/player`, `src/gateway` | Playback orchestration, Discord interaction and voice integration |
| `crates/serenya-audio` | Streaming, demuxing, decoding, resampling and encoding |
| `crates/serenya-store` | Configuration, SQLite and library data |
| `crates/serenya-testkit` | Shared test utilities |
| `vendor` | [Patched dependencies](vendor/README.md) |
| `benchmarks`, `site` | Measurement harness and public benchmark explorer |

## Building and development

### Build from source

Requires Rust 1.100.1, Git, a native C toolchain and CMake.

```bash
git clone https://github.com/Herzchens/Serenya-Bot.git
cd Serenya-Bot
LIBOPUS_BUNDLED=1 LIBOPUS_STATIC=1 cargo +1.100.1 build --release --locked
```

On Windows, use a native MSVC build environment and PowerShell:

```powershell
git clone https://github.com/Herzchens/Serenya-Bot.git
Set-Location Serenya-Bot
$env:LIBOPUS_BUNDLED = '1'
$env:LIBOPUS_STATIC = '1'
cargo +1.100.1 build --release --locked
```

Install the [Rust 1.100.1 toolchain](https://blog.rust-lang.org/2026/11/27/Rust-1.100.1/) with `rustup toolchain install 1.100.1` first if needed. The executable is in `target/release`. Standard release builds use fat LTO, static libopus and the platform CPU baseline, without PGO or BOLT. On x86-64 Linux the Opus encoder is in there twice, and processors with AVX2 use the faster one.

### Development checks

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check licenses bans sources
cargo audit
```

The last two commands require `cargo-deny` and `cargo-audit`. See the [CI workflow](.github/workflows/ci.yml) for the actual checks and platform setup. Live-service tests are opt-in; passing local tests does not establish live provider availability. See [benchmarks/README.md](benchmarks/README.md) for the measurement environment and limitations.

### Contributing and security

For ordinary bugs, open a [GitHub issue](https://github.com/Herzchens/Serenya-Bot/issues). For changes, review the [CI workflow](.github/workflows/ci.yml) and run the relevant checks before submitting a pull request.

For a suspected security vulnerability, check the [repository Security tab](https://github.com/Herzchens/Serenya-Bot/security) for a private reporting option. If unavailable, contact the maintainer privately to arrange a secure reporting channel. Avoid publishing exploit details, credentials or sensitive logs in public issues.

## Troubleshooting

| Problem | What to check |
| --- | --- |
| Configuration file not found | Run `config init` from the working directory or pass the correct `--config` path. |
| Invalid configuration or token | Use `config validate`; verify the configured token or environment variable locally. |
| Startup preflight fails | Run `check` or `doctor`. Inspect required failures, credentials and enabled providers. |
| Prefix commands do not respond | Enable Message Content Intent, check `bot.prefix-enabled` and the guild prefix. |
| Slash commands are missing | Check application command scope, registration logs and Discord command permissions. |
| Cannot join or speak | Check Connect/Speak permissions, the voice channel and `/diagnostics voice`. |
| A track or catalog is unavailable | Check `/provider status`; try an eligible alternative source or adjust your search preferences. |
| An effect is unavailable | Check the effect allowlist, DSP feature flag, resource budget and conflicting filters. |
| Missing artwork | Check application emoji provisioning logs and permissions; the default artwork is embedded. |
| Database cannot open | Check directory permissions, disk space and filesystem support for SQLite WAL. |

Use [GitHub Issues](https://github.com/Herzchens/Serenya-Bot/issues) for reproducible problems. Include the version, operating system, steps, and relevant redacted logs. Do not attach tokens, cookies, private webhook URLs or your unredacted configuration.

## ❔ FAQ

<details>
<summary>Do I need Lavalink, FFmpeg or yt-dlp?</summary>

No external audio server or FFmpeg/yt-dlp executable is required by Serenya's normal playback pipeline. Media resolution and audio processing run inside the bot.

</details>

<details>
<summary>Does Spotify Premium enable native Spotify streaming?</summary>

No. Spotify is a catalog integration in this implementation. Credentials enable supported search operations; playback uses a matching audio source from the configured fallback providers. The same distinction applies to Apple Music and Deezer.

</details>

<details>
<summary>Does 24/7 restore my queue after a restart?</summary>

Not the queue, but a radio station or live stream. If one was playing when the bot stopped, the bot returns to its voice channel and plays it again without a command, as soon as somebody is there to listen. `/stop`, `/leave`, skipping it or switching 24/7 mode off ends that.

24/7 mode is distinct from retaining an active session during a temporary disconnect or empty-channel hold.

</details>

<details>
<summary>Why did Smart Mix use a smooth transition?</summary>

Beat-matching needs two tracks of at least a minute with a clear beat and tempi within 6% of each other; half and double time count as the same tempo. Anything else gets the smooth transition.

</details>

<details>
<summary>Can I use the bot with only slash commands?</summary>

Yes. Disable the text prefix and do not enable the Message Content intent if you do not need it. Supported mention commands remain available.

</details>

<details>
<summary>Does the benchmark mean Serenya can run 300 players with its default configuration?</summary>

No. The harness uses dedicated test settings, local sources and simulated Discord infrastructure. The default active-stream limit is 50 across the process. The benchmark does not establish a universal deployment capacity or an end-to-end production comparison with an external bot plus audio server.

</details>

<details>
<summary>Where are my settings and library stored?</summary>

The configuration file contains host settings and saved credentials. SQLite stores the persistent library and user/guild state. Back up both securely; stop the bot before making a simple file-copy backup of the database. Optional request webhooks can transmit request information when configured.

</details>

<details>
<summary>Which versions are supported, and is it safe to update?</summary>

2.x is supported for the long term: configurations and databases from 2.0.0 on keep working in every later 2.x. 1.x is no longer supported.

When an update has to change the database, the bot first saves a copy next to it, named like `serenya.db.v4-1798560000.bak`. To go back to an older version, stop the bot, move the database and its `-wal` and `-shm` files away and rename the copy to the original name. What changed since the update is not in the copy. Delete old copies when you no longer need them.

`serenya doctor` checks the configuration, database, providers and accounts, and tells what is wrong.

</details>

<details>
<summary>Why spend so much time optimizing a music bot?</summary>

It was supposed to be a small music bot. Things escalated.

</details>

## Credits

Developed by [Herzchens](https://github.com/Herzchens), with thanks to the maintainers and contributors of Serenity, Songbird, DAVEy, Symphonia, Rubato, Tokio, reqwest, rquickjs, Moka and rusqlite, and to the yt-dlp project for public research into media extraction. Dependency patches and their attribution are documented in [Arsenal](https://github.com/Herzchens/Arsenal) and [vendor/README.md](vendor/README.md).

Artwork credits: [emoji licenses](assets/emoji/LICENSES.md). Reverberation and spatial audio data: [DSP data notice](https://github.com/Herzchens/limare/blob/main/data/NOTICE).

## License

Serenya is licensed under **AGPL-3.0-only**. See [LICENSE](LICENSE). Whoever runs a modified version for others must offer them its source code. The button for the source in `/about` leads to this repository, so point it at yours. Third-party components retain their respective licenses. Operators are responsible for complying with applicable laws, Discord's rules and the terms and rights of media providers.
