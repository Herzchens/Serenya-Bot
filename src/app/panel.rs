//! The Now Playing panel (section 1 of the response specification).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use limare::MAX_VOLUME;
use resonare::TrackInfo;
use serenity::futures::future::BoxFuture;
use serenya_store::PlaylistId;

use super::{App, Caller, Outcome, warn};
use crate::commands::invocation::parse_prefix;
use crate::commands::registry::prefix_words;
use crate::domain::input::format_time;
use crate::domain::queue::{Entry, LoopMode};
use crate::language;
use crate::session::state::{OnAir, Status};
use crate::tr;
use crate::ui::events::Event;
use crate::ui::reply::{
    Button, ButtonStyle, Choice, Drawn as Drawing, Modal, Reply, Row, Tone, counted, escape,
    truncate,
};
use crate::ui::views::{ascii_bar, link_label, name, spoken};

/// Everything the panel shows about the session, read at one instant.
struct Snapshot {
    drawn: Drawing,
    compact: bool,
    entry: Entry,
    position: Duration,
    status: Status,
    repeat: LoopMode,
    volume: u16,
    autoplay: bool,
    stay: bool,
    sleeping: bool,
    seekable: bool,
    on_air: Option<OnAir>,
    advert: bool,
    left_out: Duration,
    has_previous: bool,
    channel: Option<u64>,
    listeners: usize,
    owner: Option<u64>,
    vote: Option<(usize, usize)>,
    next: Option<TrackInfo>,
    waiting: usize,
    waiting_time: Duration,
}

/// Where a Now Playing panel was posted.
pub trait PanelMessage: Send + Sync {
    /// Replaces the panel; `false` once the message can no longer be edited.
    fn show(&self, reply: Reply) -> BoxFuture<'_, bool>;

    /// Sends the panel anew at the bottom of the channel and removes this
    /// message. `None` when it could not be sent.
    fn repost(&self, reply: Reply) -> BoxFuture<'_, Option<Arc<dyn PanelMessage>>>;

    fn remove(&self) -> BoxFuture<'_, ()>;
}

/// The messages that are the panel of a session right now, of every account of
/// the process, so that a cleanup by any of them leaves them alone.
#[derive(Default)]
pub struct LivePanels(Mutex<HashSet<u64>>);

impl LivePanels {
    fn ids(&self) -> MutexGuard<'_, HashSet<u64>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn contains(&self, message: u64) -> bool {
        self.ids().contains(&message)
    }

    /// Lists `message` for as long as what is returned lives.
    pub fn list(self: &Arc<Self>, message: u64) -> Listed {
        self.ids().insert(message);
        Listed {
            panels: self.clone(),
            message,
        }
    }
}

/// A message's place among the [`LivePanels`].
pub struct Listed {
    panels: Arc<LivePanels>,
    message: u64,
}

impl Listed {
    pub fn panels(&self) -> &Arc<LivePanels> {
        &self.panels
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.panels.ids().remove(&self.message);
    }
}

/// The one panel of a server's session.
pub(crate) struct Panel {
    caller: Caller,
    /// A redraw is already waiting to run.
    queued: AtomicBool,
    /// Something was posted below it, so it has to move.
    covered: AtomicBool,
    /// How often something was picked in its menu.
    picked: AtomicU32,
    /// Held while drawing, so that edits go out in order.
    drawing: tokio::sync::Mutex<Drawn>,
}

/// The message in the channel and the play of a queue entry it was posted for.
struct Drawn {
    message: Arc<dyn PanelMessage>,
    play: Option<(u64, u64)>,
    compact: bool,
    posted: Instant,
    /// Draws it again when the bar has moved.
    timer: Option<tokio::task::AbortHandle>,
}

/// How long a panel may be drawn again just for its bar. Discord refuses most
/// edits of a message that is an hour old, and the panel needs those it gets.
const MOVING: Duration = Duration::from_secs(55 * 60);

/// Edits an account spends on the bars of all its panels, in a second. Discord
/// allows it 50 requests, and the answers to commands come first.
const MOVES_PER_SECOND: u32 = 10;

/// When a bar of `duration` is drawn again, with `panels` of them in use: about
/// when it has moved, and never so late that it seems stuck.
fn next_move(duration: Duration, panels: usize) -> Duration {
    let fair = u32::try_from(panels).unwrap_or(u32::MAX) / MOVES_PER_SECOND;
    (duration / SEGMENTS as u32)
        .clamp(Duration::from_secs(10), Duration::from_secs(30))
        .max(Duration::from_secs(fair.into()))
}

/// Lets the announcement of a new track arrive before the panel moves
/// below it.
const AFTER_ANNOUNCEMENT: Duration = Duration::from_millis(1200);

/// How long an answer to a press on the panel stays. The panel goes on
/// showing what came of it.
const SAID: Duration = Duration::from_secs(20);

/// Sleep choices offered by the panel, in minutes.
const SLEEP_MINUTES: [u32; 4] = [15, 30, 60, 120];

/// What a press on the panel changes the volume by, in percent.
const VOLUME_STEP: u16 = 10;

/// Segments of the progress bar, both ends included.
const SEGMENTS: usize = 12;

/// The menu of the panel, followed by how often it was used.
pub const PLAYER_MENU: &str = "advanced:player:";

