# Upgrading from Serenya 1.x

2.0 uses a new configuration file and database. Nothing from 1.x is modified, so you can go back by running the old binary again. Back up `config.yml` and `database.yml` first anyway.

## 1. Configuration

2.0 also names its file `config.yml`, but the layout differs and a 1.x file is refused. Rename your 1.x file (for example to `config.1x.yml`), copy `config.example.yml` to `config.yml` and carry over what you changed:

| 1.x | 2.0 |
| --- | --- |
| `bot.token` | `bot.bot-token` or `SERENYA_TOKEN` |
| `bot.owner` | `bot.owner-id` |
| `bot.prefix` | `bot.prefix` |
| `bot.instance_id`, `display_name` | gone: the name comes from Discord |
| `logging.*` | `logging:`; `webhook_plain_text` is gone |
| `spotify.sp_dc` | `providers.credentials.spotify-sp-dc` |
| `spotify.market` | `resolver.markets` (a list, in preference order) |
| `playback.max_queue_size` | `limits.max-queue-size` |
| `playback.max_playlist_import` | `limits.max-collection-import` |
| `playback.max_user_playlists` | `limits.max-playlists-per-user` |
| `playback.max_tracks_per_user_playlist` | `limits.max-playlist-entries` |
| `playback.stay_in_voice` | per server: `/247 on` |
| `playback.announce_track` | per server: `/settings guild announce` |
| `resolver.*_timeout_ms` | `resolver.request-timeout-ms`, `search-timeout-ms` |
| `resolver.*_cache_*` | `cache.search`, `cache.metadata`, `cache.stream`, `cache.negative` |
| `resolver.max_concurrent_ytdlp`, `yt_dlp_*`, `enable_ytdlp_youtube_fallback` | gone with `yt-dlp` |
| `emojis.*` | gone: run `serenya sync-emojis <folder>` |

Unknown keys are rejected, so a typo stops the start instead of being ignored.

### From an earlier 2.0 `config.toml`

```powershell
serenya migrate-config config.toml
```

This writes `config.yml` next to it, with your settings and credentials; comments are not carried over. It never replaces an existing file and leaves `config.toml` untouched (delete it once the bot runs, it holds secrets). `extra_tokens` become `instance-1` onwards.

## 2. Data

Run once, with the bot stopped:

```powershell
serenya import-legacy database.yml --config config.yml
```

It imports server settings and statistics, user quality preferences and personal playlists, and prints anything it had to change or drop. Running it again adds only what was not imported before, and never overwrites settings already changed in 2.0. The quality `lossless` becomes `max`.

## 3. What behaves differently

- FFmpeg and `yt-dlp` are not used and can be removed if nothing else needs them.
- The start now fails if an enabled feature does not work. See "Startup checks" in the README.
- Commands changed names or shape:

| 1.x | 2.0 |
| --- | --- |
| `/forward`, `/rewind` | `/fw`, `/rw` |
| `/8d` | `/filter spatial 8d` (per user, no longer per server) |
| `/announce_track`, `/prefix` | `/settings guild` |
| `/reload` | `/admin reload` |

- Slash commands are registered again on the first connection; Discord may take a while to drop the old ones.
