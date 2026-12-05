//! Queueing, transport controls and voice membership.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use resonare::provider::SearchHit;
use resonare::{EntityKind, Resolution, ResolveOptions, TrackInfo};
use serenya_dsp::Effect;
use serenya_store::{Entry, MatchMode, PlaylistId};

use super::{App, Caller, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::domain::input::{Unit, format_time};
use crate::domain::queue::{NewEntry, SteerPosition};
use crate::player::timings::Stage;
use crate::session::actor::SessionHandle;
use crate::session::state::{SkipOutcome, Status};
use crate::ui::reply::{Button, ButtonStyle, Choice, Reply, Row, counted, escape, truncate};
use crate::ui::views::{linked_line, progress_bar, track_line};

const CHOICE_LIFETIME: Duration = Duration::from_secs(120);
const PENDING_LIMIT: usize = 256;
const CHOICES: usize = 10;
const DEFAULT_JUMP: Duration = Duration::from_secs(10);

/// What picking a result does.
#[derive(Debug, Clone, Copy)]
pub(super) enum Purpose {
    Play,
    /// Like `Play`, but the pick goes to the position `steer` was given.
    Steer(SteerPosition),
    Add(PlaylistId),
    /// A search result: picking it offers what to do with it.
    Search,
}

struct Choices {
    id: u64,
    user: u64,
    guild: u64,
    purpose: Purpose,
    mode: MatchMode,
    expires: Instant,
    tracks: Vec<TrackInfo>,
}

/// Results waiting for their caller to pick one.
#[derive(Default)]
pub struct Pending {
    next: u64,
    items: VecDeque<Choices>,
}

pub(super) struct Request {
    pub(super) query: String,
    pub(super) options: ResolveOptions,
}

pub(super) fn match_mode(text: &str) -> Option<MatchMode> {
    match text {
        "strict" => Some(MatchMode::Strict),
        "exact" => Some(MatchMode::Exact),
        "best" => Some(MatchMode::Best),
        _ => None,
    }
}

impl App {
    /// Shared media options, falling back to the caller's preferences.
    pub(super) async fn request(
        &self,
        caller: Caller,
        invocation: &Invocation,
    ) -> Result<Request, super::Failed> {
        let query = match (
            invocation.text("query"),
            invocation.attachment("attachment"),
        ) {
            (Some(query), _) => query.to_owned(),
            (None, Some(file)) => file.url.clone(),
            (None, None) => return refuse("Give a search query, link or file."),
        };
        let user = self.services.store.user_settings(caller.user).await?;
        let provider = match invocation.text("provider") {
            Some(name) => Some(super::provider_id(name)?),
            None => user.provider,
        };
        let options = ResolveOptions {
            provider,
            language: invocation
                .text("language")
                .map(str::to_owned)
                .or(user.vocal_language),
            version: invocation.text("version").map(str::to_owned),
            mode: invocation
                .text("mode")
                .and_then(match_mode)
                .unwrap_or(user.match_mode),
            // A search shows its results to pick from; links need no choice.
            auto_select: invocation.text("select") == Some("auto"),
        };
        Ok(Request { query, options })
    }

    /// Connects to the caller's channel when the session is not in one yet and
    /// checks that the caller may queue.
    pub(super) async fn enter(&self, caller: Caller) -> Result<SessionHandle, super::Failed> {
        let Some(channel) = caller.voice_channel else {
            return refuse("Join a voice channel first.");
        };
        let session = self.open_session(caller).await?;
        if session.run(|s, _| s.channel).await?.is_none() {
            if let Err(error) = self.platform.join(caller.guild, channel).await {
                return refuse(format!("Could not join: {error}"));
            }
            let presence = self.platform.listeners(caller.guild, channel);
            session
                .run(move |state, position| {
                    state.on_connected(channel);
                    state.on_presence(presence, position);
                })
                .await?;
        }
        self.control(caller, |state, actor, _| Ok(state.gate(actor).play()?))
            .await?;
        Ok(session)
    }

    pub(super) async fn play(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let request = self.request(caller, invocation).await?;
        self.enter(caller).await?;
        let mode = request.options.mode;
        let asked = Instant::now();
        let resolved = self
            .services
            .resolver
            .resolve(&request.query, &request.options)
            .await;
        // Neither the query nor the result is logged.
        tracing::info!(ms = asked.elapsed().as_millis(), "query resolved");
        self.services.timings.record(Stage::Query, asked.elapsed());
        match resolved? {
            Resolution::Track(track) => self.enqueue(caller, vec![*track], mode, None).await,
            Resolution::Collection(collection) => {
                let limit = self.config().limits.max_collection_import;
                let mut tracks = collection.tracks;
                tracks.truncate(limit);
                self.enqueue(caller, tracks, mode, Some(collection.title))
                    .await
            }
            Resolution::Choices(tracks) => Ok(self.offer(caller, tracks, mode, Purpose::Play)),
        }
    }

    async fn enqueue(
        &self,
        caller: Caller,
        tracks: Vec<TrackInfo>,
        mode: MatchMode,
        collection: Option<String>,
    ) -> Outcome {
        let Some(first) = tracks.first().cloned() else {
            return refuse("Nothing playable was found.");
        };
        let count = tracks.len();
        let entries: Vec<NewEntry> = tracks
            .into_iter()
            .map(|track| NewEntry::by(caller.user, track, mode))
            .collect();
        let started = self
            .control(caller, move |state, actor, _| state.play(actor, entries))
            .await?;
        let verb = if started { "Playing" } else { "Queued" };
        let body = match collection {
            Some(title) => format!(
                "{verb} {} from **{}**.",
                counted(count as u64, "track", "tracks"),
                escape(&truncate(&title, 100))
            ),
            None => format!(
                "{} {verb} {}",
                self.services.source_tag(first.provider),
                linked_line(&first)
            ),
        };
        Ok(Reply::ok(body).thumbnail(first.artwork))
    }

    /// Stores results and offers them as a menu only the caller can use.
    pub(super) fn offer(
        &self,
        caller: Caller,
        mut tracks: Vec<TrackInfo>,
        mode: MatchMode,
        purpose: Purpose,
    ) -> Reply {
        tracks.truncate(CHOICES);
        if tracks.is_empty() {
            return Reply::warn("No results.");
        }
        let body: Vec<String> = tracks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                format!(
                    "`{}.` {} · {}",
                    i + 1,
                    track_line(t),
                    self.source_label(t.provider)
                )
            })
            .collect();
        let choices = tracks
            .iter()
            .enumerate()
            .map(|(i, t)| Choice {
                value: i.to_string(),
                label: truncate(&format!("{}. {}", i + 1, t.title), 100),
                selected: false,
            })
            .collect();
        let mut pending = self.pending();
        pending.next += 1;
        let id = pending.next;
        let now = Instant::now();
        pending.items.retain(|c| c.expires > now);
        if pending.items.len() >= PENDING_LIMIT {
            pending.items.pop_front();
        }
        pending.items.push_back(Choices {
            id,
            user: caller.user,
            guild: caller.guild,
            purpose,
            mode,
            expires: now + CHOICE_LIFETIME,
            tracks,
        });
        Reply::info(body.join("\n"))
            .lasting(CHOICE_LIFETIME)
            .title("Choose a track")
            .row(Row::Select {
                action: format!("pick:{id}"),
                placeholder: "Pick one".into(),
                choices,
            })
    }

    pub(super) async fn pick(&self, caller: Caller, id: &str, values: &[String]) -> Outcome {
        let (index, track, mode, purpose, left) = {
            let mut pending = self.pending();
            let found = pending.items.iter().position(|c| {
                c.id.to_string() == id && c.guild == caller.guild && c.expires > Instant::now()
            });
            let Some(index) = found else {
                return refuse("These results have expired.");
            };
            if pending.items[index].user != caller.user {
                return refuse("Only the person who searched can pick.");
            }
            let choice = values.first().and_then(|v| v.parse::<usize>().ok());
            let Some((choice, track)) =
                choice.and_then(|i| Some((i, pending.items[index].tracks.get(i).cloned()?)))
            else {
                return refuse("Pick one of the listed tracks.");
            };
            let (mode, purpose) = (pending.items[index].mode, pending.items[index].purpose);
            let left = pending.items[index]
                .expires
                .saturating_duration_since(Instant::now());
            // Search results stay for the buttons on the picked one.
            if !matches!(purpose, Purpose::Search) {
                pending.items.remove(index);
            }
            (choice, track, mode, purpose, left)
        };
        match purpose {
            Purpose::Play => {
                // The menu may predate maintenance.
                self.accepting(caller)?;
                self.enter(caller).await?;
                self.enqueue(caller, vec![track], mode, None).await
            }
            Purpose::Steer(position) => {
                self.accepting(caller)?;
                self.enter(caller).await?;
                self.steer_in(caller, track, mode, position).await
            }
            Purpose::Search => Ok(self.result_card(id, index, &track).lasting(left)),
            Purpose::Add(playlist) => {
                let entry = Entry::from_track(&track, mode);
                self.add_to(caller, playlist, vec![entry]).await
            }
        }
    }

    fn result_card(&self, id: &str, index: usize, track: &TrackInfo) -> Reply {
        let button = |verb: &str, label: &str, style| {
            Button::new(format!("found:{id}:{index}:{verb}"), label, style)
        };
        Reply::info(format!(
            "{} {}",
            self.services.source_tag(track.provider),
            linked_line(track)
        ))
        .thumbnail(track.artwork.clone())
        .row(Row::Buttons(vec![
            button("play", "Play", ButtonStyle::Success),
            button("next", "Next", ButtonStyle::Secondary),
            button("save", "Save", ButtonStyle::Secondary),
        ]))
    }

    /// Drops the results nobody can pick from any more.
    pub fn forget_expired(&self, now: Instant) {
        self.pending().items.retain(|c| c.expires > now);
    }

    /// A track of a search that `caller` still has open.
    fn found(
        &self,
        caller: Caller,
        id: &str,
        index: &str,
    ) -> Result<(TrackInfo, MatchMode, Duration), super::Failed> {
        let pending = self.pending();
        let Some(search) = pending.items.iter().find(|c| {
            c.id.to_string() == id && c.guild == caller.guild && c.expires > Instant::now()
        }) else {
            return refuse("These results have expired.");
        };
        if search.user != caller.user {
            return refuse("Only the person who searched can pick.");
        }
        let track = index.parse::<usize>().ok();
        match track.and_then(|i| search.tracks.get(i)) {
            Some(track) => {
                let left = search.expires.saturating_duration_since(Instant::now());
                Ok((track.clone(), search.mode, left))
            }
            None => refuse("That control is no longer available."),
        }
    }

    /// The Play, Next and Save buttons of a search result.
    pub(super) async fn found_action(&self, caller: Caller, action: &str) -> Outcome {
        let mut parts = action.splitn(3, ':');
        let (Some(id), Some(index), Some(verb)) = (parts.next(), parts.next(), parts.next()) else {
            return refuse("That control is no longer available.");
        };
        let (track, mode, left) = self.found(caller, id, index)?;
        match verb {
            "play" => {
                self.accepting(caller)?;
                self.enter(caller).await?;
                self.enqueue(caller, vec![track], mode, None).await
            }
            "next" => {
                self.accepting(caller)?;
                self.enter(caller).await?;
                let line = track_line(&track);
                let entry = NewEntry::by(caller.user, track, mode);
                self.control(caller, move |state, actor, _| {
                    state.steer(actor, entry, SteerPosition::Next)
                })
                .await?;
                Ok(Reply::ok(format!("Playing next: {line}")))
            }
            "save" => {
                let action = format!("save:{id}:{index}");
                Ok(self.save_menu(caller, &action).await?.lasting(left))
            }
            _ => refuse("That control is no longer available."),
        }
    }

    /// A playlist was chosen for the saved result.
    pub(super) async fn save_found(
        &self,
        caller: Caller,
        action: &str,
        values: &[String],
    ) -> Outcome {
        let Some((id, index)) = action.split_once(':') else {
            return refuse("That control is no longer available.");
        };
        let (track, mode, _) = self.found(caller, id, index)?;
        let Some(playlist) = values.first().and_then(|v| v.parse().ok()) else {
            return refuse("Pick one of the listed playlists.");
        };
        let entry = Entry::from_track(&track, mode);
        self.add_to(caller, playlist, vec![entry]).await
    }

    pub(super) async fn search(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let request = self.request(caller, invocation).await?;
        let kind = match invocation.text("type") {
            Some("album") => EntityKind::Album,
            Some("artist") => EntityKind::Artist,
            Some("playlist") => EntityKind::Playlist,
            Some("video") => EntityKind::Video,
            _ => EntityKind::Track,
        };
        let hits = self
            .services
            .resolver
            .search(&request.query, kind, &request.options)
            .await?;
        let mut tracks = Vec::new();
        let mut others = Vec::new();
        for hit in hits {
            match hit {
                SearchHit::Track(track) => tracks.push(*track),
                SearchHit::Collection(found) => others.push(format!(
                    "{} · <{}>",
                    escape(&truncate(&found.title, 80)),
                    found.url
                )),
            }
        }
        if tracks.is_empty() {
            if others.is_empty() {
                return Ok(Reply::warn("No results."));
            }
            others.truncate(CHOICES);
            return Ok(Reply::info(others.join("\n")).title("Search results"));
        }
        Ok(self.offer(caller, tracks, request.options.mode, Purpose::Search))
    }

    pub(super) async fn steer(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let position = match invocation.text("position").unwrap_or_default() {
            "now" => SteerPosition::Now,
            "next" => SteerPosition::Next,
            other => match other.parse() {
                Ok(index) => SteerPosition::Index(index),
                Err(_) => return refuse("Position must be `now`, `next` or a queue number."),
            },
        };
        let request = self.request(caller, invocation).await?;
        self.enter(caller).await?;
        // Rights are checked before the slow part and again when applied.
        self.control(caller, move |state, actor, _| {
            state.check_steer(actor, position)
        })
        .await?;
        let mode = request.options.mode;
        let track = match self
            .services
            .resolver
            .resolve(&request.query, &request.options)
            .await?
        {
            Resolution::Track(track) => *track,
            Resolution::Choices(tracks) => {
                return Ok(self.offer(caller, tracks, mode, Purpose::Steer(position)));
            }
            Resolution::Collection(_) => return refuse("`steer` takes a single track."),
        };
        self.steer_in(caller, track, mode, position).await
    }

    async fn steer_in(
        &self,
        caller: Caller,
        track: TrackInfo,
        mode: MatchMode,
        position: SteerPosition,
    ) -> Outcome {
        let line = track_line(&track);
        let entry = NewEntry::by(caller.user, track, mode);
        self.control(caller, move |state, actor, _| {
            state.steer(actor, entry, position)
        })
        .await?;
        Ok(Reply::ok(format!("Added {line}")))
    }

    pub(super) async fn transport(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let amount = invocation.integer("amount").unwrap_or(1);
        let force = invocation.boolean("force").unwrap_or(false);
        let command = invocation.command.path;
        let body = self
            .control(caller, move |state, actor, _| {
                Ok(match command {
                    "pause" => state.pause(actor).map(|()| "Paused.".to_owned())?,
                    "resume" => state.resume(actor).map(|()| "Resumed.".to_owned())?,
                    "stop" => state
                        .stop(actor)
                        .map(|()| "Stopped and cleared the queue.".to_owned())?,
                    "previous" => state
                        .previous(actor, amount)
                        .map(|()| "Going back.".to_owned())?,
                    "replay" => state.replay(actor).map(|()| "Replaying.".to_owned())?,
                    _ => match state.skip(actor, amount, force)? {
                        SkipOutcome::Skipped(n) => format!("Skipped {n}."),
                        SkipOutcome::Voted { have, need } => {
                            format!("Vote to skip: {have}/{need}.")
                        }
                    },
                })
            })
            .await?;
        Ok(Reply::ok(body))
    }

    pub(super) async fn seek(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let command = invocation.command.path;
        let given = invocation.duration(Unit::Second)?;
        let offset = match (command, given) {
            ("seek", None) => return refuse("Give a time, for example `seek 1m30s`."),
            (_, given) => given.unwrap_or(DEFAULT_JUMP),
        };
        let (target, skipped) = self
            .control(caller, move |state, actor, position| {
                // While paused or held the checkpoint is the current position.
                let now = if state.status() == Status::Held {
                    state.checkpoint()
                } else {
                    position
                };
                let target = match command {
                    "fw" => now.saturating_add(offset),
                    "rw" => now.saturating_sub(offset),
                    _ => offset,
                };
                let outcome = state.seek(actor, target)?;
                Ok((target, outcome == SkipOutcome::Skipped(1)))
            })
            .await?;
        Ok(Reply::ok(if skipped {
            "Past the end: skipped.".to_owned()
        } else {
            format!("Now at {}.", format_time(target))
        }))
    }

    pub(super) async fn now_playing(&self, caller: Caller) -> Outcome {
        let nothing = || Ok(Reply::info("Nothing is playing."));
        let Some(session) = self.session(caller.guild).await else {
            return nothing();
        };
        let now = session
            .run(|state, position| {
                let status = state.status();
                let position = if status == Status::Held {
                    state.checkpoint()
                } else {
                    position
                };
                state
                    .queue
                    .current()
                    .map(|e| (e.clone(), position, status, state.queue.loop_mode))
            })
            .await?;
        let Some((entry, position, status, repeat)) = now else {
            return nothing();
        };
        let track = &entry.track;
        let source = self
            .services
            .playing_from
            .of(caller.guild, &track.url)
            .unwrap_or(track.provider);
        let profile = self.services.profile_of(entry.owner).await;
        let filters: Vec<&str> = profile.effects().map(Effect::key).collect();
        let toggle = match status {
            Status::Paused => Button::new("control:resume", "Resume", ButtonStyle::Success),
            _ => Button::new("control:pause", "Pause", ButtonStyle::Secondary),
        };
        let mut card = Reply::info(format!(
            "{}\n{}",
            track_line(track),
            progress_bar(position, track.duration.filter(|_| !track.live))
        ))
        .title(match status {
            Status::Paused | Status::Held => "Paused",
            Status::Loading => "Loading",
            _ => "Now playing",
        })
        .field("Requested by", format!("<@{}>", entry.requester))
        .field("Source", self.source_label(source))
        .field("Loop", repeat.label())
        .thumbnail(track.artwork.clone())
        .row(Row::Buttons(vec![
            toggle,
            Button::new("control:skip", "Skip", ButtonStyle::Secondary),
            Button::new("control:stop", "Stop", ButtonStyle::Danger),
        ]));
        if source != track.provider {
            card = card.field("Requested from", self.source_label(track.provider));
        }
        if !filters.is_empty() {
            card = card.field("Filters", filters.join(", "));
        }
        Ok(card)
    }

    pub(super) async fn join(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let channel = match invocation.text("channel") {
            Some(text) => match channel_id(text) {
                Some(id) => id,
                None => return refuse("Give a voice channel ID, mention or link."),
            },
            None => match caller.voice_channel {
                Some(id) => id,
                None => return refuse("Join a voice channel first."),
            },
        };
        let session = self.open_session(caller).await?;
        let (current, active) = session
            .run(|s, _| (s.channel, s.is_session_active()))
            .await?;
        if current == Some(channel) {
            return Ok(Reply::info("Already there."));
        }
        let owner = self.config().bot.owner_id;
        if current.is_some() {
            session
                .run(move |state, _| {
                    let actor = super::actor_for(owner, caller, state);
                    state.gate(actor).move_channel(active)
                })
                .await??;
        }
        if let Err(error) = self.platform.join(caller.guild, channel).await {
            return refuse(format!("Could not join: {error}"));
        }
        let presence = self.platform.listeners(caller.guild, channel);
        // Without `keep_session` a move starts over.
        let keep = invocation.boolean("keep_session").unwrap_or(false);
        session
            .run(move |state, position| {
                if current.is_some() && !keep {
                    state.reset();
                }
                state.on_connected(channel);
                state.on_presence(presence, position);
            })
            .await?;
        Ok(Reply::ok(format!("Joined <#{channel}>.")))
    }

    pub(super) async fn leave(&self, caller: Caller) -> Outcome {
        self.control(caller, |state, actor, _| state.leave(actor))
            .await?;
        Ok(Reply::ok("Left the channel and cleared the session."))
    }

    pub(super) async fn stay(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let current = self
            .services
            .store
            .guild_settings(caller.guild)
            .await?
            .stay_247;
        let on = match invocation.text("mode") {
            Some("on") => true,
            Some("off") => false,
            _ => {
                let state = if current { "on" } else { "off" };
                return Ok(Reply::info(format!("24/7 mode is {state}.")));
            }
        };
        if !caller.guild_admin && !self.is_owner(caller.user) {
            return refuse(crate::domain::perms::Denied::AdminOnly.to_string());
        }
        self.services
            .store
            .update_guild_settings(caller.guild, move |s| s.stay_247 = on)
            .await?;
        if let Some(session) = self.session(caller.guild).await {
            session.run(move |state, _| state.set_247(on)).await?;
        }
        Ok(Reply::ok(if on {
            "24/7 mode enabled."
        } else {
            "24/7 mode disabled."
        }))
    }
}

/// A raw ID, `<#id>` mention or `discord.com/channels/<guild>/<id>` link.
fn channel_id(text: &str) -> Option<u64> {
    let text = text.trim().trim_start_matches("<#").trim_end_matches('>');
    text.rsplit('/').next()?.parse().ok().filter(|id| *id != 0)
}
