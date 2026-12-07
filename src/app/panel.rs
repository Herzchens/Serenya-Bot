//! The Now Playing panel (section 1 of the response specification).

use std::time::Duration;

use super::{App, Caller, Outcome, warn};
use crate::commands::invocation::parse_prefix;
use crate::commands::registry::prefix_words;
use crate::domain::input::format_time;
use crate::domain::queue::{Entry, LoopMode};
use crate::session::state::Status;
use crate::tr;
use crate::ui::events::Event;
use crate::ui::reply::{Button, ButtonStyle, Choice, Reply, Row, Tone, counted, escape, truncate};
use crate::ui::views::{progress_bar, track_line};

/// Everything the panel shows about the session, read at one instant.
struct Snapshot {
    entry: Entry,
    position: Duration,
    status: Status,
    repeat: LoopMode,
    autoplay: bool,
    stay: bool,
    seekable: bool,
    channel: Option<u64>,
    listeners: usize,
    owner: Option<u64>,
    next: Option<String>,
    waiting: usize,
    waiting_time: Duration,
}

/// Sleep choices offered by the panel, in minutes.
const SLEEP_MINUTES: [u32; 4] = [15, 30, 60, 120];

fn button(name: &str, style: ButtonStyle) -> Button {
    let label = crate::language::text(&format!("button.{name}"), &[]);
    Button::new(format!("control:{name}"), label, style)
}

fn switched(on: bool) -> ButtonStyle {
    if on {
        ButtonStyle::Success
    } else {
        ButtonStyle::Secondary
    }
}

fn on_off(on: bool) -> String {
    if on { tr!("on") } else { tr!("off") }
}

fn controls(now: &Snapshot) -> Vec<Row> {
    use ButtonStyle::{Danger, Primary, Secondary};
    let toggle = match now.status {
        Status::Paused | Status::Held => button("resume", Primary),
        _ => button("pause", Primary),
    };
    let mut seek = [button("rw", Secondary), button("fw", Secondary)];
    for control in &mut seek {
        control.disabled = !now.seekable;
    }
    let [rewind, forward] = seek;
    let advanced =
        ["quality", "247", "history", "reconnect", "refresh", "leave"].map(|name| Choice {
            value: name.to_owned(),
            label: crate::language::text(&format!("advanced.{name}"), &[]),
            selected: false,
        });
    vec![
        Row::Buttons(vec![
            button("previous", Secondary),
            rewind,
            toggle,
            forward,
            button("skip", Secondary),
        ]),
        Row::Buttons(vec![
            button("shuffle", Secondary),
            button("loop", switched(now.repeat != LoopMode::Off)),
            button("autoplay", switched(now.autoplay)),
            button("sleep", Secondary),
            button("stop", Danger),
        ]),
        Row::Buttons(vec![
            button("favorite", Secondary),
            button("queue", Secondary),
            button("filters", Secondary),
            button("lyrics", Secondary),
            button("songinfo", Secondary),
        ]),
        Row::Select {
            action: "advanced:player".into(),
            placeholder: tr!("advanced.placeholder"),
            choices: advanced.into(),
        },
    ]
}

impl App {
    async fn snapshot(&self, caller: Caller) -> Result<Option<Snapshot>, super::Failed> {
        let Some(session) = self.session(caller.guild).await else {
            return Ok(None);
        };
        Ok(session
            .run(|state, position| {
                let status = state.status();
                let entry = state.queue.current()?.clone();
                let waiting = || state.queue.waiting();
                Some(Snapshot {
                    position: if status == Status::Held {
                        state.checkpoint()
                    } else {
                        position
                    },
                    status,
                    repeat: state.queue.loop_mode,
                    autoplay: state.autoplay,
                    stay: state.stay_247,
                    seekable: state.is_seekable() && !entry.track.live,
                    channel: state.channel,
                    listeners: state.presence.0.len(),
                    owner: state.session_owner,
                    next: waiting().next().map(|e| track_line(&e.track)),
                    waiting: state.queue.len(),
                    waiting_time: waiting().filter_map(|e| e.track.duration).sum(),
                    entry,
                })
            })
            .await?)
    }

