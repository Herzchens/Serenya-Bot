# Serenya

A self-hosted Discord music bot written in Rust. Serenya 2.0 is a rewrite: media is resolved by [Resonare](https://github.com/Herzchens/resonare), decoded and processed in-process, and sent through `songbird` with Discord's end-to-end encrypted voice (DAVE). It does not need FFmpeg or `yt-dlp`.

Upgrading from 1.x? Read [MIGRATION.md](MIGRATION.md).

## Status

2.0 is not released yet. Its automated tests exercise the resolver, audio pipeline, storage, sessions and commands against local servers. It has been run against Discord only for the measurements below (one guild, one voice channel, the YouTube provider); the other providers that need credentials have not been checked against the live services.

### Memory and CPU compared with 1.x

Measured on a 1 vCPU, 2 GB VPS (Broadwell) with real Discord voice, playing the same track for 300 seconds in one guild. 1.x is counted together with its ffmpeg process.

| | 2.0 (PGO + BOLT build) | 1.x (with ffmpeg) |
| --- | --- | --- |
| Resident memory, average / peak | 34.1 / 36.5 MiB | 85.0 / 106.0 MiB |
| Proportional memory (PSS), average / peak | 31.8 / 34.2 MiB | 89.2 / 101.8 MiB |
| Idle resident memory | 25.8 MiB | 43.0 MiB (main process only) |
| CPU, average | 1.2% | 2.5% |
| Threads / open files | 10 / 28 | 12 / 24 |

These are single runs per cell. They do not cover several guilds, latency, throughput, audio underruns, effects, provider accuracy or long-running stability, and 2.0 ran with only the YouTube provider enabled. Treat them as a data point, not a guarantee.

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

`jamendo` and `audiomack` stay off until they have their credentials; `spotify` plays links without one but needs one for search. Others work without, some with reduced coverage.

```powershell
serenya login
```

Without a provider name it walks through the enabled providers that still lack a credential; each can be skipped, and each is saved as soon as it is done. Account cookies are skipped unless you ask for them. To set up one provider, or to pipe values from a script, name it: `serenya login spotify`.

On a desktop this opens a temporary, empty browser profile. On a server (`--headless`) it uses a QR code (bilibili, netease) or hidden input; scripts can pipe one value per line. `serenya status` shows what is configured and `serenya logout <provider>` removes it. Values are written to the configuration file, so protect it like a password.

### Emojis

The bot ships its own artwork in `assets/emoji`. When an account connects, it uploads the application emojis it lacks and reuses the ones it already has; nothing is configured and nothing is ever deleted. Licences are listed in `assets/emoji/LICENSES.md`.

To use other artwork under the same names, upload it with `serenya sync-emojis <folder> --config config.yml`, which records the IDs in `config.yml`.

## Commands

Every command exists as a slash command; most also work with the prefix (`s.` by default) or by mentioning the bot. `/help` shows options and permissions. Answers that concern only you, such as your history, favorites and playlist exports, are visible to you alone after a slash command and sent as a direct message after the others.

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

`cleanup` (Manage Messages in that channel, or more) checks the newest 100 messages of the channel, up to 2000 on request, and deletes the bot's messages and the commands that called it by prefix or mention. Messages older than 14 days stay. Deleting other people's messages needs the Manage Messages permission, which the invite link does not ask for.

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

## Downloads

Release builds are standard portable builds, published as a draft first. They are **not** the PGO + BOLT build behind the measurements above.

| Asset | Platform | Minimum OS |
| --- | --- | --- |
| `Serenya-Windows.exe` | Windows x86-64 | Windows 10 |
| `Serenya-macOS.dmg` | macOS, universal (Intel and Apple Silicon) | macOS 11 |
| `Serenya-Linux.tar.gz` | Linux x86-64 | glibc 2.35 (Ubuntu 22.04, Debian 12) |

None of them is code-signed or notarized, and the macOS binary has an ad-hoc signature only, so Windows SmartScreen and macOS Gatekeeper will warn. Check the SHA-256 in the release notes against your download. Nothing but the binary, the licence, the docs and `config.example.yml` is packaged.

Linux (the archive contains `config.example.yml`):

```bash
tar -xzf Serenya-Linux.tar.gz && cd Serenya-Linux
cp config.example.yml config.yml   # set bot.bot-token and optionally bot.owner-id
./serenya run --config config.yml
```

macOS (open the image and copy the folder somewhere writable first):

```bash
cp config.example.yml config.yml
xattr -dr com.apple.quarantine serenya   # the binary is not notarized
./serenya run --config config.yml
```

Windows (take `config.example.yml` from this repository; SmartScreen: More info, then Run anyway):

```powershell
Copy-Item config.example.yml config.yml
.\Serenya-Windows.exe run --config config.yml
```

### Release build configuration

| | |
| --- | --- |
| Compiler | Rust 1.100.1, `cargo build --release --locked` |
| Targets | `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `x86_64-apple-darwin` and `aarch64-apple-darwin` (joined with `lipo`) |
| Optimisation | `opt-level = 3`, fat LTO, 1 codegen unit, `panic = "unwind"`, stripped |
| CPU | the architecture baseline, no `target-cpu` |
| libopus | built from source, linked statically |
| Linker | the default of each target: rust-lld on Linux, MSVC `link.exe` on Windows, Apple `ld` on macOS |
| macOS deployment target | 11.0 for both architectures |
| PGO / BOLT | not used |

Every binary is started with `status --config config.example.yml` before the draft is created.

## Building

Requirements: Rust 1.100.1, a C toolchain and CMake (libopus is built from source), and Resonare checked out next to this repository.

```powershell
cargo build --release --locked
```

### Native build

Builds target the baseline CPU of the platform. To tune a build for the machine it will run on, opt in and do not copy the result elsewhere:

```bash
RUSTFLAGS="-C target-cpu=native" cargo build --release --locked
```

### PGO build

Needs `rustup component add llvm-tools`. Run `.\build-pgo.ps1` (Windows) or `./build-pgo.sh` (Linux): it builds an instrumented binary, waits while you use the bot, then builds the optimised one in `target/pgo-use/`. A profile only fits the source it was recorded from; record a new one after code changes.

### BOLT build (Linux x86-64 and AArch64)

BOLT rewrites ELF files, so it does not apply to Windows or macOS. Use the `llvm-bolt` release that matches rustc's LLVM (`rustc -vV` prints it; Rust 1.100.1 uses LLVM 23.1.5), keep a few GB of RAM free for instrumentation, and build and optimise from the same source path, because crate hashes in symbol names depend on it.

```bash
# 1. PGO build that keeps symbols and relocations
RUSTFLAGS="-C profile-use=$PWD/target/pgo-data/merged.profdata -C link-arg=-Wl,--emit-relocs"   CARGO_PROFILE_PGO_USE_STRIP=none cargo build --profile pgo-use --locked
# 2. Instrument, then run it under a representative load (it writes /tmp/prof.fdata)
llvm-bolt target/pgo-use/serenya -instrument -o serenya.inst
# 3. Optimise with the collected profile
llvm-bolt target/pgo-use/serenya -data=/tmp/prof.fdata   -reorder-blocks=ext-tsp -reorder-functions=cdsort -split-functions -split-all-cold -split-eh -dyno-stats -o serenya.bolt
# 4. Strip last (llvm-objcopy comes with the llvm-tools component)
llvm-objcopy --strip-all serenya.bolt serenya
```

Do not trust a BOLT build blindly: check that `serenya --version` and `serenya status` run, and compare the match percentage `llvm-bolt` prints.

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
