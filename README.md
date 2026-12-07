# Serenya

A self-hosted Discord music bot written in Rust. Serenya 2.0 is a rewrite: media is resolved by [Resonare](https://github.com/Herzchens/resonare), decoded and processed in-process, and sent through `songbird` with Discord's end-to-end encrypted voice (DAVE). It does not need FFmpeg or `yt-dlp`.

Upgrading from 1.x? Read [MIGRATION.md](MIGRATION.md).

## Status

2.0 is not released yet. Its automated tests exercise the resolver, audio pipeline, storage, sessions and commands against local servers. It has **not** yet been run against Discord, and providers that need credentials have not been checked against the live services.

The `smart-mix` transition is not offered yet. `smooth` and `crossfade` overlap two tracks only when both were queued by people who have the same transition on. 24/7 keeps the bot connected while it runs; it does not rejoin after a restart.

## Setup

1. Create an application in the Discord developer portal and add a bot.
2. If you want the text prefix, enable the **Message Content** intent. Without it, set `bot.prefix-enabled: false`; slash commands and mentions still work.
3. Invite it with the `bot` and `applications.commands` scopes and these permissions: View Channel, Send Messages, Embed Links, Attach Files, Read Message History, Connect, Speak.
4. Copy the example configuration and set `bot.bot-token` (or the `SERENYA_TOKEN` environment variable) and, if you want owner rights, `bot.owner-id`:

```powershell
Copy-Item config.example.yml config.yml
```

5. Start it:

```powershell
serenya run --config config.yml
```

Slash commands are registered globally when the bot connects.

### Startup checks

Before connecting, every enabled feature does real work once: codecs, database, each permitted audio filter, each listed provider (including fetching and decoding a short piece of audio where it can search), and at least one lyrics catalog. A failure stops the start with a list of what failed; there is no flag to skip it. Remove a provider or disable a feature in `config.yml` if you do not want it checked.

### Provider credentials

`jamendo` stays off until it has a credential; `spotify` plays links without one but needs one for search. Others work without, some with reduced coverage.

```powershell
serenya login
```

Without a provider name it walks through the enabled providers that still lack a credential; each can be skipped, and each is saved as soon as it is done. Account cookies are skipped unless you ask for them. To set up one provider, or to pipe values from a script, name it: `serenya login spotify`.

On a desktop this opens a temporary, empty browser profile. On a server (`--headless`) it uses a QR code (bilibili, netease) or hidden input; scripts can pipe one value per line. `serenya status` shows what is configured and `serenya logout <provider>` removes it. Values are written to the configuration file, so protect it like a password.

### Emojis

Put PNG or GIF files named after what they show (a provider key such as `youtube`, or `stay`, `autoplay`, `bar_start_full`, `bar_mid_empty`, `bar_cursor` and so on) in a folder and run:

```powershell
serenya sync-emojis emoji --config config.yml
```

Every bot account gets the ones it lacks as application emojis, and their IDs are written to `config.yml`. Running it again changes nothing; nothing is ever deleted. An emoji the bot does not have is simply left out.

## Commands

Every command exists as a slash command; most also work with the prefix (`s.` by default) or by mentioning the bot. `/help` shows options and permissions.

| Group | Commands |
| --- | --- |
| Playback | `play` `pause` `resume` `stop` `skip` `previous` `replay` `seek` `fw` `rw` `steer` |
| Voice | `join` `leave` `reconnect` `247` |
| Queue | `queue` `remove` `move` `swap` `jump` `clear` `shuffle` `loop` `deduplicate` |
| Discovery | `search` |
| Audio | `filter spatial\|enhanced\|reverb\|stereo\|speed\|transition\|panel\|reset` `quality` |
| Playlist | `playlist create\|delete\|rename\|list\|info\|add\|remove\|move\|swap\|shuffle\|deduplicate\|play\|import\|export\|clone\|visibility` |
| Personal | `favorite add\|remove\|list\|play` `history show\|replay\|clear` |
| Information | `nowplaying` `songinfo` `lyrics` |
| Automation | `autoplay` `sleep set\|cancel` |
| Settings | `settings user\|guild\|reset` |
| Provider | `provider list\|status\|info` |
| System | `help` `ping` `stats` `about` `invite` `support` |
| Administration | `cleanup` `diagnostics guild\|voice` `admin reload\|diagnostics\|provider-test\|cache\|sessions\|preflight\|maintenance` `benchmark` |

`cleanup` (bot owner) checks the newest 100 messages of the channel, up to 2000 on request, and deletes the bot's messages and the commands that called it by prefix or mention. Messages older than 14 days stay. Deleting other people's messages needs the Manage Messages permission, which the invite link does not ask for.

### Several bots

A bot plays in one voice channel of a server at a time. For more, create further bot accounts in the Discord developer portal, put their tokens in `bot.instance-1` to `bot.instance-9` (gaps are fine; `SERENYA_TOKEN_1` to `SERENYA_TOKEN_9` also work), and invite each one. One process runs them all, and the start fails if any token does not sign in or two belong to one account.

Slash commands, buttons and mentions go to the bot they name. A prefix command is answered by one of them: the bot already in your voice channel, otherwise the first free one in the order `bot-token`, `instance-1`, `instance-2`, and so on. When every bot is in another channel, you are told so. Server settings, playlists, history, maintenance mode and the resource limits are shared; queues and sessions are per bot.

Filters belong to the person who chose them and apply to the tracks that person queued. `filter speed tempo 1.25` sets the speed without changing the pitch (0.1 to 3.0); without a number it returns to normal.

## Languages

The bot's messages come from `language/<code>.toml`; English is built in. To
translate or reword it, copy `language/en.toml` to `language/<code>.toml`
(for example `vi.toml`), change the text on the right of each `=` and set
`language: <code>` under `bot:` of `config.yml`. Messages you
leave out fall back to English. Keep every `{placeholder}` the English text
has, add none of your own, and write `{{` or `}}` for a literal brace. A file
that breaks these rules stops the bot from starting (or `/admin reload` from
applying it), with the file and key named. Slash command names and
descriptions are not translated yet.

## Building

Requirements: Rust 1.100.1, a C toolchain and CMake (libopus is built from source), and Resonare checked out next to this repository.

```powershell
cargo build --release --locked
```

Builds target the baseline CPU of the platform, so a binary runs on any machine of the same architecture. To tune a build for the machine it will run on, opt in and do not copy the result elsewhere:

```bash
RUSTFLAGS="-C target-cpu=native" cargo build --release
```

### Profile-guided optimisation

Needs `rustup component add llvm-tools`. Run `.\build-pgo.ps1` (Windows) or `./build-pgo.sh` (Linux): it builds an instrumented binary, waits while you use the bot, then builds the optimised one in `target/pgo-use/`.

## Development

```powershell
cargo fmt --all --check
```

```powershell
cargo clippy --workspace --all-targets --locked -- -D warnings
```

```powershell
cargo test --workspace --locked
```

```powershell
cargo deny check licenses bans sources
```

```powershell
cargo audit
```

Layout:

| Path | Contents |
| --- | --- |
| `src/commands`, `src/app` | Command registry, parsing and handlers, independent of Discord |
| `src/session`, `src/domain` | Per-guild state machine, queue and permissions |
| `src/player`, `src/gateway` | Playback effects, and the serenity/songbird layer |
| `crates/serenya-audio` | Streaming, demuxing, decoding, resampling and encoding |
| `crates/serenya-dsp` | Audio effects |
| `crates/serenya-store` | Configuration and SQLite storage |

## Acknowledgements

Thanks to the authors of `serenity`, `songbird`, `davey`, `symphonia`, `rubato`, `tokio`, `reqwest`, `rquickjs`, `moka` and `rusqlite`, to the [yt-dlp](https://github.com/yt-dlp/yt-dlp) project for public research into stream extraction, and to [rusty_ytdl](https://github.com/Herzchens/rusty_ytdl), on which 1.x was built. Reverberation data is credited in [crates/serenya-dsp/data/NOTICE](crates/serenya-dsp/data/NOTICE).

## License

GPL-3.0-only. See [LICENSE](LICENSE).
