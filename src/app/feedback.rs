//! How a command's outcome is presented: a title, what happened, and where
//! playback stands now. Also the cards for added tracks and their controls.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use resonare::TrackInfo;

use super::queue_panel::View;
use super::{App, Caller, Failed, Outcome, refuse};
use crate::domain::input::format_time;
use crate::domain::queue::LoopMode;
use crate::session::state::SessionState;
use crate::tr;
use crate::ui::events::Event;
use crate::ui::reply::{
    Button, ButtonStyle, CONTROL_LIFETIME, Choice, Reply, Row, Settling, Tone, counted, escape,
    truncate,
};
use crate::ui::views::{linked_line, name, spoken};

/// Added collections whose buttons still work.
const BATCHES: usize = 64;

pub(crate) struct Batch {
    id: u64,
    user: u64,
    guild: u64,
    entries: Vec<u64>,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct Batches {
    next: u64,
    items: VecDeque<Batch>,
}

impl Batches {
    pub(super) fn forget(&mut self, guild: u64) {
        self.items.retain(|b| b.guild != guild);
    }
}

/// The card of a command whose handler did not name its own: the nearest
/// approved title.
pub(crate) fn command_event(command: &str) -> Event {
    let mut words = command.split(' ');
    match (words.next().unwrap_or_default(), words.next()) {
        ("play" | "steer", _) => Event::Added,
        ("pause", _) => Event::Paused,
        ("resume", _) => Event::Resumed,
        ("skip", _) => Event::Skipped,
        ("previous" | "replay", _) => Event::Restarted,
        ("seek" | "fw", _) => Event::Forward,
        ("rw", _) => Event::Rewind,
        ("stop", _) => Event::Stopped,
        ("join", _) => Event::Joined,
        ("leave", _) => Event::Left,
        ("reconnect", _) => Event::Reconnecting,
        ("247" | "autoplay", _) => Event::Stay,
        ("sleep", _) => Event::Sleep,
        ("loop", _) => Event::Loop,
        ("queue" | "remove" | "move" | "swap" | "jump" | "clear" | "shuffle", _) => Event::Queue,
        ("deduplicate", _) => Event::Queue,
        ("search", _) => Event::Search,
        ("quality", _) => Event::Quality,
        ("filter", Some("reset")) => Event::FilterReset,
        ("filter", _) => Event::Filters,
        ("nowplaying", _) => Event::NothingPlaying,
        ("songinfo", _) => Event::SongInfo,
        ("lyrics", _) => Event::Lyrics,
        ("playlist", Some("create")) => Event::PlaylistCreated,
        ("playlist", _) => Event::Playlists,
        ("favorite", Some("add")) => Event::FavoriteAdded,
        ("favorite", Some("remove")) => Event::FavoriteRemoved,
        ("favorite", _) => Event::Favorites,
        ("history", Some("clear")) => Event::HistoryCleared,
        ("history", _) => Event::History,
        ("settings", Some("guild")) => Event::ServerSettings,
        ("settings", _) => Event::UserSettings,
        ("provider", _) => Event::Providers,
        ("stats", _) => Event::Statistics,
        ("help", _) => Event::Help,
        ("about" | "invite" | "support", _) => Event::About,
        _ => Event::Diagnostics,
    }
}

/// Where the queue stands, for the footer of an added collection.
fn queue_summary(state: &SessionState) -> String {
    let waiting: Duration = state.queue.waiting().filter_map(|e| e.track.duration).sum();
    tr!(
        "card.summary",
        waiting = counted(state.queue.len() as u64, "waiting_track"),
        time = spoken(waiting)
    )
}

/// When the first of a batch starts: what is left of the current track and of
/// everything waiting before it. Unknown lengths and loops make it unknowable.
fn estimated_wait(state: &SessionState, first: usize, position: Duration) -> Option<Duration> {
    if state.queue.loop_mode != LoopMode::Off {
        return None;
    }
    let current = state.queue.current()?;
    let mut wait = current.track.duration?.saturating_sub(position);
    for entry in state.queue.waiting().take(first - 1) {
        wait += entry.track.duration?;
    }
    Some(wait)
}

impl App {
    /// Gives a reply its approved title when its handler did not.
    pub(super) fn dress(command: &str, mut reply: Reply) -> Reply {
        if !reply.embed && reply.title.is_none() {
            reply.title = Some(command_event(command).title());
        }
        reply
    }