    pub(super) async fn now_playing(&self, caller: Caller) -> Outcome {
        let Some(now) = self.snapshot(caller).await? else {
            return Ok(Event::NothingPlaying.card(tr!("body.nothing_playing")));
        };
        let track = &now.entry.track;
        let source = self
            .services
            .playing_from
            .of(caller.guild, &track.url)
            .unwrap_or(track.provider);
        let profile = self.services.profile_of(now.entry.owner).await;
        let filters = super::audio::labels(&profile);

        let mut body = escape(&truncate(&track.artist_line(), 200));
        if let Some(album) = &track.album {
            body.push('\n');
            body.push_str(&escape(&truncate(album, 200)));
        }
        let progress = progress_bar(now.position, track.duration.filter(|_| !track.live));
        body = format!("{}\n\n{progress}", body.trim_start());

        let mut card = Reply::info(body.trim().to_owned())
            .title(truncate(&track.title, 200))
            .thumbnail(track.artwork.clone())
            .embed();
        if track.url.starts_with("https://") {
            card.url = Some(track.url.clone());
        }
        // The pairs of the specification, absent values left out.
        let who = if now.entry.autoplay {
            tr!("queue.by_autoplay")
        } else {
            format!("<@{}>", now.entry.requester)
        };
        card = card
            .field(tr!("field.requester"), who)
            .field(tr!("field.source"), self.source_label(source));
        if source != track.provider {
            card = card.field(
                tr!("field.requested_from"),
                self.source_label(track.provider),
            );
        }
        if let Some(language) = &track.language {
            card = card.field(tr!("field.language"), escape(language));
        }
        card = card.field(tr!("field.seekable"), on_off(now.seekable));
        if let Some(isrc) = &track.isrc {
            card = card.field(tr!("field.isrc"), escape(isrc));
        }
        card = card
            .field(tr!("field.loop"), now.repeat.label())
            .field(tr!("field.autoplay"), on_off(now.autoplay));
        if let Some(channel) = now.channel {
            card = card
                .field(tr!("field.channel"), format!("<#{channel}>"))
                .field(tr!("field.listeners"), now.listeners.to_string());
        }
        if let Some(owner) = now.owner {
            card = card.field(tr!("field.owner"), format!("<@{owner}>"));
        }
        card = card.field(tr!("field.stay"), on_off(now.stay));
        if !filters.is_empty() {
            card = card.field(tr!("field.filters"), filters.join(", "));
        }
        if let Some(next) = &now.next {
            card = card.field(tr!("field.next"), next.clone());
        }
        card = card.footer(tr!(
            "card.summary",
            waiting = counted(now.waiting as u64, "waiting_track"),
            time = format_time(now.waiting_time)
        ));
        for row in controls(&now) {
            card = card.row(row);
        }
        Ok(card)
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

    /// After a change made from the panel, the panel itself is the answer.
    async fn changed(&self, caller: Caller, line: &str) -> Outcome {
        let reply = self.run_line(caller, line).await?;
        // Votes and refusals are said on their own.
        if reply.tone != Tone::Success {
            return Ok(reply.private());
        }
        let panel = self.now_playing(caller).await?;
        Ok(if panel.embed { panel.in_place() } else { reply })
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
                let next = match mode {
                    LoopMode::Off => "loop track",
                    LoopMode::Track => "loop queue",
                    LoopMode::Queue => "loop off",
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
            "sleep" => {
                let choices = SLEEP_MINUTES
                    .iter()
                    .map(|m| Choice {
                        value: m.to_string(),
                        label: format_time(Duration::from_secs(u64::from(*m) * 60)),
                        selected: false,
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
            "favorite" => Ok(self.run_line(caller, "favorite add").await?.private()),
            "filters" => Ok(self.run_line(caller, "filter panel").await?.private()),
            "queue" | "lyrics" | "songinfo" => Ok(self.run_line(caller, name).await?.private()),
            _ => warn(Event::Expired, tr!("body.expired")),
        }
    }

    pub(super) async fn advanced(&self, caller: Caller, menu: &str, values: &[String]) -> Outcome {
        let Some(value) = values.first() else {
            return warn(Event::Expired, tr!("body.expired"));
        };
        if menu == "sleep" {
            let minutes: u32 = value.parse()?;
            return self.run_line(caller, &format!("sleep set {minutes}")).await;
        }
        let line = match value.as_str() {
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
            "refresh" => return Ok(self.now_playing(caller).await?.in_place()),
            _ => return warn(Event::Expired, tr!("body.expired")),
        };
        Ok(self.run_line(caller, line).await?.private())
    }
}
