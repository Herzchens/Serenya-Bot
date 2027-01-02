//! Queueing, transport controls and voice membership.

use crate::tr;
use crate::ui::events::Event;
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use futures_util::future::{Either, select};
use resonare::provider::SearchHit;
use resonare::{EntityKind, ProviderId, Resolution, ResolveOptions, TrackInfo};
use serenya_store::{Entry, MatchMode, PlaylistId, SearchSelect};

use super::{App, Caller, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::domain::input::{Unit, format_time};
use crate::domain::queue::{NewEntry, SteerPosition};
use crate::player::timings::Stage;
use crate::session::actor::SessionHandle;
use crate::session::state::{SkipOutcome, Status};
use crate::ui::reply::{Button, ButtonStyle, Choice, Reply, Row, Tone, counted, escape, truncate};
use crate::ui::views::{linked_line, track_line};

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

/// Tells a session that a song is being looked up, for as long as this lives.
struct Awaited(SessionHandle);

impl Awaited {
    /// None for a session that has ended.
    async fn new(session: SessionHandle) -> Option<Self> {
        session.run(|state, _| state.on_lookup(true)).await.ok()?;
        Some(Self(session))
    }
}

impl Drop for Awaited {
    fn drop(&mut self) {
        let session = self.0.clone();
        crate::logging::spawn(async move {
            // A closed session waits for nothing.
            let _ = session.post(|state, _| state.on_lookup(false)).await;
        });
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
            (None, None) => return refuse(tr!("playback.give_a_search_query_link")),
        };
        let user = self.services.store.user_settings(caller.user).await?;
        let provider = match invocation.text("provider") {
            Some(name) => Some(super::provider_id(name)?),
            None => user.provider,
        };
        let mut options = ResolveOptions::default();
        options.provider = provider;
        options.language = invocation
            .text("language")
            .map(str::to_owned)
            .or(user.vocal_language);
        options.version = invocation.text("version").map(str::to_owned);
        options.mode = invocation
            .text("mode")
            .and_then(match_mode)
            .unwrap_or(user.match_mode);
        // Links need no choice.
        options.auto_select = match invocation.text("select") {
            Some(select) => select == "auto",
            None => self.config().resolver.search_select == SearchSelect::Auto,
        };
        Ok(Request { query, options })
    }

    /// Finds what a person asked for. The services answer the same for a
    /// playlist that is private as for one that is not there.
    pub(super) async fn look_up(
        &self,
        query: &str,
        options: &ResolveOptions,
    ) -> Result<Resolution, super::Failed> {
        let resolver = &self.services.resolver;
        let error = match resolver.resolve(query, options).await {
            Ok(found) => return Ok(found),
            Err(error) => error,
        };
        if matches!(error, resonare::Error::NotFound(_))
            && let Ok((_, link)) = resolver.identify(query).await
            && link.kind == EntityKind::Playlist
        {
            tracing::info!(cause = %error, "the resolver refused");
            return refuse(tr!("reason.playlist_hidden"));
        }
        Err(error.into())
    }

    /// Connects to the caller's channel when the session is not in one yet and
    /// checks that the caller may queue.
    pub(super) async fn enter(&self, caller: Caller) -> Result<SessionHandle, super::Failed> {
        let Some(channel) = caller.voice_channel else {
            return super::warn(Event::NoVoice, tr!("body.no_voice"));
        };
        let session = self.open_session(caller).await?;
        let moving = session.moving().await;
        let (current, lost) = session.run(|s, _| (s.channel, s.voice_lost)).await?;
        if lost && current == Some(channel) {
            self.mend(&session, caller.guild).await?;
        }
        if current.is_some_and(|c| c != channel)
            && self.platform.all_accounts_busy(caller.guild, channel)
        {
            return refuse(tr!("playback.all_busy")).map_err(|e| self.offer_another(caller, e));
        }
        if current.is_none() {
            if let Err(error) = self.join_voice(caller.guild, channel).await {
                drop(session);
                self.discard_unused(caller.guild).await;
                return refuse(tr!("playback.join_failed", error = error));
            }
            if !self.arrived(&session, caller.guild, channel, false).await? {
                drop(session);
                self.discard_unused(caller.guild).await;
                return refuse(tr!(
                    "playback.join_failed",
                    error = tr!("playback.removed_at_once")
                ));
            }
            self.note_stay(caller.guild, Some(caller.text_channel))
                .await;
        }
        drop(moving);
        self.control(caller, |state, actor, _| Ok(state.gate(actor).play()?))
            .await
            .map_err(|refused| match current {
                Some(taken) if taken != channel => self.offer_another(caller, refused),
                _ => refused,
            })?;
        let before = session
            .posts_to
            .swap(caller.text_channel, Ordering::Relaxed);
        if before != caller.text_channel && current.is_some() {
            self.note_stay(caller.guild, Some(caller.text_channel))
                .await;
        }
        Ok(session)
    }

    /// Joins its channel again, whose connection is gone.
    async fn mend(&self, session: &SessionHandle, guild: u64) -> Result<(), super::Failed> {
        match self.rejoin_held(session, guild).await {
            Ok(()) => Ok(()),
            Err(error) => refuse(tr!("playback.join_failed", error = error)),
        }
    }

    /// Ends a session that is in no channel and holds nothing, unless somebody
    /// is at work on it: a command may be about to join. Those who call this
    /// let go of their own handle first.
    pub(super) async fn discard_unused(&self, guild: u64) {
        let mut sessions = self.sessions.lock().await;
        let Some(session) = sessions.get(&guild) else {
            return;
        };
        let unused = session
            .run(|s, _| s.channel.is_none() && !s.is_session_active())
            .await;
        if unused.unwrap_or(true)
            && session.is_alone()
            && let Some(session) = sessions.remove(&guild)
        {
            session.close().await;
            self.forget_controls(guild);
            self.services.left.notify_one();
        }
    }

    pub(super) async fn play(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let request = self.request(caller, invocation).await?;
        self.play_request(caller, request).await
    }

    /// `play` with the filters of a station directory.
    pub(super) async fn radio(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let mut words: Vec<String> = invocation
            .text("name")
            .map(str::to_owned)
            .into_iter()
            .collect();
        for key in ["genre", "country", "language"] {
            if let Some(value) = invocation.text(key) {
                let value: Vec<&str> = value.split_whitespace().collect();
                words.push(format!("{key}:{}", value.join("_")));
            }
        }
        if words.is_empty() {
            return refuse(tr!("radio.give_a_station"));
        }
        let user = self.services.store.user_settings(caller.user).await?;
        let mut options = ResolveOptions::default();
        options.provider = Some(ProviderId::Radio);
        options.mode = user.match_mode;
        options.auto_select = false;
        let query = words.join(" ");
        self.play_request(caller, Request { query, options }).await
    }

    /// Has the resolver find the audio of a track that is about to play. The
    /// player's own request for it then joins this one or finds its answer.
    fn look_up_audio(&self, track: &TrackInfo, mode: MatchMode) {
        let resolver = self.services.resolver.clone();
        let track = track.clone();
        crate::logging::spawn(async move {
            let found = resolver.resolve_audio(&track, mode, &[]);
            if let Err(error) = found.await {
                tracing::debug!(%error, "cannot look up the audio early");
            }
        });
    }

    async fn play_request(&self, caller: Caller, request: Request) -> Outcome {
        // The queue may end before the song is found.
        let _awaited = match self.session(caller.guild).await {
            Some(session) => Awaited::new(session).await,
            None => None,
        };
        let mode = request.options.mode;
        let find = async {
            let asked = Instant::now();
            let resolved = self.look_up(&request.query, &request.options).await;
            // Neither the query nor the result is logged.
            tracing::info!(ms = asked.elapsed().as_millis(), "query resolved");
            self.services.timings.record(Stage::Query, asked.elapsed());
            resolved
        };
        // Joining takes about as long as looking up, and neither needs the
        // other. A refusal to join ends the lookup.
        let (enter, find) = (std::pin::pin!(self.enter(caller)), std::pin::pin!(find));
        let resolved = match select(enter, find).await {
            Either::Left((entered, find)) => {
                entered?;
                find.await
            }
            Either::Right((resolved, enter)) => {
                if let Ok(Resolution::Track(track)) = &resolved {
                    self.look_up_audio(track, mode);
                }
                enter.await?;
                resolved
            }
        };
        match resolved? {
            Resolution::Track(track) => self.enqueue(caller, vec![*track], mode, None).await,
            Resolution::Collection(collection) => {
                let limit = self.config().limits.max_collection_import;
                let mut tracks = collection.tracks;
                tracks.truncate(limit);
                let reply = self
                    .enqueue(
                        caller,
                        tracks,
                        mode,
                        Some((collection.title, collection.url.clone())),
                    )
                    .await?;
                self.requested(caller.user, collection.provider, &collection.url);
                Ok(reply)
            }
            Resolution::Choices(tracks) => {
                // The first is mostly the one, and choosing takes seconds.
                if let Some(first) = tracks.first()
                    && self.playing(caller.guild).await.is_none()
                {
                    self.look_up_audio(first, mode);
                }
                Ok(self.offer(caller, tracks, mode, Purpose::Play))
            }
        }
    }

    async fn enqueue(
        &self,
        caller: Caller,
        tracks: Vec<TrackInfo>,
        mode: MatchMode,
        collection: Option<(String, String)>,
    ) -> Outcome {
        let Some(first) = tracks.first().cloned() else {
            return refuse(tr!("playback.nothing_playable_was_found"));
        };
        let entries: Vec<NewEntry> = tracks
            .into_iter()
            .map(|track| NewEntry::by(caller.user, track, mode))
            .collect();
        let (started, ids) = self
            .control(caller, move |state, actor, _| {
                state.play_batch(actor, entries)
            })
            .await?;
        // A collection is listed once, by its own link.
        if collection.is_none() {
            self.requested(caller.user, first.provider, &first.url);
        }
        let mut reply = self.added(caller, first, ids, started, collection).await?;
        reply.summon = true;
        Ok(reply)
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
            return Reply::warn(tr!("info.no_results"));
        }
        let body: Vec<String> = tracks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                format!(
                    "`{}.` {} · {}",
                    i + 1,
                    linked_line(t),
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
                emoji: None,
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
            .title(tr!("playback.choose_a_track"))
            .row(Row::Select {
                action: format!("pick:{id}"),
                placeholder: tr!("playback.pick_one"),
                choices,
            })
    }

    pub(super) async fn pick(&self, caller: Caller, id: &str, values: &[String]) -> Outcome {
        let (index, track, mode, purpose, left, used) = {
            let mut pending = self.pending();
            let found = pending.items.iter().position(|c| {
                c.id.to_string() == id && c.guild == caller.guild && c.expires > Instant::now()
            });
            let Some(index) = found else {
                return refuse(tr!("playback.these_results_have_expired"));
            };
            if pending.items[index].user != caller.user {
                return refuse(tr!("playback.only_the_person_who_searched"));
            }
            let choice = values.first().and_then(|v| v.parse::<usize>().ok());
            let Some((choice, track)) =
                choice.and_then(|i| Some((i, pending.items[index].tracks.get(i).cloned()?)))
            else {
                return refuse(tr!("playback.pick_one_of_the_listed"));
            };
            let (mode, purpose) = (pending.items[index].mode, pending.items[index].purpose);
            let left = pending.items[index]
                .expires
                .saturating_duration_since(Instant::now());
            // Search results stay for the buttons on the picked one. The
            // others go before the work, so that two quick picks add one.
            let used = (!matches!(purpose, Purpose::Search))
                .then(|| pending.items.remove(index))
                .flatten();
            (choice, track, mode, purpose, left, used)
        };
        let result = match purpose {
            Purpose::Play => self.play_found(caller, track, mode).await,
            Purpose::Steer(position) => self.steer_found(caller, track, mode, position).await,
            Purpose::Search => {
                return Ok(self.result_card(id, index, &track).lasting(left));
            }
            Purpose::Add(playlist) => {
                let entry = Entry::from_track(&track, mode);
                self.add_to(caller, playlist, vec![entry]).await
            }
        };
        if result.is_err() {
            // Nothing was added: the menu can be tried again.
            self.pending().items.extend(used);
        }
        result.map(Reply::spending)
    }

    /// Plays what was offered in place of a song that could not be played, or
    /// that song from any source that has the same recording.
    pub(super) async fn play_exact(&self, caller: Caller, item: &str) -> Outcome {
        let Some((provider, id)) = item.split_once(':') else {
            return super::warn(Event::Expired, tr!("body.expired"));
        };
        let resolver = &self.services.resolver;
        let track = resolver.track(super::provider_id(provider)?, id).await?;
        self.accepting(caller)?;
        self.enter(caller).await?;
        let entry = NewEntry::by(caller.user, track.clone(), MatchMode::Exact);
        // Its turn had come, so it does not wait behind all the others.
        let (started, ids) = self
            .control(caller, move |state, actor, _| {
                state.play_instead(actor, entry)
            })
            .await?;
        self.requested(caller.user, track.provider, &track.url);
        let mut reply = self.added(caller, track, ids, started, None).await?;
        reply.summon = true;
        Ok(reply.spending())
    }

    async fn play_found(&self, caller: Caller, track: TrackInfo, mode: MatchMode) -> Outcome {
        // The menu may predate maintenance.
        self.accepting(caller)?;
        self.enter(caller).await?;
        self.enqueue(caller, vec![track], mode, None).await
    }

    async fn steer_found(
        &self,
        caller: Caller,
        track: TrackInfo,
        mode: MatchMode,
        position: SteerPosition,
    ) -> Outcome {
        self.accepting(caller)?;
        self.enter(caller).await?;
        self.steer_in(caller, track, mode, position).await
    }

    fn result_card(&self, id: &str, index: usize, track: &TrackInfo) -> Reply {
        let button = |verb: &str, label: String, style| {
            Button::new(format!("found:{id}:{index}:{verb}"), label, style)
        };
        Reply::info(format!(
            "{} {}",
            self.source_tag(track.provider),
            linked_line(track)
        ))
        .thumbnail(track.artwork.clone())
        .row(Row::Buttons(vec![
            button("play", tr!("playback.play"), ButtonStyle::Success),
            button("next", tr!("playback.next"), ButtonStyle::Secondary),
            button("save", tr!("playback.save"), ButtonStyle::Secondary),
        ]))
    }

    /// Drops the results nobody can pick from any more.
    pub fn forget_expired(&self, now: Instant) {
        self.pending().items.retain(|c| c.expires > now);
    }

    /// Drops what the controls in `guild` referred to: its session ended, and
    /// they are switched off with it.
    pub(super) fn forget_controls(&self, guild: u64) {
        self.pending().items.retain(|c| c.guild != guild);
        self.batches().forget(guild);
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
            return refuse(tr!("playback.these_results_have_expired"));
        };
        if search.user != caller.user {
            return refuse(tr!("playback.only_the_person_who_searched"));
        }
        let track = index.parse::<usize>().ok();
        match track.and_then(|i| search.tracks.get(i)) {
            Some(track) => {
                let left = search.expires.saturating_duration_since(Instant::now());
                Ok((track.clone(), search.mode, left))
            }
            None => super::warn(Event::Expired, tr!("body.expired")),
        }
    }

    /// The Play, Next and Save buttons of a search result.
    pub(super) async fn found_action(&self, caller: Caller, action: &str) -> Outcome {
        let mut parts = action.splitn(3, ':');
        let (Some(id), Some(index), Some(verb)) = (parts.next(), parts.next(), parts.next()) else {
            return super::warn(Event::Expired, tr!("body.expired"));
        };
        let (track, mode, left) = self.found(caller, id, index)?;
        match verb {
            "play" => Ok(self.play_found(caller, track, mode).await?.spending()),
            "next" => {
                self.accepting(caller)?;
                self.enter(caller).await?;
                let line = track_line(&track);
                let (provider, link) = (track.provider, track.url.clone());
                let entry = NewEntry::by(caller.user, track, mode);
                self.control(caller, move |state, actor, _| {
                    state.steer(actor, entry, SteerPosition::Next)
                })
                .await?;
                self.requested(caller.user, provider, &link);
                Ok(Reply::ok(tr!("playback.playing_next", track = line)).spending())
            }
            "save" => {
                let action = format!("save:{id}:{index}");
                Ok(self.save_menu(caller, &action).await?.lasting(left))
            }
            _ => super::warn(Event::Expired, tr!("body.expired")),
        }
    }

    /// Adds what is playing to one of the caller's playlists.
    pub(super) async fn save_current(&self, caller: Caller, playlist: PlaylistId) -> Outcome {
        let current = match self.session(caller.guild).await {
            Some(session) => {
                session
                    .run(|state, _| state.queue.current().map(|e| (e.track.clone(), e.mode)))
                    .await?
            }
            None => None,
        };
        let Some((track, mode)) = current else {
            return super::warn(Event::NothingPlaying, tr!("body.nothing_playing"));
        };
        let entry = Entry::from_track(&track, mode);
        let saved = self.add_to(caller, playlist, vec![entry]).await?;
        Ok(saved.spending())
    }

    /// A playlist was chosen for the saved result.
    pub(super) async fn save_found(
        &self,
        caller: Caller,
        action: &str,
        values: &[String],
    ) -> Outcome {
        let Some((id, index)) = action.split_once(':') else {
            return super::warn(Event::Expired, tr!("body.expired"));
        };
        let (track, mode, _) = self.found(caller, id, index)?;
        let Some(playlist) = values.first().and_then(|v| v.parse().ok()) else {
            return refuse(tr!("playback.pick_one_of_the_listed_2"));
        };
        let entry = Entry::from_track(&track, mode);
        let saved = self.add_to(caller, playlist, vec![entry]).await?;
        Ok(saved.spending())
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
                return Ok(Reply::warn(tr!("info.no_results")));
            }
            others.truncate(CHOICES);
            return Ok(Reply::info(others.join("\n")).title(tr!("playback.search_results")));
        }
        Ok(self.offer(caller, tracks, request.options.mode, Purpose::Search))
    }

    pub(super) async fn steer(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let position = match invocation.text("position").unwrap_or_default() {
            "now" => SteerPosition::Now,
            "next" => SteerPosition::Next,
            other => match other.parse() {
                Ok(index) => SteerPosition::Index(index),
                Err(_) => return refuse(tr!("playback.position_must_be_now_next")),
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
        let track = match self.look_up(&request.query, &request.options).await? {
            Resolution::Track(track) => *track,
            Resolution::Choices(tracks) => {
                return Ok(self.offer(caller, tracks, mode, Purpose::Steer(position)));
            }
            Resolution::Collection(_) => return refuse(tr!("playback.steer_takes_a_single_track")),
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
        let (provider, link) = (track.provider, track.url.clone());
        let entry = NewEntry::by(caller.user, track, mode);
        self.control(caller, move |state, actor, _| {
            state.steer(actor, entry, position)
        })
        .await?;
        self.requested(caller.user, provider, &link);
        Ok(Reply::ok(tr!("playback.added", track = line)))
    }

    pub(super) async fn transport(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let amount = invocation.integer("amount").unwrap_or(1);
        let force = invocation.boolean("force").unwrap_or(false);
        let command = invocation.command.path;
        let reply = self
            .control(caller, move |state, actor, _| {
                let title = |state: &crate::session::state::SessionState| {
                    state
                        .queue
                        .current()
                        .map_or_else(String::new, |e| escape(&truncate(&e.track.title, 80)))
                };
                Ok(match command {
                    "pause" => {
                        state.pause(actor)?;
                        Event::Paused.card(tr!("body.paused"))
                    }
                    "resume" => {
                        state.resume(actor)?;
                        Event::Resumed.card(tr!("body.resumed"))
                    }
                    "stop" => {
                        state.stop(actor)?;
                        Event::Stopped.card(tr!("body.stopped"))
                    }
                    "previous" => {
                        state.previous(actor, amount)?;
                        Event::Restarted.card(tr!("body.returned", track = title(state)))
                    }
                    "replay" => {
                        state.replay(actor)?;
                        Event::Restarted.card(tr!("body.restarted", track = title(state)))
                    }
                    _ => {
                        let track = title(state);
                        match state.skip(actor, amount, force)? {
                            SkipOutcome::Skipped(n) => {
                                let what = if n == 1 {
                                    track
                                } else {
                                    counted(n as u64, "track")
                                };
                                Event::Skipped.card(tr!("body.skipped", track = what))
                            }
                            SkipOutcome::Voted { have, need } => {
                                Event::VoteSkip.card(tr!("playback.vote", have = have, need = need))
                            }
                        }
                    }
                })
            })
            .await?;
        Ok(reply)
    }

    pub(super) async fn seek(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let command = invocation.command.path;
        let given = invocation.duration(Unit::Second)?;
        let offset = match (command, given) {
            ("seek", None) => return refuse(tr!("playback.give_a_time_for_example")),
            (_, given) => given.unwrap_or(DEFAULT_JUMP),
        };
        let (from, target, skipped) = self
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
                Ok((now, target, outcome == SkipOutcome::Skipped(1)))
            })
            .await?;
        if skipped {
            return Ok(Event::Skipped.card(tr!("playback.past_end")));
        }
        let (event, sign) = if target >= from {
            (Event::Forward, "+")
        } else {
            (Event::Rewind, "-")
        };
        Ok(event.card(tr!(
            "body.seeked",
            from = format_time(from),
            to = format_time(target),
            delta = format!("{sign}{}", format_time(target.abs_diff(from)))
        )))
    }

    pub(super) async fn join(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let channel = match invocation.text("channel") {
            Some(text) => match channel_id(text) {
                // Discord does not answer a request for any other.
                Some(id) if !self.platform.is_voice_channel(caller.guild, id) => {
                    return refuse(tr!("playback.no_such_voice_channel"));
                }
                Some(id) => id,
                None => return refuse(tr!("playback.give_a_voice_channel_id")),
            },
            None => match caller.voice_channel {
                Some(id) => id,
                None => return super::warn(Event::NoVoice, tr!("body.no_voice")),
            },
        };
        let session = self.open_session(caller).await?;
        let _moving = session.moving().await;
        let (current, active, lost) = session
            .run(|s, _| (s.channel, s.is_session_active(), s.voice_lost))
            .await?;
        if current == Some(channel) {
            if lost {
                self.mend(&session, caller.guild).await?;
                return Ok(Event::Joined.card(tr!("body.joined", channel = channel)));
            }
            return Ok(Event::Joined
                .card(tr!("playback.already_there"))
                .toned(Tone::Info));
        }
        let owner = self.config().bot.owner_id;
        // The owner may move a bot; anyone else is told there is none to spare.
        if current.is_some()
            && active
            && caller.user != owner
            && self.platform.all_accounts_busy(caller.guild, channel)
        {
            return refuse(tr!("playback.all_busy")).map_err(|e| self.offer_another(caller, e));
        }
        if current.is_some() {
            session
                .run(move |state, _| {
                    let actor = super::actor_for(owner, caller, state);
                    state.gate(actor).move_channel(active)
                })
                .await?
                .map_err(|refused| self.offer_another(caller, refused.into()))?;
        }
        if let Err(error) = self.join_voice(caller.guild, channel).await {
            drop(session);
            self.discard_unused(caller.guild).await;
            return refuse(tr!("playback.join_failed", error = error));
        }
        // Without `keep_session` a move starts over.
        let keep = invocation.boolean("keep_session").unwrap_or(false);
        let afresh = current.is_some() && !keep;
        if !self
            .arrived(&session, caller.guild, channel, afresh)
            .await?
        {
            drop(session);
            self.discard_unused(caller.guild).await;
            return refuse(tr!(
                "playback.join_failed",
                error = tr!("playback.removed_at_once")
            ));
        }
        session
            .posts_to
            .store(caller.text_channel, Ordering::Relaxed);
        self.note_stay(caller.guild, Some(caller.text_channel))
            .await;
        Ok(match current {
            Some(old) => Event::Moved.card(tr!("body.moved", old = old, new = channel)),
            None => Event::Joined.card(tr!("body.joined", channel = channel)),
        })
    }

    pub(super) async fn leave(&self, caller: Caller) -> Outcome {
        let channel = self
            .control(caller, |state, actor, _| {
                let channel = state.channel;
                state.leave(actor).map(|()| channel)
            })
            .await?;
        self.note_stay(caller.guild, None).await;
        // Not left to the end of the session, which playback may still delay.
        self.forget_controls(caller.guild);
        self.discard_unused(caller.guild).await;
        Ok(Event::Left.card(match channel {
            Some(channel) => tr!("body.left", channel = channel),
            None => tr!("playback.left_the_channel_and_cleared"),
        }))
    }

    pub(super) async fn stay(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let current = self.stays_in(caller.guild).await?;
        let on = match invocation.text("mode") {
            Some("on") => true,
            Some("off") => false,
            None => !current,
            Some(_) => {
                let state = if current { tr!("on") } else { tr!("off") };
                return Ok(Event::Stay
                    .card(tr!("body.stay", state = state))
                    .toned(Tone::Info));
            }
        };
        if !caller.guild_admin && !self.is_owner(caller.user) {
            return Err(crate::domain::perms::Denied::AdminOnly.into());
        }
        self.switch_stay(caller, on).await?;
        let state = if on { tr!("on") } else { tr!("off") };
        Ok(Event::Stay.card(tr!("body.stay", state = state)))
    }

    /// Whether this account has 24/7 mode in `guild`; others there have their own.
    pub(super) async fn stays_in(&self, guild: u64) -> Result<bool, super::Failed> {
        let application = self.platform.application_id();
        Ok(self.services.store.stay_mode(application, guild).await?)
    }

    pub(super) async fn switch_stay(&self, caller: Caller, on: bool) -> Result<(), super::Failed> {
        self.services
            .store
            .set_stay_mode(self.platform.application_id(), caller.guild, on)
            .await?;
        if let Some(session) = self.session(caller.guild).await {
            session.run(move |state, _| state.set_247(on)).await?;
        }
        self.note_stay(caller.guild, Some(caller.text_channel))
            .await;
        Ok(())
    }
}

/// A raw ID, `<#id>` mention or `discord.com/channels/<guild>/<id>` link.
pub(crate) fn channel_id(text: &str) -> Option<u64> {
    let text = text.trim().trim_start_matches("<#").trim_end_matches('>');
    text.rsplit('/').next()?.parse().ok().filter(|id| *id != 0)
}