    /// Answers `play` for what has just entered the queue.
    pub(super) async fn added(
        &self,
        caller: Caller,
        first: TrackInfo,
        ids: Vec<u64>,
        started: bool,
        collection: Option<(String, String)>,
    ) -> Outcome {
        let Some(session) = self.session(caller.guild).await else {
            return super::warn(Event::NothingPlaying, tr!("body.nothing_playing"));
        };
        let head = ids.first().copied();
        let (place, wait, summary, settled) = session
            .run(move |state, position| {
                let place = state
                    .queue
                    .waiting()
                    .position(|e| Some(e.id.0) == head)
                    .map(|at| at + 1);
                let wait = place.and_then(|p| estimated_wait(state, p, position));
                let settled = started.then(|| {
                    // Only the entry just added may answer for it.
                    if state.queue.current().is_some_and(|e| Some(e.id.0) == head) {
                        state.when_settled()
                    } else {
                        tokio::sync::oneshot::channel().1
                    }
                });
                (place, wait, queue_summary(state), settled)
            })
            .await?;
        let wait = || match wait {
            Some(wait) => tr!("card.wait", time = spoken(wait)),
            None => tr!("card.wait_unknown"),
        };
        let reply = match collection {
            None => {
                let line = linked_line(&first);
                let source = self.source_link(&first);
                if let Some(place) = place {
                    let position = tr!("card.position", position = place);
                    let body = format!("{line}\n{source}{position}{}", wait());
                    return Ok(Event::Added.card(body));
                }
                let body = format!("{line}\n{source}");
                // The first track: say so only once it is really playing.
                return Ok(match settled {
                    Some(settled) => {
                        let queue = Button::new(
                            "view:queue",
                            tr!("card.queue_button"),
                            ButtonStyle::Secondary,
                        );
                        let done = Event::Started.card(body).row(Row::Buttons(vec![queue]));
                        // Shown later, so it misses the pass every answer gets.
                        let done = self.illustrate(done);
                        let failed = Event::PlaybackFailed.card(tr!("body.playback_failed"));
                        let title = escape(&truncate(name(&first), 80));
                        let overtaken = Event::Skipped.card(tr!("body.skipped", track = title));
                        Event::Preparing
                            .card(tr!("body.preparing"))
                            .then(Settling::new(settled, done, failed, overtaken))
                    }
                    None => Event::Added.card(body),
                });
            }
            Some((name, url)) => {
                let count = ids.len();
                let mut body = format!(
                    "**{}**\n{} · {}",
                    escape(&truncate(&name, 100)),
                    self.source_at(first.provider, &url),
                    counted(count as u64, "track")
                );
                let batch = ids.clone();
                let (total, last) = session
                    .run(move |state, _| {
                        let queue = &state.queue;
                        let all = queue.current().into_iter().chain(queue.waiting());
                        let total: Duration = all
                            .filter(|e| batch.contains(&e.id.0))
                            .filter_map(|e| e.track.duration)
                            .sum();
                        let last = queue
                            .waiting()
                            .enumerate()
                            .filter(|(_, e)| batch.contains(&e.id.0))
                            .map(|(at, _)| at + 1)
                            .max();
                        (total, last)
                    })
                    .await?;
                body.push_str(&format!(" · {}", format_time(total)));
                match (place, last) {
                    (Some(from), Some(to)) => {
                        body.push_str(&tr!("card.positions", from = from, to = to));
                        body.push_str(&wait());
                    }
                    (None, Some(to)) => body.push_str(&tr!("card.rest_queued", to = to)),
                    _ => {}
                }
                let id = self.remember_batch(caller, ids);
                Event::Added
                    .card(body)
                    .thumbnail(first.artwork.clone())
                    .row(Row::Buttons(vec![
                        Button::new("view:queue", tr!("queue.title"), ButtonStyle::Secondary),
                        Button::new(
                            format!("batch:{id}:steer"),
                            tr!("card.steer"),
                            ButtonStyle::Secondary,
                        ),
                        Button::new(
                            format!("batch:{id}:remove"),
                            tr!("card.remove"),
                            ButtonStyle::Danger,
                        ),
                    ]))
            }
        };
        Ok(reply.footer(summary))
    }

    /// The provider, linking to the recording's page.
    fn source_link(&self, track: &TrackInfo) -> String {
        self.source_at(track.provider, &track.url)
    }

