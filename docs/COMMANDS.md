# Command reference

<!-- Written by `UPDATE_DOCS=1 cargo test --test docs` from src/commands/registry.rs. -->

Every command is a slash command. Those with a text form also work as a message that starts
with the prefix, `s.` unless the server or the host chose another. `<name>` has to be given,
`[name]` may be left out.

In the text form:

- options that are not listed there are written as `--name value`, such as
  `s.play lullaby --provider soundcloud`. A switch needs no value: `s.skip --force`;
- a value with spaces goes in quotes, unless it is the last one;
- a time is written as `90`, `1m30s` or `1h`.

The permission line names who may use a command besides the bot owner. An admin is a member
with the permission to manage the server.

## Playback

### `/play`

Play or queue a song or collection.

- Permission: Voice member
- Text: `s.play [query]`
- Short for `play`: `p`

| Option | Value | Meaning |
| --- | --- | --- |
| `query` | text | Search text or link |
| `attachment` | a file | Audio file |
| `provider` | a [provider](#providers) | Source provider |
| `language` | a [vocal language](#vocal-languages) | Original vocal language |
| `version` | `original`, `cover`, `remix`, `live`, `instrumental`, `sped-up`, `slowed`, `acoustic` | Recording version |
| `mode` | `strict`, `exact`, `best` | Matching mode |
| `select` | `auto`, `manual` | Choose from the results (manual) or let the bot pick (auto) |

### `/radio`

Play an internet radio station.

- Permission: Voice member
- Text: `s.radio [name]`

| Option | Value | Meaning |
| --- | --- | --- |
| `name` | text | Station name |
| `genre` | text | Genre, such as jazz |
| `country` | text | Country name or two-letter code |
| `language` | text | Spoken language, in English |

### `/pause`

Pause playback.

- Permission: Track owner, session owner, admin
- Text: `s.pause`
- Short for `pause`: `pa`

### `/resume`

Resume playback.

- Permission: Track owner, session owner, admin
- Text: `s.resume`
- Short for `resume`: `res`

### `/stop`

Stop and clear the queue.

- Permission: Session owner, admin
- Text: `s.stop`
- Short for `stop`: `st`

### `/skip`

Skip tracks.

- Permission: Owner or vote
- Text: `s.skip [amount]`
- Short for `skip`: `next`, `s`

| Option | Value | Meaning |
| --- | --- | --- |
| `amount` | whole number | How many |
| `force` | `true` or `false` | Skip without a vote |

### `/previous`

Go back in session history.

- Permission: Authorized for the current track
- Text: `s.previous [amount]`
- Short for `previous`: `back`, `prev`, `pv`

| Option | Value | Meaning |
| --- | --- | --- |
| `amount` | whole number | How many |

### `/replay`

Restart the current or last track.

- Permission: Authorized for the current track
- Text: `s.replay`
- Short for `replay`: `rp`

### `/seek`

Jump to a time.

- Permission: Track owner, admin
- Text: `s.seek <time>`

| Option | Value | Meaning |
| --- | --- | --- |
| `amount` | whole number | Amount |
| `unit` | `second`, `minute`, `hour` | Unit |
| `amount2` | whole number | Second amount |
| `unit2` | `second`, `minute`, `hour` | Second unit |
| `amount3` | whole number | Third amount |
| `unit3` | `second`, `minute`, `hour` | Third unit |

### `/fw`

Fast forward.

- Permission: Track owner, admin
- Text: `s.fw <time>`
- Short for `fw`: `forward`

| Option | Value | Meaning |
| --- | --- | --- |
| `amount` | whole number | Amount |
| `unit` | `second`, `minute`, `hour` | Unit |
| `amount2` | whole number | Second amount |
| `unit2` | `second`, `minute`, `hour` | Second unit |
| `amount3` | whole number | Third amount |
| `unit3` | `second`, `minute`, `hour` | Third unit |

### `/rw`

Rewind.

- Permission: Track owner, admin
- Text: `s.rw <time>`
- Short for `rw`: `rewind`

| Option | Value | Meaning |
| --- | --- | --- |
| `amount` | whole number | Amount |
| `unit` | `second`, `minute`, `hour` | Unit |
| `amount2` | whole number | Second amount |
| `unit2` | `second`, `minute`, `hour` | Second unit |
| `amount3` | whole number | Third amount |
| `unit3` | `second`, `minute`, `hour` | Third unit |

### `/steer`

Insert or play a track at a position.

- Permission: Queue rights
- Text: `s.steer <position> <query>`

| Option | Value | Meaning |
| --- | --- | --- |
| `query` (required) | text | Search text or link |
| `position` (required) | text | now, next or a queue number |
| `provider` | a [provider](#providers) | Source provider |
| `language` | a [vocal language](#vocal-languages) | Original vocal language |
| `version` | `original`, `cover`, `remix`, `live`, `instrumental`, `sped-up`, `slowed`, `acoustic` | Recording version |
| `mode` | `strict`, `exact`, `best` | Matching mode |
| `select` | `auto`, `manual` | Choose from the results (manual) or let the bot pick (auto) |

## Voice

### `/join`

Join or move to a voice channel.

- Permission: Voice member; move is bot owner only
- Text: `s.join [channel]`
- Short for `join`: `j`

| Option | Value | Meaning |
| --- | --- | --- |
| `channel` | text | Channel, picked with # or given as a link |
| `keep_session` | `true` or `false` | Keep the queue when moving |

### `/leave`

Disconnect and clear the session.

- Permission: Session owner, admin
- Text: `s.leave`
- Short for `leave`: `dc`, `l`

### `/reconnect`

Reconnect the voice session.

- Permission: Session owner, admin
- Text: `s.reconnect`
- Short for `reconnect`: `rc`

### `/247`

Stay connected when idle and go on with a radio station after a restart.

- Permission: Admin to change
- Text: `s.247 [mode]`
- Short for `247`: `24/7`

| Option | Value | Meaning |
| --- | --- | --- |
| `mode` | `on`, `off`, `status` | on, off or status; switches over without it |

## Queue

### `/queue`

Show the queue.

- Permission: Everyone
- Text: `s.queue [page]`
- Short for `queue`: `q`

| Option | Value | Meaning |
| --- | --- | --- |
| `page` | whole number | Page number |

### `/remove`

Remove queued tracks.

- Permission: Entry owner, admin
- Text: `s.remove [positions]`
- Short for `remove`: `r`, `rm`

| Option | Value | Meaning |
| --- | --- | --- |
| `positions` | text | Positions such as 2,5-8,12 |
| `owner` | a user | Remove all of this user |

### `/move`

Move a queued track.

- Permission: Entry owner, admin
- Text: `s.move <from> <to>`
- Short for `move`: `mv`

| Option | Value | Meaning |
| --- | --- | --- |
| `from` (required) | whole number | Current position |
| `to` (required) | whole number | New position |

### `/swap`

Swap two queued tracks.

- Permission: Entry owner, admin
- Text: `s.swap <position1> <position2>`
- Short for `swap`: `channelswap`, `sw`

| Option | Value | Meaning |
| --- | --- | --- |
| `position1` (required) | whole number | First position |
| `position2` (required) | whole number | Second position |

### `/jump`

Play a queued track now.

- Permission: Owner of all passed tracks, admin
- Text: `s.jump <position>`
- Short for `jump`: `jp`

| Option | Value | Meaning |
| --- | --- | --- |
| `position` (required) | whole number | Queue position |

### `/clear`

Clear waiting tracks.

- Permission: Session owner, admin
- Text: `s.clear`
- Short for `clear`: `cl`

### `/shuffle`

Shuffle waiting tracks.

- Permission: Session owner, admin
- Text: `s.shuffle`
- Short for `shuffle`: `sh`

### `/loop`

Set looping.

- Permission: Session owner, admin
- Text: `s.loop [mode]`
- Short for `loop`: `lp`, `repeat`

| Option | Value | Meaning |
| --- | --- | --- |
| `mode` | `off`, `track`, `queue`, `all`, `status` | off, track, queue, all or status; the next one without it |

### `/deduplicate`

Remove identical recordings.

- Permission: Session owner, admin
- Text: `s.deduplicate`
- Short for `deduplicate`: `dedup`

## Discovery

### `/search`

Search without queueing.

- Permission: Everyone
- Text: `s.search <query>`
- Short for `search`: `find`

| Option | Value | Meaning |
| --- | --- | --- |
| `query` (required) | text | Search text |
| `provider` | a [provider](#providers) | Source provider |
| `language` | a [vocal language](#vocal-languages) | Original vocal language |
| `type` | `track`, `album`, `artist`, `playlist`, `video` | Result type |
| `version` | `original`, `cover`, `remix`, `live`, `instrumental`, `sped-up`, `slowed`, `acoustic` | Recording version |

## Audio

### `/filter spatial`

Spatial effects.

- Permission: Own profile
- Text: `s.filter spatial <effect> [mode]`

| Option | Value | Meaning |
| --- | --- | --- |
| `effect` (required) | `3d`, `8d`, `16d`, `surround`, `autopan` | Effect |
| `mode` | `on`, `off`, `toggle` | on, off or toggle |

### `/filter enhanced`

Enhancement effects.

- Permission: Own profile
- Text: `s.filter enhanced <effect> [mode]`

| Option | Value | Meaning |
| --- | --- | --- |
| `effect` (required) | `bassboost`, `trebleboost`, `vocalboost`, `clarity`, `denoise`, `lofi` | Effect |
| `mode` | `on`, `off`, `toggle` | on, off or toggle |

### `/filter reverb`

Reverb effects.

- Permission: Own profile
- Text: `s.filter reverb <effect> [mode]`

| Option | Value | Meaning |
| --- | --- | --- |
| `effect` (required) | `small`, `medium`, `large`, `bathroom`, `chamber`, `concert`, `church`, `cathedral`, `arena`, `cave`, `plate`, `spring`, `gated`, `reverse`, `shimmer`, `ambient`, `modulated`, `infinite`, `vocal` | Effect |
| `mode` | `on`, `off`, `toggle` | on, off or toggle |

### `/filter stereo`

Stereo effects.

- Permission: Own profile
- Text: `s.filter stereo <effect> [mode]`

| Option | Value | Meaning |
| --- | --- | --- |
| `effect` (required) | `widener`, `narrower`, `enhancer`, `swap`, `mono`, `left`, `right` | Effect |
| `mode` | `on`, `off`, `toggle` | on, off or toggle |

### `/filter speed`

Speed and pitch effects.

- Permission: Own profile
- Text: `s.filter speed <effect> [mode]`

| Option | Value | Meaning |
| --- | --- | --- |
| `effect` (required) | `nightcore`, `daycore`, `slowed`, `super-slowed`, `sped-up`, `tempo`, `pitch`, `slowed-reverb` | Effect |
| `mode` | text | on, off, toggle; for tempo a speed from 0.1 to 3.0 |

### `/filter transition`

Transitions.

- Permission: Own profile
- Text: `s.filter transition <effect> [mode]`

| Option | Value | Meaning |
| --- | --- | --- |
| `effect` (required) | `fade-in`, `fade-out`, `smooth`, `crossfade`, `smart-mix` | Effect |
| `mode` | `on`, `off`, `toggle` | on, off or toggle |

### `/filter panel`

Open the filter panel.

- Permission: Own profile
- Text: `s.filter panel`

### `/filter reset`

Reset your filters.

- Permission: Own profile
- Text: `s.filter reset [category]`

| Option | Value | Meaning |
| --- | --- | --- |
| `category` | `spatial`, `enhanced`, `reverb`, `stereo`, `speed`, `transition` | Only this category |

### `/volume`

Set how loud the bot plays.

- Permission: Session owner, admin
- Text: `s.volume [percent]`
- Short for `volume`: `v`, `vol`

| Option | Value | Meaning |
| --- | --- | --- |
| `percent` | whole number | 0 to 1000, where 100 is normal; shows the volume without it |

### `/quality`

Show or set the output quality.

- Permission: Everyone (own preference)
- Text: `s.quality [preset]`
- Short for `quality`: `qual`

| Option | Value | Meaning |
| --- | --- | --- |
| `preset` | `performance`, `turbo`, `balanced`, `quality`, `premium`, `max` | Quality preset |

## Playlist

### `/playlist create`

Create a playlist.

- Permission: Everyone
- Text: `s.playlist create <name>`
- Short for `playlist`: `pl`

| Option | Value | Meaning |
| --- | --- | --- |
| `name` (required) | text | Playlist name |
| `from_queue` | `true` or `false` | Snapshot the current queue |

### `/playlist delete`

Delete a playlist.

- Permission: Playlist owner
- Text: `s.playlist delete <playlist>`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |

### `/playlist rename`

Rename a playlist.

- Permission: Playlist owner
- Text: `s.playlist rename <playlist> <name>`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |
| `name` (required) | text | Playlist name |

### `/playlist list`

List playlists.

- Permission: Everyone
- Text: `s.playlist list [page]`

| Option | Value | Meaning |
| --- | --- | --- |
| `user` | a user | Another user's public playlists |
| `page` | whole number | Page number |

### `/playlist info`

Show a playlist.

- Permission: Visibility
- Text: `s.playlist info <playlist> [page]`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |
| `page` | whole number | Page number |

### `/playlist add`

Add to a playlist.

- Permission: Playlist owner
- Text: `s.playlist add <playlist> [query]`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |
| `query` | text | Search text or link |
| `attachment` | a file | Audio file |
| `provider` | a [provider](#providers) | Source provider |
| `language` | a [vocal language](#vocal-languages) | Original vocal language |
| `version` | `original`, `cover`, `remix`, `live`, `instrumental`, `sped-up`, `slowed`, `acoustic` | Recording version |
| `mode` | `strict`, `exact`, `best` | Matching mode |
| `select` | `auto`, `manual` | Choose from the results (manual) or let the bot pick (auto) |

### `/playlist remove`

Remove from a playlist.

- Permission: Playlist owner
- Text: `s.playlist remove <playlist> <positions>`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |
| `positions` (required) | text | Positions such as 2,5-8 |

### `/playlist move`

Move within a playlist.

- Permission: Playlist owner
- Text: `s.playlist move <playlist> <from> <to>`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |
| `from` (required) | whole number | Current position |
| `to` (required) | whole number | New position |

### `/playlist swap`

Swap within a playlist.

- Permission: Playlist owner
- Text: `s.playlist swap <playlist> <position1> <position2>`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |
| `position1` (required) | whole number | First position |
| `position2` (required) | whole number | Second position |

### `/playlist shuffle`

Shuffle the stored order.

- Permission: Playlist owner
- Text: `s.playlist shuffle <playlist>`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |

### `/playlist deduplicate`

Remove identical recordings.

- Permission: Playlist owner
- Text: `s.playlist deduplicate <playlist>`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |

### `/playlist play`

Play a playlist.

- Permission: Visibility
- Text: `s.playlist play <playlist>`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |
| `shuffle` | `true` or `false` | Shuffle the new order |

### `/playlist import`

Import a snapshot.

- Permission: Everyone
- Text: `s.playlist import [link]`

| Option | Value | Meaning |
| --- | --- | --- |
| `link` | text | Playlist link |
| `attachment` | a file | Audio file |
| `name` | text | Playlist name |

### `/playlist export`

Export a playlist.

- Permission: Visibility
- Text: `s.playlist export <playlist> [format]`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |
| `format` | `json`, `txt` | File format |

### `/playlist clone`

Copy a playlist.

- Permission: Visibility
- Text: `s.playlist clone <playlist> [name]`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |
| `name` | text | New name |

### `/playlist visibility`

Show or change visibility.

- Permission: Playlist owner
- Text: `s.playlist visibility <playlist> [mode]`

| Option | Value | Meaning |
| --- | --- | --- |
| `playlist` (required) | text | Playlist name or ID |
| `mode` | `private`, `unlisted`, `public` | Visibility |

## Personal

### `/favorite add`

Add a favorite.

- Permission: Everyone
- Text: `s.favorite add [query]`
- Short for `favorite`: `fav`

| Option | Value | Meaning |
| --- | --- | --- |
| `query` | text | Search text or link |

### `/favorite remove`

Remove favorites.

- Permission: Everyone
- Text: `s.favorite remove <positions>`

| Option | Value | Meaning |
| --- | --- | --- |
| `positions` (required) | text | Positions such as 2,5-8 |

### `/favorite list`

List favorites.

- Permission: Everyone
- Text: `s.favorite list [page]`

| Option | Value | Meaning |
| --- | --- | --- |
| `page` | whole number | Page number |

### `/favorite play`

Play your favorites.

- Permission: Voice member
- Text: `s.favorite play`

| Option | Value | Meaning |
| --- | --- | --- |
| `shuffle` | `true` or `false` | Shuffle the new order |

### `/history show`

Show your history.

- Permission: Own history
- Text: `s.history show [page]`
- Short for `history`: `hist`

| Option | Value | Meaning |
| --- | --- | --- |
| `page` | whole number | Page number |

### `/history replay`

Queue an item from history.

- Permission: Voice member
- Text: `s.history replay <position>`

| Option | Value | Meaning |
| --- | --- | --- |
| `position` (required) | whole number | History position |

### `/history clear`

Clear your history.

- Permission: Own history
- Text: `s.history clear`

## Information

### `/nowplaying`

Show the current track.

- Permission: Everyone
- Text: `s.nowplaying`
- Short for `nowplaying`: `np`

### `/songinfo`

Recording details.

- Permission: Everyone
- Text: `s.songinfo [query]`
- Short for `songinfo`: `si`

| Option | Value | Meaning |
| --- | --- | --- |
| `query` | text | Search text or link |

### `/lyrics`

Show lyrics.

- Permission: Everyone
- Text: `s.lyrics [query]`
- Short for `lyrics`: `ly`

| Option | Value | Meaning |
| --- | --- | --- |
| `query` | text | Search text or link |
| `provider` | text | Lyrics provider |
| `format` | `auto`, `synced`, `plain` | Lyrics format |

## Automation

### `/autoplay`

Continue with related tracks.

- Permission: Session owner, admin
- Text: `s.autoplay [mode]`
- Short for `autoplay`: `ap`

| Option | Value | Meaning |
| --- | --- | --- |
| `mode` | `on`, `off`, `status` | on, off or status; switches over without it |

### `/sleep set`

Stop after a timer.

- Permission: Session owner, admin
- Text: `s.sleep set <time>`

| Option | Value | Meaning |
| --- | --- | --- |
| `amount` (required) | whole number | Duration |
| `unit` | `second`, `minute`, `hour` | Unit |

### `/sleep cancel`

Cancel the sleep timer.

- Permission: Session owner, admin
- Text: `s.sleep cancel`

## Settings

### `/settings user`

Your preferences.

- Permission: Everyone
- Text: `s.settings user`
- Short for `settings`: `setting`

| Option | Value | Meaning |
| --- | --- | --- |
| `display` | `auto`, `en`, `vi` | Language the bot answers you in |
| `language` | `auto` or a [vocal language](#vocal-languages) | Preferred vocal language |
| `provider` | `auto` or a [provider](#providers) | Source provider |
| `mode` | `strict`, `exact`, `best` | Matching mode |
| `history` | `true` or `false` | Keep listening history |
| `lyrics` | `auto`, `synced`, `plain` | Lyrics format |
| `quality` | `auto`, `performance`, `turbo`, `balanced`, `quality`, `premium`, `max` | Quality preference |
| `autoplay` | `auto`, `on`, `off` | Autoplay preference |
| `panel` | `auto`, `detailed`, `compact` | How much the player panel shows for your songs |

### `/settings guild`

Server settings.

- Permission: Admin
- Text: `s.settings guild`

| Option | Value | Meaning |
| --- | --- | --- |
| `prefix` | text | Command prefix |
| `announce` | `true` or `false` | Announce tracks |
| `vote_percent` | whole number | Votes needed, percent |
| `allowed_channels` | text | Text channel IDs, or `all` |
| `queue_limit` | whole number | Maximum queue length |
| `voice_timeout` | whole number | Idle seconds before leaving |
| `quality` | `performance`, `turbo`, `balanced`, `quality`, `premium`, `max` | Default quality |
| `autoplay` | `true` or `false` | Default autoplay |
| `music_only` | `true` or `false` | Leave out what is not music in YouTube videos |
| `hints` | `true` or `false` | Tell now and then what else the bot can do |
| `panel` | `detailed`, `compact` | How much the player panel shows |

### `/settings reset`

Reset settings.

- Permission: Own, or admin for guild
- Text: `s.settings reset [scope]`

| Option | Value | Meaning |
| --- | --- | --- |
| `scope` | `user`, `guild` | user or guild |

## Provider

### `/provider list`

Enabled providers.

- Permission: Everyone
- Text: `s.provider list`

### `/provider status`

Provider health.

- Permission: Everyone
- Text: `s.provider status [provider]`

| Option | Value | Meaning |
| --- | --- | --- |
| `provider` | a [provider](#providers) | Source provider |

### `/provider info`

Provider details.

- Permission: Everyone
- Text: `s.provider info <provider>`

| Option | Value | Meaning |
| --- | --- | --- |
| `provider` (required) | a [provider](#providers) | Provider |

## System

### `/help`

Command help.

- Permission: Everyone
- Text: `s.help [command]`
- Short for `help`: `?`, `h`

| Option | Value | Meaning |
| --- | --- | --- |
| `command` | text | Command name |

### `/ping`

Latency.

- Permission: Everyone
- Text: `s.ping`

### `/stats`

Runtime statistics.

- Permission: Everyone
- Text: `s.stats`

### `/about`

About Serenya.

- Permission: Everyone
- Text: `s.about`

### `/invite`

Invite link.

- Permission: Everyone
- Text: `s.invite`

### `/support`

Support link.

- Permission: Everyone
- Text: `s.support`

## Administration

### `/cleanup`

Delete recent bot and command messages.

- Permission: Manage Messages
- Text: `s.cleanup [amount]`
- Short for `cleanup`: `clean`

| Option | Value | Meaning |
| --- | --- | --- |
| `amount` | whole number | Messages to check (1-2000) |

### `/diagnostics guild`

Server diagnostics.

- Permission: Admin
- Slash command only

### `/diagnostics voice`

Voice diagnostics.

- Permission: Admin
- Slash command only

### `/admin reload`

Reload configuration.

- Permission: Bot owner
- Slash command only

### `/admin diagnostics`

Host diagnostics.

- Permission: Bot owner
- Slash command only

### `/admin provider-test`

Test providers.

- Permission: Bot owner
- Slash command only

| Option | Value | Meaning |
| --- | --- | --- |
| `provider` | a [provider](#providers) | Source provider |

### `/admin cache`

Cache status or clear.

- Permission: Bot owner
- Slash command only

| Option | Value | Meaning |
| --- | --- | --- |
| `action` | `status`, `clear` | status or clear |

### `/admin sessions`

Active sessions.

- Permission: Bot owner
- Slash command only

### `/admin preflight`

Run capability checks.

- Permission: Bot owner
- Slash command only

### `/admin maintenance`

Maintenance mode.

- Permission: Bot owner
- Slash command only

| Option | Value | Meaning |
| --- | --- | --- |
| `mode` | `on`, `off`, `status` | on, off or status; switches over without it |

### `/server list`

Servers the bot is in.

- Permission: Bot owner
- Slash command only

| Option | Value | Meaning |
| --- | --- | --- |
| `page` | whole number | Page number |

### `/benchmark`

Measure memory, CPU and speed.

- Permission: Bot owner
- Slash command only

| Option | Value | Meaning |
| --- | --- | --- |
| `seconds` (required) | whole number | How long to measure, 1-300 |
| `probes` | `true` or `false` | Then test the providers and audio processing |

## Audio effects

An effect can be switched by its own word, such as `s.nightcore` or `s.tempo 1.2`.

| Category | Effect | Word |
| --- | --- | --- |
| spatial | `3d` | `s.3d` |
| spatial | `8d` | `s.8d` |
| spatial | `16d` | `s.16d` |
| spatial | `surround` | `s.surround` |
| spatial | `autopan` | `s.autopan` |
| enhanced | `bassboost` | `s.bassboost` |
| enhanced | `trebleboost` | `s.trebleboost` |
| enhanced | `vocalboost` | `s.vocalboost` |
| enhanced | `clarity` | `s.clarity` |
| enhanced | `denoise` | `s.denoise` |
| enhanced | `lofi` | `s.lofi` |
| reverb | `small` | `s.smallroom` |
| reverb | `medium` | `s.mediumroom` |
| reverb | `large` | `s.largeroom` |
| reverb | `bathroom` | `s.bathroom` |
| reverb | `chamber` | `s.chamber` |
| reverb | `concert` | `s.concert` |
| reverb | `church` | `s.church` |
| reverb | `cathedral` | `s.cathedral` |
| reverb | `arena` | `s.arena` |
| reverb | `cave` | `s.cave` |
| reverb | `plate` | `s.plate` |
| reverb | `spring` | `s.spring` |
| reverb | `gated` | `s.gated` |
| reverb | `reverse` | `s.reversereverb` |
| reverb | `shimmer` | `s.shimmer` |
| reverb | `ambient` | `s.ambient` |
| reverb | `modulated` | `s.modulated` |
| reverb | `infinite` | `s.infinite` |
| reverb | `vocal` | `s.vocalreverb` |
| stereo | `widener` | `s.widener` |
| stereo | `narrower` | `s.narrower` |
| stereo | `enhancer` | `s.enhancer` |
| stereo | `swap` | `s.channelswap` |
| stereo | `mono` | `s.mono` |
| stereo | `left` | `s.leftpan` |
| stereo | `right` | `s.rightpan` |
| speed | `nightcore` | `s.nightcore` |
| speed | `daycore` | `s.daycore` |
| speed | `slowed` | `s.slowed` |
| speed | `super-slowed` | `s.super-slowed` |
| speed | `sped-up` | `s.sped-up` |
| speed | `tempo` | `s.tempo` |
| speed | `pitch` | `s.pitch` |
| speed | `slowed-reverb` | `s.slowed-reverb` |
| transition | `fade-in` | `s.fade-in` |
| transition | `fade-out` | `s.fade-out` |
| transition | `smooth` | `s.smooth` |
| transition | `crossfade` | `s.crossfade` |
| transition | `smart-mix` | `s.smart-mix` |

## Providers

`youtube`, `youtubemusic`, `spotify`, `soundcloud`, `applemusic`, `deezer`, `netease`, `qqmusic`, `bilibili`, `niconico`, `audius`, `jamendo`, `audiomack`, `bandcamp`, `hearthis`, `archive`, `gdrive`, `facebook`, `tiktok`, `twitch`, `radio`, `direct`

## Vocal languages

| Code | Language |
| --- | --- |
| `vi` | Tiếng Việt (Vietnamese) |
| `en` | English |
| `zh` | 中文 普通话 (Mandarin) |
| `yue` | 中文 粵語 (Cantonese) |
| `ja` | 日本語 (Japanese) |
| `ko` | 한국어 (Korean) |
| `th` | ไทย (Thai) |
| `id` | Bahasa Indonesia |
| `ms` | Bahasa Melayu (Malay) |
| `tl` | Filipino |
| `km` | ខ្មែរ (Khmer) |
| `lo` | ລາວ (Lao) |
| `hi` | हिन्दी (Hindi) |
| `es` | Español (Spanish) |
| `pt` | Português (Portuguese) |
| `fr` | Français (French) |
| `de` | Deutsch (German) |
| `it` | Italiano (Italian) |
| `ru` | Русский (Russian) |
| `ar` | العربية (Arabic) |
| `tr` | Türkçe (Turkish) |
| `pl` | Polski (Polish) |
| `nl` | Nederlands (Dutch) |
| `my` | မြန်မာ (Burmese) |
