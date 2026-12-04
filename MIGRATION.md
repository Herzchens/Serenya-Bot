# Upgrading from Serenya 1.x

2.0 uses a new configuration file and database. Nothing from 1.x is modified, so you can go back by running the old binary again. Back up `config.yml` and `database.yml` first anyway.

## 1. Configuration

`config.yml` is not read. Copy `config.example.toml` to `config.toml` and carry over what you changed:

| 1.x (`config.yml`) | 2.0 (`config.toml`) |
| --- | --- |
| `bot.token` | `bot.token` or `SERENYA_TOKEN` |
| `bot.owner` | `bot.owner_id` |
| `bot.prefix`, `instance_id`, `display_name` | same names under `[bot]` |
| `logging.*` | `[logging]`; `webhook_plain_text` is gone |
| `spotify.sp_dc` | `providers.credentials.spotify_sp_dc` |
| `spotify.market` | `resolver.markets` (a list, in preference order) |
| `playback.max_queue_size` | `limits.max_queue_size` |
| `playback.max_playlist_import` | `limits.max_collection_import` |
| `playback.max_user_playlists` | `limits.max_playlists_per_user` |
| `playback.max_tracks_per_user_playlist` | `limits.max_playlist_entries` |
| `playback.stay_in_voice` | per server: `/247 on` |
| `playback.announce_track` | per server: `/settings guild announce` |
| `resolver.*_timeout_ms` | `resolver.request_timeout_ms`, `search_timeout_ms` |
| `resolver.*_cache_*` | `[cache.search]`, `[cache.metadata]`, `[cache.stream]`, `[cache.negative]` |
| `resolver.max_concurrent_ytdlp`, `yt_dlp_*`, `enable_ytdlp_youtube_fallback` | gone with `yt-dlp` |
| `emojis.apple_music` | `emojis.applemusic` |

Unknown keys are rejected, so a typo stops the start instead of being ignored.

## 2. Data

Run once, with the bot stopped:

```powershell
serenya import-legacy database.yml --config config.toml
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