    /// The provider's emoji and name, linking to a page of it.
    fn source_at(&self, provider: resonare::ProviderId, url: &str) -> String {
        let label = self.source_label(provider);
        let name = provider.display_name();
        if url.starts_with("https://") && !url.contains(['>', ' ', '\n']) {
            label.replacen(name, &format!("[{name}](<{url}>)"), 1)
        } else {
            label
        }
    }

    fn remember_batch(&self, caller: Caller, entries: Vec<u64>) -> u64 {
        let mut batches = self.batches();
        batches.next += 1;
        let id = batches.next;
        let now = Instant::now();
        batches.items.retain(|b| b.expires > now);
        if batches.items.len() >= BATCHES {
            batches.items.pop_front();
        }
        batches.items.push_back(Batch {
            id,
            user: caller.user,
            guild: caller.guild,
            entries,
            expires: now + CONTROL_LIFETIME,
        });
        id
    }

    /// The entries of a batch that `caller` added.
    fn batch(&self, caller: Caller, id: &str) -> Result<Vec<u64>, Failed> {
        let batches = self.batches();
        let found = batches.items.iter().find(|b| {
            b.id.to_string() == id && b.guild == caller.guild && b.expires > Instant::now()
        });
        match found {
            Some(batch) if batch.user == caller.user => Ok(batch.entries.clone()),
            Some(_) => refuse(tr!("card.only_adder")),
            None => super::warn(Event::Expired, tr!("body.expired")),
        }
    }

    pub(super) async fn view_queue(&self, caller: Caller) -> Outcome {
        let view = self.queue_view(caller, View::page(1)).await?;
        Ok(view.private())
    }

    pub(super) async fn batch_action(
        &self,
        caller: Caller,
        rest: &str,
        values: &[String],
    ) -> Outcome {
        let Some((id, verb)) = rest.split_once(':') else {
            return super::warn(Event::Expired, tr!("body.expired"));
        };
        let entries = self.batch(caller, id)?;
        let Some(session) = self.session(caller.guild).await else {
            return refuse(tr!("queue.empty"));
        };
        // Positions are looked up now: the queue may have changed since.
        let wanted = entries.clone();
        let waiting: Vec<(usize, u64, String)> = session
            .run(move |state, _| {
                state
                    .queue
                    .waiting()
                    .enumerate()
                    .filter(|(_, e)| wanted.contains(&e.id.0))
                    .map(|(at, e)| (at + 1, e.id.0, name(&e.track).to_owned()))
                    .collect()
            })
            .await?;
        if waiting.is_empty() {
            return refuse(tr!("card.batch_gone"));
        }
        match verb {
            "remove" => {
                let removed = self
                    .control(caller, move |state, actor, _| {
                        // In one step with the removal: positions move.
                        let waiting = state.queue.waiting().zip(1..);
                        let positions: Vec<usize> = waiting
                            .filter(|(e, _)| entries.contains(&e.id.0))
                            .map(|(_, at)| at)
                            .collect();
                        state.remove(actor, &positions)
                    })
                    .await?;
                Ok(Event::Queue
                    .card(tr!("queue.removed", what = removed))
                    .toned(Tone::Success)
                    .private()
                    .spending())
            }
            "steer" => {
                let choices = waiting
                    .iter()
                    .take(25)
                    .map(|(at, entry, title)| Choice {
                        value: entry.to_string(),
                        label: truncate(&format!("{at}. {title}"), 100),
                        selected: false,
                        emoji: None,
                    })
                    .collect();
                Ok(Event::Added
                    .card(tr!("card.steer_hint"))
                    .row(Row::Select {
                        action: format!("batch:{id}:next"),
                        placeholder: tr!("playback.pick_one"),
                        choices,
                    })
                    .private())
            }
            "next" => {
                let chosen = values.first().and_then(|v| v.parse::<u64>().ok());
                let found = waiting.iter().find(|(_, entry, _)| Some(*entry) == chosen);
                let Some((_, entry, title)) = found else {
                    return refuse(tr!("card.batch_gone"));
                };
                let (entry, title) = (*entry, escape(&truncate(title, 100)));
                self.on_entry(caller, entry, |state, actor, at| {
                    state.move_entry(actor, at, 1)
                })
                .await?;
                Ok(Event::Added
                    .card(tr!("playback.playing_next", track = title))
                    .private()
                    .spending())
            }
            _ => super::warn(Event::Expired, tr!("body.expired")),
        }
    }
}