/// The advanced actions, in the order of the specification.
const ADVANCED: [(&str, &str); 7] = [
    ("seek", "adv_seek"),
    ("quality", "adv_quality"),
    ("247", "stay"),
    ("save", "adv_save"),
    ("history", "adv_history"),
    ("reconnect", "adv_reconnect"),
    ("leave", "adv_leave"),
];

/// Embed fields Discord allows.
const FIELDS: usize = 25;

/// What the short form of the panel has in its menu, before the advanced
/// actions. The long form has a button for each.
const TUCKED: [(&str, &str); 15] = [
    ("quieter", "btn_quieter"),
    ("louder", "btn_louder"),
    ("rw", "btn_rewind"),
    ("fw", "btn_forward"),
    ("loop", "btn_loop"),
    ("autoplay", "autoplay"),
    ("sleep", "btn_sleep"),
    ("filters", "btn_filters"),
    ("lyrics", "btn_lyrics"),
    ("songinfo", "btn_songinfo"),
    ("mute", "btn_muted"),
    ("volume", "btn_volume"),
    ("favorite", "btn_favorite"),
    ("shuffle", "btn_shuffle"),
    ("refresh", "adv_refresh"),
];

/// What makes no sense for a broadcast.
fn is_for_songs(action: &str) -> bool {
    matches!(
        action,
        "rw" | "fw" | "seek" | "loop" | "autoplay" | "lyrics" | "shuffle"
    )
}

fn yes_no(on: bool) -> String {
    if on {
        tr!("value.yes")
    } else {
        tr!("value.no")
    }
}

fn on_off(on: bool) -> String {
    if on {
        tr!("value.on")
    } else {
        tr!("value.off")
    }
}

/// A loop mode in the language spoken.
pub(super) fn loop_mode(mode: LoopMode) -> String {
    match mode {
        LoopMode::Off => tr!("value.loop_off"),
        LoopMode::Track => tr!("value.loop_track"),
        LoopMode::Queue => tr!("value.loop_queue"),
    }
}

