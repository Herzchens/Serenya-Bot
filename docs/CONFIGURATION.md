# Configuration and command line

Serenya reads one YAML file, `config.yml` in the working directory unless `--config` names
another. [config.example.yml](../config.example.yml) is a commented copy with every setting.
Only `bot.bot-token` is required; whatever you leave out keeps the default given here.
`[...]` stands for a list that the example file spells out.

Keys that are unknown or given twice are refused, and so are YAML anchors and aliases. An empty
string means "not set". Check a file with `serenya config validate`, and see what is in force,
secrets hidden, with `serenya config show`.

Server owners and listeners change their own settings on Discord with
[`/settings`](COMMANDS.md#settings). A server can lower the limits below, never raise them.

## Settings

### Bot
| Setting | Default | Meaning |
| --- | --- | --- |
| `bot.bot-token` | `""` | Token of the Discord bot. Required. Secret |
| `bot.instance-1` | `""` | Token of a further account, up to `bot.instance-9`. Each can play in another voice channel of the same server. Secret |
| `bot.owner-id` | `0` | Your Discord user ID. `0`: nobody has the rights of the bot owner |
| `bot.prefix` | `"s."` | Prefix of text commands, 1 to 16 characters. A server can set its own |
| `bot.prefix-enabled` | `true` | Whether text commands work at all |
| `bot.invite-url` | `""` | Shown by `/invite` when `bot.public-instances` is empty |
| `bot.public-instances` | `[]` | Bots that people may invite, each with a `name` and an `invite-url`; at most 20. See [multiple accounts](../README.md#multiple-accounts) |
| `bot.support-url` | `""` | Shown by `/support` |
| `bot.language` | `"en"` | Language of the messages: `en`, `vi`, or the name of a file in `bot.language-dir` |
| `bot.language-dir` | `"language"` | Folder with changed or added languages. See [languages](../README.md#languages-and-emojis) |
| `bot.status-enabled` | `true` | Shows under the name of the bot how many people listen, over all accounts |
| `bot.status-minutes` | `5` | Minutes between two updates of the status, 1 to 1440. It is only sent when it changed |

### Logging

| Setting | Default | Meaning |
| --- | --- | --- |
| `logging.level` | `"info"` | `trace`, `debug`, `info`, `warn` or `error` |
| `logging.webhook-enabled` | `false` | Also sends log lines to `logging.webhook-url` |
| `logging.webhook-url` | `""` | Discord webhook for the log, https only. Secret |
| `logging.webhook-min-level` | `"warn"` | Lowest level that goes to the webhook |
| `logging.request-webhook-url` | `""` | Discord webhook that lists who asked for which song. Empty: off. Secret |
| `logging.instances` | `{}` | Webhooks of single accounts instead of the two above, under `bot-token` or `instance-1` to `instance-9` |

### Features

A feature that is off is never set up, and the startup checks leave it out.

| Setting | Default | Meaning |
| --- | --- | --- |
| `features.lyrics` | `true` | `/lyrics` |
| `features.autoplay` | `true` | `/autoplay` |
| `features.dsp` | `true` | Audio effects |
| `features.dsp-effects` | `[]` | Effects to offer, such as `["8d", "nightcore"]`. Empty: all [effects](COMMANDS.md#audio-effects) |
| `features.history` | `true` | Listening history of people who keep one |
| `features.playlists` | `true` | Playlists |
| `features.import` | `true` | Playlist import; needs `features.playlists` |
| `features.skip-segments` | `true` | Leaves out what is not music in YouTube videos, where [SponsorBlock](https://sponsor.ajay.app) knows it. Its data is under [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/): turn this off, or ask its authors, when you run the bot commercially |
| `features.segments-server` | `"https://sponsor.ajay.app"` | The server that is asked. It learns the first 4 digits of the hash of a video ID |

### Resolver

| Setting | Default | Meaning |
| --- | --- | --- |
| `resolver.providers` | `[...]` | Providers in use. Jamendo and Audiomack stay out until their credentials are set; Spotify without credentials only opens links |
| `resolver.search-order` | `[...]` | Where a search without a provider looks, in this order |
| `resolver.search-select` | `"ask"` | What `/play` does with a song name: `ask` shows the results to pick from, `auto` plays the best match at once. The `select` option of a command overrides it. With more than 5 direct audio providers, letting the bot gacha your fate isn't a good idea :) |
| `resolver.audio-order` | `[...]` | Where the audio comes from for songs of services that only give their details |
| `resolver.markets` | `[...]` | Countries of regional catalogs, 1 to 16 two-letter codes, tried in this order |
| `resolver.request-timeout-ms` | `8000` | Longest wait for one request, 100 to 600000 |
| `resolver.search-timeout-ms` | `3500` | Longest wait for one provider in a search of several, 100 to 600000 |
| `resolver.max-concurrent-requests` | `64` | Requests under way at the same time, 1 to 256 |
| `resolver.requests-per-second.youtube` | `10` | Requests a second to YouTube, after a burst of as many. Any provider can be listed here; one that is not has no limit. `0`: no limit. At most 10000 |
| `resolver.requests-per-second.youtubemusic` | `10` | The same for YouTube Music |
| `resolver.max-requests-per-second` | `0` | Limit for all providers together, on top of their own. `0`: none |
| `resolver.max-response-bytes` | `8388608` | Largest reply that is read, 64 KiB to 64 MiB. Audio is not counted |

### Provider credentials

All optional and all secret. `serenya login` fills them in; see [provider credentials](../README.md#provider-credentials) for where to get them.

| Setting | Default | Meaning |
| --- | --- | --- |
| `providers.credentials.spotify-sp-dc` | `""` | Cookie `sp_dc` of a Spotify account; instead of the next two |
| `providers.credentials.spotify-client-id` | `""` | Spotify application; goes with the secret |
| `providers.credentials.spotify-client-secret` | `""` | See above |
| `providers.credentials.jamendo-client-id` | `""` | Jamendo application |
| `providers.credentials.audiomack-consumer-key` | `""` | Audiomack application; goes with the secret |
| `providers.credentials.audiomack-consumer-secret` | `""` | See above |
| `providers.credentials.audius-app-name` | `""` | Name given to Audius; not a secret of any account |
| `providers.credentials.youtube-cookie` | `""` | Cookies of a YouTube account |
| `providers.credentials.netease-cookie` | `""` | Cookies of a NetEase account |
| `providers.credentials.qqmusic-cookie` | `""` | Cookies of a QQ Music account |
| `providers.credentials.bilibili-cookie` | `""` | Cookies of a Bilibili account |
| `providers.credentials.soundcloud-client-id` | `""` | Your own SoundCloud client ID |
| `providers.credentials.twitch-auth-token` | `""` | Cookie `auth-token` of a Twitch account; no advertisements before a stream if it has Turbo or a subscription to the channel |

### Cache

| Setting | Default | Meaning |
| --- | --- | --- |
| `cache.stream-expiry-margin-seconds` | `60` | A stream address is dropped this long before the provider lets it expire, up to a day |
| `cache.search.ttl-seconds` | `300` | How long results of searches are kept, at most 30 days |
| `cache.search.idle-seconds` | `0` | Dropped earlier when not used for this long. `0`: never |
| `cache.search.capacity` | `512` | Most entries, up to 1000000. `0`: this cache is off |
| `cache.search.memory-budget-bytes` | `4194304` | Most memory, up to 1 GiB. `0`: only `capacity` counts |
| `cache.metadata.ttl-seconds` | `300` | How long details of songs are kept, at most 30 days |
| `cache.metadata.idle-seconds` | `0` | Dropped earlier when not used for this long. `0`: never |
| `cache.metadata.capacity` | `512` | Most entries, up to 1000000. `0`: this cache is off |
| `cache.metadata.memory-budget-bytes` | `2097152` | Most memory, up to 1 GiB. `0`: only `capacity` counts |
| `cache.stream.ttl-seconds` | `300` | How long addresses of streams are kept, at most 30 days |
| `cache.stream.idle-seconds` | `0` | Dropped earlier when not used for this long. `0`: never |
| `cache.stream.capacity` | `256` | Most entries, up to 1000000. `0`: this cache is off |
| `cache.stream.memory-budget-bytes` | `1048576` | Most memory, up to 1 GiB. `0`: only `capacity` counts |
| `cache.negative.ttl-seconds` | `120` | How long lookups that found nothing are kept, at most 30 days |
| `cache.negative.idle-seconds` | `0` | Dropped earlier when not used for this long. `0`: never |
| `cache.negative.capacity` | `256` | Most entries, up to 1000000. `0`: this cache is off |
| `cache.negative.memory-budget-bytes` | `131072` | Most memory, up to 1 GiB. `0`: only `capacity` counts |

### Voice

| Setting | Default | Meaning |
| --- | --- | --- |
| `voice.empty-channel-hold-seconds` | `10800` | How long a session waits, paused, after the last listener has left; up to a week |
| `voice.idle-timeout-seconds` | `300` | Leaves after this long with nothing to play, unless `/247` is on; up to a week |
| `voice.reconnect-cooldown-seconds` | `10` | Pause between two uses of `/reconnect`, 1 to 3600 |

### Limits

| Setting | Default | Meaning |
| --- | --- | --- |
| `limits.max-queue-size` | `1000` | Songs in one queue, up to 100000 |
| `limits.max-collection-import` | `500` | Songs taken from one playlist or album link, up to 10000 |
| `limits.max-playlists-per-user` | `50` | Up to 1000 |
| `limits.max-playlist-entries` | `5000` | Up to 20000 |
| `limits.playlist-name-max` | `100` | Characters in the name of a playlist, 8 to 100 |
| `limits.history-per-user` | `100` | Songs kept in the history of a person, 1 to 100; the oldest go first |
| `limits.max-active-streams` | `50` | Sessions that play at the same time, up to 10000 |
| `limits.dsp-budget-units` | `100` | Work that all audio effects together may cause. When it is used up, no further effect can be switched on |

### Startup and storage

| Setting | Default | Meaning |
| --- | --- | --- |
| `startup.check-timeout-ms` | `20000` | Longest time for one of the [startup checks](../README.md#startup-checks), 1000 to 600000 |
| `startup.total-timeout-ms` | `120000` | Longest time for all of them; not shorter than the one above |
| `storage.path` | `"serenya.db"` | The SQLite database. Back it up before an update: a newer version may change its format, and an older one then refuses to open it |

The section `application-emojis`, if there is one, was written by `serenya sync-emojis`.

## Changes while the bot runs

`/admin reload` reads the file again and applies the prefix, links, emojis and language. All other
settings apply after a restart.

## Environment variables

These win over the file:

| Variable | Setting |
| --- | --- |
| `SERENYA_TOKEN` | `bot.bot-token` |
| `SERENYA_TOKEN_1` to `SERENYA_TOKEN_9` | `bot.instance-1` to `bot.instance-9` |
| `SERENYA_` and the name of a credential, such as `SERENYA_SPOTIFY_CLIENT_ID` | The credential of that name |

`SERENYA_BROWSER` names the browser that `serenya login` opens.

## Command line

```text
usage: serenya <command> [flags]

commands:
  [run] [--login [--headless] [--all]]   start the bot
  check [--provider <name>]              startup preflight, without starting
  doctor                                 configuration, accounts and preflight
  status [--live]                        credentials; --live asks each provider
  login [--headless] [--all]             guided sign-in
  login <provider> [--headless] [--method browser|qr|paste]
  logout <provider>
  config init [--output <file>]          write a new configuration
  config validate
  config show                            configuration with secrets hidden
  sync-emojis <folder>
  update [--check]                       install the newest release; --check only looks

flags:
  --config <file>            default config.yml
  -h, --help                 this text
  -V, --version
  -q, --quiet                only warnings and errors
  --no-color
  --non-interactive          never prompt
  --json                     check, doctor, status, config, sync-emojis, update
  --log-level <level>        run: trace, debug, info, warn, error
  --no-webhook               run
  --instance <account>       run, doctor, sync-emojis: bot-token or instance-N
  --only-provider <name>     run, check, doctor, status (repeatable)
  --exclude-provider <name>  run, check, doctor, status (repeatable)

credential providers: spotify-app, spotify, youtube, netease, qqmusic, bilibili, soundcloud, jamendo, audiomack, audius, twitch
```

`run` is the default command. `--only-provider` and `--exclude-provider` cannot be used together.

### Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Done, or stopped as asked |
| 1 | Failed |
| 2 | The command line was refused |
| 78 | The bot cannot start until you change something, such as the configuration or a token. A service manager should not start it again; see [systemd](../README.md#running-continuously-on-linux-systemd) |