fn capital(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// `https` page links only, written so that they cannot break the markdown.
fn linkable(url: &str) -> bool {
    url.starts_with("https://") && !url.contains(['>', ' ', '\n'])
}

/// Discord flows inline fields in up to three columns. An empty third one
/// keeps the pairs of the specification side by side, as far as the field
/// limit allows.
fn in_pairs(fields: Vec<(String, String)>) -> Vec<(String, String)> {
    const BLANK: &str = "\u{200b}";
    let mut spare = FIELDS.saturating_sub(fields.len());
    let mut out = Vec::with_capacity(FIELDS);
    for (index, field) in fields.into_iter().enumerate() {
        out.push(field);
        if index % 2 == 1 && spare > 0 {
            out.push((BLANK.to_owned(), BLANK.to_owned()));
            spare -= 1;
        }
    }
    out.truncate(FIELDS);
    out
}

impl Snapshot {
    /// What the menu calls `name`. An entry has no colour of its own, so one
    /// that is switched on carries it, as its button does in the long form.
    fn label(&self, name: &str) -> String {
        let (name, mark) = match name {
            "mute" if self.volume == 0 => ("unmute", " 🔴"),
            "mute" => (name, " 🟢"),
            "loop" if self.repeat != LoopMode::Off => (name, " 🟢"),
            "autoplay" if self.autoplay => (name, " 🟢"),
            "sleep" if self.sleeping => (name, " 🟢"),
            "247" if self.stay => (name, " 🟢"),
            _ => (name, ""),
        };
        let tucked = name == "unmute" || TUCKED.iter().any(|(tucked, _)| *tucked == name);
        let kind = if tucked { "button" } else { "advanced" };
        format!("{}{mark}", language::text(&format!("{kind}.{name}"), &[]))
    }
}

impl App {
    pub(super) fn icon(&self, name: &str) -> Option<String> {
        self.services.emoji(self.platform.application_id(), name)
    }

    /// A control: its icon alone, or its name where there is no icon.
    fn button(&self, name: &str, icon: &str, style: ButtonStyle) -> Button {
        let label = crate::language::text(&format!("button.{name}"), &[]);
        let mut button = Button::new(format!("control:{name}"), label, style);
        button.emoji = self.icon(icon);
        button
    }

    /// The bar of the seven segment emojis, or the ASCII one if any of them
    /// is missing; then the times.
    pub(super) fn progress(&self, position: Duration, duration: Option<Duration>) -> String {
        let Some(duration) = duration.filter(|d| !d.is_zero()) else {
            return tr!("queue.live_position", time = format_time(position));
        };
        let ratio = (position.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0);
        let times = format!(
            "{} / {}",
            format_time(position.min(duration)),
            format_time(duration)
        );
        format!("{}\n{times}", self.bar(ratio))
    }

    fn bar(&self, ratio: f64) -> String {
        let at = ((ratio * SEGMENTS as f64) as usize).min(SEGMENTS - 1);
        let custom: Option<String> = (0..SEGMENTS)
            .map(|i| {
                let part = match i {
                    _ if i == at => "bar_cursor",
                    0 => "bar_start_full",
                    _ if i == SEGMENTS - 1 => "bar_end_empty",
                    _ if i < at => "bar_mid_full",
                    _ => "bar_mid_empty",
                };
                self.icon(part)
            })
            .collect();
        custom.unwrap_or_else(|| ascii_bar(at, SEGMENTS))
    }

    /// Gives the actions of the other cards their icons too.
    pub(super) fn illustrate(&self, mut reply: Reply) -> Reply {
        for row in &mut reply.rows {
            let Row::Buttons(buttons) = row else {
                continue;
            };
            for button in buttons {
                let mut parts = button.action.split(':');
                let icon = match (parts.next(), button.action.rsplit(':').next()) {
                    (Some("view"), Some("queue")) => "btn_queue",
                    (Some("batch"), Some("steer")) | (Some("found"), Some("next")) => "btn_steer",
                    (Some("batch"), Some("remove")) => "btn_remove",
                    (Some("found"), Some("play")) => "btn_resume",
                    (Some("found"), Some("save")) => "adv_save",
                    _ => continue,
                };
                button.emoji = self.icon(icon);
            }
        }
        reply
    }

    fn controls(&self, now: &Snapshot, picked: u32) -> Vec<Row> {
        use ButtonStyle::{Danger, Secondary, Success};
        let toggle = match now.status {
            Status::Paused | Status::Held => self.button("resume", "btn_resume", Secondary),
            _ => self.button("pause", "btn_pause", Secondary),
        };
        let mut previous = self.button("previous", "btn_previous", Secondary);
        previous.disabled = !now.has_previous;
        let mut rewind = self.button("rw", "btn_rewind", Secondary);
        let mut forward = self.button("fw", "btn_forward", Secondary);
        rewind.disabled = !now.seekable;
        forward.disabled = !now.seekable;
        let repeat = match now.repeat {
            LoopMode::Off => self.button("loop", "btn_loop", Secondary),
            LoopMode::Track => self.button("loop", "btn_loop_one", Success),
            LoopMode::Queue => self.button("loop", "btn_loop_on", Success),
        };
        let autoplay = if now.autoplay {
            self.button("autoplay", "btn_autoplay_on", Success)
        } else {
            self.button("autoplay", "autoplay", Secondary)
        };
        let sleep = if now.sleeping { Success } else { Secondary };
        let mute = if now.volume == 0 {
            self.button("unmute", "btn_muted", Danger)
        } else {
            self.button("mute", "btn_sound", Success)
        };
        let mut quieter = self.button("quieter", "btn_quieter", Secondary);
        let mut louder = self.button("louder", "btn_louder", Secondary);
        quieter.disabled = now.volume == 0;
        louder.disabled = now.volume >= MAX_VOLUME;
        let live = now.entry.track.live;
        let tucked = TUCKED.iter().filter(|_| now.compact);
        let advanced = tucked
            .filter(|(name, _)| now.seekable || !matches!(*name, "rw" | "fw"))
            .chain(&ADVANCED)
            .filter(|(name, _)| !(live && is_for_songs(name)))
            // That one has a button then.
            .filter(|(name, _)| !(live && !now.compact && *name == "leave"))
            .map(|(name, icon)| Choice {
                value: (*name).to_owned(),
                label: now.label(name),
                selected: false,
                emoji: self.icon(icon),
            })
            .collect();
        let menu = Row::Select {
            action: format!("{PLAYER_MENU}{picked}"),
            placeholder: if now.compact {
                tr!("panel.more")
            } else {
                tr!("advanced.placeholder")
            },
            choices: advanced,
        };
        let skip = self.button("skip", "btn_skip", Secondary);
        let shuffle = self.button("shuffle", "btn_shuffle", Secondary);
        let sleep = self.button("sleep", "btn_sleep", sleep);
        let stop = self.button("stop", "btn_stop", Danger);
        let favorite = self.button("favorite", "btn_favorite", Secondary);
        let queue = self.button("queue", "btn_queue", Secondary);
        let filters = self.button("filters", "btn_filters", Secondary);
        let songinfo = self.button("songinfo", "btn_songinfo", Secondary);
        let volume = self.button("volume", "btn_volume", Secondary);
        let refresh = self.button("refresh", "adv_refresh", Secondary);
        if now.compact {
            return vec![
                Row::Buttons(vec![previous, toggle, skip, stop, queue]),
                menu,
            ];
        }
        if live {
            // A broadcast has no end that the bot would leave after.
            let leave = self.button("leave", "adv_leave", Danger);
            return vec![
                Row::Buttons(vec![previous, toggle, skip, sleep, stop]),
                Row::Buttons(vec![favorite, queue, filters, songinfo, refresh]),
                Row::Buttons(vec![mute, quieter, volume, louder, leave]),
                menu,
            ];
        }
        let lyrics = self.button("lyrics", "btn_lyrics", Secondary);
        vec![
            Row::Buttons(vec![previous, rewind, toggle, forward, skip]),
            Row::Buttons(vec![shuffle, repeat, autoplay, sleep, stop]),
            Row::Buttons(vec![favorite, queue, filters, lyrics, songinfo]),
            Row::Buttons(vec![mute, quieter, volume, louder, refresh]),
            menu,
        ]
    }
}

impl App {
    async fn snapshot(&self, caller: Caller) -> Result<Option<Snapshot>, super::Failed> {
        let Some(session) = self.session(caller.guild).await else {
            return Ok(None);
        };
        // Before anything is read, so that a later change is not missed.
        let redraws = self.redraws(caller.guild).load(Ordering::Acquire);
        let now = session
            .run(move |state, position| {
                let status = state.status();
                let entry = state.queue.current()?.clone();
                let waiting = || state.queue.waiting();
                Some(Snapshot {
                    drawn: Drawing {
                        play: (entry.id.0, state.play_number()),
                        changes: state.changes,
                        redraws,
                        compact: state.settings.compact_panel,
                    },
                    compact: state.settings.compact_panel,
                    position: if let Some(target) = state.seeking() {
                        target
                    } else if status == Status::Held {
                        state.checkpoint()
                    } else {
                        position
                    },
                    status,
                    repeat: state.queue.loop_mode,
                    volume: state.volume(),
                    autoplay: state.autoplay,
                    stay: state.stay_247,
                    sleeping: state.is_sleeping(),
                    has_previous: state.queue.history().next().is_some(),
                    vote: state.skip_vote(),
                    seekable: state.is_seekable() && !entry.track.live,
                    on_air: state.on_air().cloned(),
                    advert: state.has_advert(),
                    left_out: state.left_out(),
                    channel: state.channel,
                    listeners: state.presence.0.len(),
                    owner: state.session_owner,
                    next: waiting().next().map(|e| e.track.clone()),
                    waiting: state.queue.len(),
                    waiting_time: waiting().filter_map(|e| e.track.duration).sum(),
                    entry,
                })
            })
            .await?;
        let Some(mut now) = now else {
            return Ok(None);
        };
        // Like its language, the form is the choice of who the song is for.
        let own = self.services.store.user_settings(now.entry.owner).await?;
        if let Some(compact) = own.compact_panel {
            now.compact = compact;
            now.drawn.compact = compact;
        }
        Ok(Some(now))
    }

    pub(super) async fn now_playing(&self, caller: Caller) -> Outcome {
        let Some(now) = self.snapshot(caller).await? else {
            let nothing = || Event::NothingPlaying.card(tr!("body.nothing_playing"));
            if language::spoken().is_some() {
                return Ok(nothing());
            }
            // The panel says it on its own, after the last track.
            let last = match self.session(caller.guild).await {
                Some(session) => session.run(|state, _| state.tongue.clone()).await?,
                None => None,
            };
            return Ok(language::spoken_in(last, nothing));
        };
        // Everyone in the channel has this one before them, so it is not for
        // the one who pressed a button on it.
        let asker = self.askers().get(&caller.guild).copied();
        let reader = match asker {
            Some((entry, user)) if entry == now.entry.id.0 => user,
            _ => now.entry.requester,
        };
        let tongue = self.services.tongue_of(reader).await;
        language::speaking(tongue, self.playing_card(caller, now)).await
    }

    /// The panel for somebody who asks for it: in their language until the
    /// track changes.
    pub(super) async fn asked_playing(&self, caller: Caller) -> Outcome {
        if let Some((entry, _)) = self.playing(caller.guild).await {
            self.askers().insert(caller.guild, (entry.0, caller.user));
        }
        self.now_playing(caller).await
    }

    async fn playing_card(&self, caller: Caller, now: Snapshot) -> Outcome {
        let track = &now.entry.track;
        let source = self
            .services
            .playing_from
            .of(self.platform.application_id(), caller.guild, &track.url)
            .unwrap_or(track.provider);
        let profile = self.services.profile_of(now.entry.owner).await;
        let quality = self.services.quality(caller.guild, now.entry.owner).await;

        let mut body = escape(&truncate(&track.artist_line(), 200));
        if let Some(album) = &track.album {
            body.push('\n');
            body.push_str(&escape(&truncate(album, 200)));
        }
        if let Some(song) = &now.on_air {
            let title = escape(&truncate(&song.title, 200));
            body.push_str(&tr!("radio.on_air", title = title));
        }
        if now.advert {
            body.push_str(&tr!("panel.advert"));
        }
        // An unknown length is not the same as a live stream.
        let mut progress = match track.duration {
            _ if track.live => format!("{}\n{}", self.bar(1.0), tr!("panel.live")),
            None => format_time(now.position),
            duration => self.progress(now.position, duration),
        };
        let left_out = now.left_out.as_secs_f64().round() as u64;
        if left_out > 0 {
            progress.push_str(&tr!("panel.left_out", seconds = left_out));
        }
        let cover = now.on_air.as_ref().and_then(|song| song.cover.clone());

        // The provider's emoji and name, linking to the recording where the
        // link is that provider's own.
        let provider = |id: resonare::ProviderId| {
            let label = self.source_label(id);
            if id == track.provider && linkable(&track.url) {
                let name = id.display_name();
                label.replacen(name, &format!("[{name}]({})", track.url), 1)
            } else {
                label
            }
        };
        let who = if now.entry.autoplay {
            tr!("queue.by_autoplay")
        } else {
            format!("<@{}>", now.entry.requester)
        };
        let marked = |icon: &str, text: String| match self.icon(icon) {
            Some(icon) => format!("{icon} {text}"),
            None => text,
        };
        let speed = super::audio::speed(&profile);
        let filters = super::audio::labels(&profile);
        let cover = cover.or_else(|| track.artwork.clone());
        let rows = self.controls(&now, self.picked(caller.guild));
        let waiting = counted(now.waiting as u64, "waiting_track");
        let next = now.next.as_ref().map(|next| {
            let title = link_label(name(next), 100);
            if linkable(&next.url) {
                format!("{}[{title}]({})", self.source_icon(next.provider), next.url)
            } else {
                title
            }
        });
        if now.compact {
            let mut lines = vec![body, progress];
            // The title has the icon of where the song was asked for.
            if source != track.provider {
                lines.push(format!("{}: {}", tr!("field.source"), provider(source)));
            }
            let volume = tr!("value.volume", percent = now.volume);
            let volume = format!("{}: {volume}", tr!("field.volume"));
            lines.push(match now.channel {
                Some(channel) => format!("{}: <#{channel}> · {volume}", tr!("panel.voice")),
                None => volume,
            });
            lines.push(format!(
                "{} · {}: {} kbps",
                tr!("panel.requested_by", who = who),
                tr!("panel.quality"),
                quality.bitrate_kbps()
            ));
            if let Some(owner) = now.owner.filter(|o| *o != now.entry.requester) {
                lines.push(format!("{}: <@{owner}>", tr!("field.owner")));
            }
            if !filters.is_empty() {
                lines.push(format!("{}: {}", tr!("panel.filters"), filters.join(", ")));
            }
            if let Some(next) = next {
                lines.push(format!("{}: {next}", tr!("field.next")));
            }
            lines.retain(|line| !line.is_empty());
            let mut small = Vec::new();
            if !track.live && now.repeat != LoopMode::Off {
                small.push(format!("{}: {}", tr!("field.loop"), loop_mode(now.repeat)));
            }
            if !track.live && now.autoplay {
                small.push(tr!("field.autoplay"));
            }
            if now.stay {
                small.push(tr!("field.stay"));
            }
            if now.sleeping {
                small.push(tr!("field.sleep"));
            }
            if let Some(speed) = speed {
                small.push(tr!("value.speed", speed = speed));
            }
            if let Some((have, need)) = now.vote {
                let votes = tr!("value.vote", have = have, need = need);
                small.push(format!("{} {votes}", tr!("field.vote")));
            }
            if now.waiting > 0 {
                small.push(waiting);
                if !now.waiting_time.is_zero() {
                    small.push(spoken(now.waiting_time));
                }
            }
            let mut title = link_label(name(track), 200);
            if linkable(&track.url) {
                title = format!("[{title}]({})", track.url);
            }
            if track.provider != resonare::ProviderId::Direct {
                title.insert_str(0, &self.source_icon(track.provider));
            }
            let mut card = Reply::info(lines.join("\n")).title(title).thumbnail(cover);
            if !small.is_empty() {
                card = card.footer(small.join(" · "));
            }
            card.panel = true;
            card.drawn = Some(now.drawn);
            card.rows = rows;
            return Ok(card);
        }
        let mut card = Reply::info(format!("{body}\n\n{progress}").trim().to_owned())
            .title(truncate(name(track), 200))
            .thumbnail(cover)
            .embed();
        card.panel = true;
        card.drawn = Some(now.drawn);
        if linkable(&track.url) {
            card.url = Some(track.url.clone());
        }

        let mut fields = vec![
            (tr!("field.requester"), who),
            (tr!("field.source"), provider(source)),
        ];
        if source != track.provider {
            fields.push((tr!("field.requested_from"), provider(track.provider)));
            fields.push((tr!("field.match"), tr!("value.matched")));
        }
        if !track.live {
            let lyrics = match &self.services.lyrics {
                Some(_) => self.sung_in(caller.guild, track).text(),
                None => tr!("value.disabled"),
            };
            fields.push((tr!("field.lyrics"), lyrics));
        }
        if let Some(language) = &track.language {
            fields.push((tr!("field.language"), escape(language)));
        }
        fields.push((
            tr!("field.quality"),
            tr!(
                "value.quality",
                preset = capital(quality.key()),
                kbps = quality.bitrate_kbps()
            ),
        ));
        fields.push((
            tr!("field.volume"),
            tr!("value.volume", percent = now.volume),
        ));
        if !track.live {
            fields.push((tr!("field.seekable"), yes_no(now.seekable)));
        }
        if let Some(isrc) = &track.isrc {
            fields.push((tr!("field.isrc"), escape(isrc)));
        }
        if !track.live {
            fields.push((tr!("field.loop"), loop_mode(now.repeat)));
            let autoplay = on_off(now.autoplay);
            fields.push((tr!("field.autoplay"), marked("autoplay", autoplay)));
        }
        if let Some(channel) = now.channel {
            fields.push((tr!("field.channel"), format!("<#{channel}>")));
            fields.push((tr!("field.listeners"), now.listeners.to_string()));
        }
        if let Some(owner) = now.owner {
            fields.push((tr!("field.owner"), format!("<@{owner}>")));
        }
        let stay = if now.stay {
            tr!("value.enabled")
        } else {
            tr!("value.disabled")
        };
        fields.push((tr!("field.stay"), marked("stay", stay)));
        if now.sleeping {
            fields.push((tr!("field.sleep"), tr!("value.on")));
        }
        if let Some(speed) = speed {
            fields.push((tr!("field.speed"), tr!("value.speed", speed = speed)));
        }
        if !filters.is_empty() {
            fields.push((tr!("field.filters"), filters.join(", ")));
        }
        if let Some((have, need)) = now.vote {
            fields.push((
                tr!("field.vote"),
                tr!("value.vote", have = have, need = need),
            ));
        }
        if let Some(next) = next {
            fields.push((tr!("field.next"), next));
        }
        card.fields = in_pairs(fields);
        if !track.live || now.waiting > 0 {
            let time = spoken(now.waiting_time);
            card = card.footer(tr!("card.summary", waiting = waiting, time = time));
        }
        card.rows = rows;
        Ok(card)
    }

    /// The panel to post, when there is something to show.
    pub async fn panel_card(&self, caller: Caller) -> Option<Reply> {
        self.now_playing(caller)
            .await
            .ok()
            .filter(|card| card.panel)
    }

    /// The queue entry being heard and which play it is, and whether that is
    /// ready to be shown.
    pub(super) async fn playing(&self, guild: u64) -> Option<((u64, u64), bool)> {
        let session = self.session(guild).await?;
        session
            .run(|state, _| {
                let id = state.queue.current()?.id.0;
                let play = (id, state.play_number());
                Some((play, state.status() != Status::Loading))
            })
            .await
            .ok()?
    }

    /// Makes `message` the panel of its server and removes the one before it.
    /// `drawn` comes with its card. What has changed since then is shown.
    pub async fn keep_panel(
        self: &Arc<Self>,
        caller: Caller,
        message: Arc<dyn PanelMessage>,
        drawn: Option<Drawing>,
    ) {
        let play = match drawn {
            Some(drawn) => Some(drawn.play),
            None => self.playing(caller.guild).await.map(|(play, _)| play),
        };
        // The card of `message` was drawn with the menu of the panel before it.
        let picked = self.picked(caller.guild);
        let panel = Arc::new(Panel {
            caller,
            queued: AtomicBool::new(false),
            covered: AtomicBool::new(false),
            picked: AtomicU32::new(picked),
            drawing: tokio::sync::Mutex::new(Drawn {
                message,
                play,
                compact: drawn.is_some_and(|drawn| drawn.compact),
                posted: Instant::now(),
                timer: None,
            }),
        });
        let old = self.panels().insert(caller.guild, panel.clone());
        if let Some(old) = old {
            old.drawing.lock().await.message.remove().await;
        }
        let Some(session) = self.session(caller.guild).await else {
            return;
        };
        let app = Arc::downgrade(self);
        let guild = caller.guild;
        let watched = session
            .watch(Box::new(move || {
                if let Some(app) = app.upgrade() {
                    app.panel_changed(guild);
                }
            }))
            .await;
        self.look_for_lyrics(guild).await;
        let changes = session.run(|state, _| state.changes).await;
        let current = drawn.is_none_or(|drawn| {
            let redraws = self.redraws(guild).load(Ordering::Acquire);
            changes.is_ok_and(|changes| changes == drawn.changes) && redraws == drawn.redraws
        });
        if watched.is_err() || !current {
            self.panel_changed(guild);
        } else if let Ok(mut drawn) = panel.drawing.try_lock() {
            self.keep_moving(guild, &mut drawn).await;
        }
        // Otherwise a change is being drawn, which sees to that itself.
    }

    /// Has the panel drawn again when the bar of what plays has moved. What
    /// else changes draws it too, and starts this anew.
    async fn keep_moving(self: &Arc<Self>, guild: u64, drawn: &mut Drawn) {
        if let Some(timer) = drawn.timer.take() {
            timer.abort();
        }
        let Some(session) = self.session(guild).await else {
            return;
        };
        let moving = session
            .run(|state, _| {
                let track = &state.queue.current()?.track;
                let moves = state.status() == Status::Playing && !track.live;
                track.duration.filter(|_| moves)
            })
            .await;
        // A closed session plays nothing.
        let Ok(Some(duration)) = moving else {
            return;
        };
        let wait = next_move(duration, self.panels().len());
        if drawn.posted.elapsed() + wait > MOVING {
            return;
        }
        let app = Arc::downgrade(self);
        let timer = crate::logging::spawn(async move {
            tokio::time::sleep(wait).await;
            if let Some(app) = app.upgrade() {
                app.panel_changed(guild);
            }
        });
        drawn.timer = Some(timer.abort_handle());
    }

    /// A command was answered in `channel`. A panel there moves below the
    /// answer; several answers in a row move it once.
    pub fn panel_covered(self: &Arc<Self>, guild: u64, channel: u64) {
        let covered = self
            .panels()
            .get(&guild)
            .filter(|panel| panel.caller.text_channel == channel)
            .map(|panel| panel.covered.store(true, Ordering::Release));
        if covered.is_some() {
            self.panel_changed(guild);
        }
    }

    /// Counts the redraws of `guild`, and of the few servers it shares the
    /// counter with: those cost it one edit at most.
    fn redraws(&self, guild: u64) -> &AtomicU64 {
        // The low 22 bits of an id are no good for telling servers apart.
        &self.redraws[(guild >> 22) as usize % self.redraws.len()]
    }

    /// Asks for one redraw; changes that arrive before it runs share it.
    pub fn panel_changed(self: &Arc<Self>, guild: u64) {
        self.redraws(guild).fetch_add(1, Ordering::AcqRel);
        let Some(panel) = self.panels().get(&guild).cloned() else {
            return;
        };
        if panel.queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let app = self.clone();
        crate::logging::spawn(async move { app.redraw(guild, panel).await });
    }

    /// How often something was picked in the menu of the panel.
    fn picked(&self, guild: u64) -> u32 {
        match self.panels().get(&guild) {
            Some(panel) => panel.picked.load(Ordering::Acquire),
            None => 0,
        }
    }

    /// Something was picked in the menu of the panel. Discord goes on showing it
    /// as picked and says nothing when it is picked again, so the panel gets a
    /// menu of another name, with nothing picked.
    pub(super) fn menu_used(self: &Arc<Self>, guild: u64) {
        if let Some(panel) = self.panels().get(&guild) {
            panel.picked.fetch_add(1, Ordering::AcqRel);
        }
        self.panel_changed(guild);
    }

    /// Whether `panel` is still the one of `guild`.
    fn is_kept(&self, guild: u64, panel: &Arc<Panel>) -> bool {
        let panels = self.panels();
        panels.get(&guild).is_some_and(|p| Arc::ptr_eq(p, panel))
    }

    async fn redraw(self: &Arc<Self>, guild: u64, panel: Arc<Panel>) {
        let mut drawn = panel.drawing.lock().await;
        // The one that replaced it removes its message. Posted again after
        // that, it would stay for good.
        if !self.is_kept(guild, &panel) {
            return;
        }
        // Cleared before anything is read, so that a later change is not lost.
        panel.queued.store(false, Ordering::Release);
        self.look_for_lyrics(guild).await;
        let mut playing = self.playing(guild).await;
        let mut moves = matches!(playing, Some((play, true)) if drawn.play != Some(play));
        // A song that repeats covers the panel only where that is announced.
        if moves && drawn.play.map(|p| p.0) == playing.map(|(p, _)| p.0) {
            let settings = self.services.store.guild_settings(guild).await;
            moves = settings.is_ok_and(|s| s.announce);
        }
        let covered = panel.covered.load(Ordering::Acquire);
        if moves || covered {
            tokio::time::sleep(AFTER_ANNOUNCEMENT).await;
            if !self.is_kept(guild, &panel) {
                return;
            }
            playing = self.playing(guild).await;
        }
        // Read again: what was posted while this waited is above the panel too.
        let moves = moves | panel.covered.swap(false, Ordering::AcqRel);
        let over = self.session(guild).await.is_none();
        let shown = match self.now_playing(panel.caller).await {
            Ok(card) if card.panel && (moves || card.embed == drawn.compact) => {
                let compact = !card.embed;
                match drawn.message.repost(card.clone()).await {
                    Some(message) => {
                        drawn.message = message;
                        drawn.compact = compact;
                        drawn.posted = Instant::now();
                        // One still loading is announced below the panel later.
                        if let Some((play, true)) = playing {
                            drawn.play = Some(play);
                        }
                        true
                    }
                    // Then it stays current where it is.
                    None => drawn.message.show(card).await,
                }
            }
            Ok(card) if card.panel => drawn.message.show(card).await,
            // Nothing playing: the panel waits, without controls, for the
            // next track of the session.
            Ok(card) if drawn.compact => drawn.message.show(card).await,
            Ok(card) => drawn.message.show(card.embed()).await,
            Err(_) => false,
        };
        if over {
            self.askers().remove(&guild);
            self.forget_lyrics(guild);
        }
        if over || !shown {
            let mut panels = self.panels();
            if panels.get(&guild).is_some_and(|p| Arc::ptr_eq(p, &panel)) {
                panels.remove(&guild);
            }
            return;
        }
        self.keep_moving(guild, &mut drawn).await;
    }

    /// Runs a command written as its prefix form, so that a control has the
    /// command's rules and no others.
    async fn run_line(&self, caller: Caller, line: &str) -> Outcome {
        let words = prefix_words()?;
        match parse_prefix(&words, line, None)? {
            Some(invocation) => self.route(caller, &invocation).await,
            None => warn(Event::Expired, tr!("body.expired")),
        }
    }

    /// After a change made from the panel, the panel shows it at once. What was
    /// done and by whom is said to everybody, for a while.
    async fn changed(&self, caller: Caller, line: &str) -> Outcome {
        let reply = by(caller, self.run_line(caller, line).await?);
        // A vote is said on its own, and stays for the others to see.
        if reply.tone != Tone::Success {
            return Ok(reply);
        }
        let panel = self.now_playing(caller).await?;
        if !panel.panel {
            return Ok(reply);
        }
        let command = line.split(' ').next().unwrap_or(line);
        let said = Self::dress(command, reply).vanishing(SAID);
        Ok(panel.in_place().aside(said))
    }

    pub(super) async fn press_control(&self, caller: Caller, name: &str) -> Outcome {
        match name {
            "pause" | "resume" | "skip" | "stop" | "previous" | "rw" | "fw" | "shuffle" => {
                self.changed(caller, name).await
            }
            "loop" => {
                let mode = self
                    .control(caller, |state, _, _| Ok(state.queue.loop_mode))
                    .await?;
                let next = match mode.next() {
                    LoopMode::Off => "loop off",
                    LoopMode::Track => "loop track",
                    LoopMode::Queue => "loop queue",
                };
                self.changed(caller, next).await
            }
            "autoplay" => {
                let on = self
                    .control(caller, |state, _, _| Ok(state.autoplay))
                    .await?;
                let line = if on { "autoplay off" } else { "autoplay on" };
                self.changed(caller, line).await
            }
            "mute" | "unmute" | "quieter" | "louder" => {
                let (now, before) = self
                    .control(caller, |state, _, _| {
                        Ok((state.volume(), state.volume_unmuted()))
                    })
                    .await?;
                let next = match name {
                    "mute" => 0,
                    // Turning it up from silence brings back what there was.
                    "unmute" | "louder" if now == 0 => before,
                    "unmute" => now,
                    "quieter" => now.saturating_sub(VOLUME_STEP),
                    _ => (now + VOLUME_STEP).min(MAX_VOLUME),
                };
                self.changed(caller, &format!("volume {next}")).await
            }
            "volume" => {
                let mut ask = Reply::info("").private();
                ask.modal = Some(Modal {
                    id: "modal:volume".into(),
                    title: tr!("volume.modal"),
                    label: tr!("volume.label", most = MAX_VOLUME),
                });
                Ok(ask)
            }
            "refresh" => Ok(self.now_playing(caller).await?.in_place()),
            "sleep" => {
                let choices = SLEEP_MINUTES
                    .iter()
                    .map(|m| Choice {
                        value: m.to_string(),
                        label: format_time(Duration::from_secs(u64::from(*m) * 60)),
                        selected: false,
                        emoji: None,
                    })
                    .collect();
                Ok(Event::Sleep
                    .card(tr!("advanced.sleep_hint"))
                    .toned(Tone::Info)
                    .row(Row::Select {
                        action: "advanced:sleep".into(),
                        placeholder: tr!("advanced.sleep_hint"),
                        choices,
                    })
                    .private())
            }
            "leave" => Ok(by(caller, self.run_line(caller, name).await?)),
            "favorite" => Ok(self.run_line(caller, "favorite add").await?.private()),
            "filters" => Ok(self.run_line(caller, "filter panel").await?.private()),
            "queue" | "lyrics" | "songinfo" => self.run_line(caller, name).await,
            _ => warn(Event::Expired, tr!("body.expired")),
        }
    }

    pub(super) async fn advanced(&self, caller: Caller, menu: &str, values: &[String]) -> Outcome {
        let Some(value) = values.first() else {
            return warn(Event::Expired, tr!("body.expired"));
        };
        if menu == "sleep" {
            let minutes: u32 = value.parse()?;
            let line = format!("sleep set {minutes}");
            return Ok(by(caller, self.run_line(caller, &line).await?).spending());
        }
        if menu == "save" {
            return self
                .save_current(caller, value.parse::<PlaylistId>()?)
                .await;
        }
        if TUCKED.iter().any(|(name, _)| name == value) {
            let name = match value.as_str() {
                "mute" => {
                    let silent = self.control(caller, |state, _, _| Ok(state.volume() == 0));
                    if silent.await? { "unmute" } else { "mute" }
                }
                name => name,
            };
            return self.press_control(caller, name).await;
        }
        let line = match value.as_str() {
            "seek" => {
                let mut ask = Reply::info("").private();
                ask.modal = Some(Modal {
                    id: "modal:seek".into(),
                    title: tr!("seek.modal"),
                    label: tr!("seek.label"),
                });
                return Ok(ask);
            }
            "save" => return Ok(self.save_menu(caller, "advanced:save").await?.private()),
            "quality" => "quality",
            "247" => {
                let on = self
                    .control(caller, |state, _, _| Ok(state.stay_247))
                    .await?;
                if on { "247 off" } else { "247 on" }
            }
            "history" => "history show",
            "reconnect" => "reconnect",
            "leave" => "leave",
            _ => return warn(Event::Expired, tr!("body.expired")),
        };
        let reply = self.run_line(caller, line).await?;
        Ok(match value.as_str() {
            "quality" | "history" => reply.private(),
            _ => by(caller, reply),
        })
    }

    /// What the volume form was filled with.
    pub(super) async fn volume_typed(&self, caller: Caller, values: &[String]) -> Outcome {
        let typed = values.first().map_or("", |v| v.trim());
        let number = typed.strip_suffix('%').unwrap_or(typed).trim_end();
        let percent = number.parse::<u16>().ok().filter(|p| *p <= MAX_VOLUME);
        let Some(percent) = percent else {
            return warn(
                Event::BadInput,
                tr!("volume.out_of_range", most = MAX_VOLUME),
            );
        };
        self.changed(caller, &format!("volume {percent}")).await
    }

    /// What the seek form was filled with.
    pub(super) async fn seek_to(&self, caller: Caller, values: &[String]) -> Outcome {
        let time = values.first().map_or("", |v| v.trim());
        // One word: a time, never flags or further arguments.
        if time.is_empty() || time.split_whitespace().count() != 1 || time.starts_with('-') {
            return warn(Event::BadInput, tr!("playback.give_a_time_for_example"));
        }
        self.changed(caller, &format!("seek {time}")).await
    }
}

/// Names who pressed the button: unlike a command, a press leaves no trace of
/// that.
fn by(caller: Caller, mut reply: Reply) -> Reply {
    reply.body = format!("{}\n-# <@{}>", reply.body, caller.user);
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panel_is_listed_until_it_is_let_go() {
        let panels = Arc::new(LivePanels::default());
        let first = panels.list(1);
        let second = panels.list(2);
        assert!(panels.contains(1) && panels.contains(2));
        drop(first);
        assert!(!panels.contains(1) && panels.contains(2));
        drop(second);
        assert!(!panels.contains(2));
    }

    #[test]
    fn bars_move_in_time_and_share_what_discord_allows() {
        let after = |seconds, panels| next_move(Duration::from_secs(seconds), panels).as_secs();
        assert_eq!(after(60, 1), 10);
        assert_eq!(after(240, 1), 20);
        assert_eq!(after(36_000, 1), 30);
        assert_eq!(after(60, 100), 10);
        assert_eq!(after(60, 3_000), 300);
    }
}
