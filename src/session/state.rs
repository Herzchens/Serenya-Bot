//! Deterministic per-guild session state machine. Every method is synchronous
//! and non-blocking; side effects are queued in an outbox and executed by the
//! actor. Asynchronous results come back tagged with a generation so stale
//! events are ignored.

use crate::language::Tongue;
use crate::ui::events::Event;
use crate::ui::reasons::Why;
use crate::ui::reply::{Place, Reply};
use crate::ui::views::name;
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

use resonare::{ProviderId, TrackInfo};

use super::quality::{Cause, Change, Quality, Sample};
use crate::domain::perms::{Actor, Denied, Gate, Presence, SkipRight, votes_required};
use crate::domain::queue::{
    Ending, Entry, EntryId, LoopMode, NewEntry, Queue, QueueError, SteerPosition, UserId,
};

/// The waits before the attempts to repair a voice connection.
const REPAIR_WAITS: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(10),
    Duration::from_secs(30),
];
/// After this long, a message about the connection is too far up to be changed
/// again without anyone noticing.
const CONDITION_FOLLOWED: Duration = Duration::from_secs(900);
/// A connection that held this long starts again with the first wait.
const REPAIRS_FORGOTTEN: Duration = Duration::from_secs(300);
/// The waits before a station that broke off is tried again.
const STATION_WAITS: [Duration; 5] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(300),
];
/// A station heard this long starts again with the first wait.
const STATION_STEADY: Duration = Duration::from_secs(60);
/// Playback attempts for one entry before it is declared failed.
const ATTEMPTS_PER_ENTRY: u8 = 3;
/// Songs in a row that may fail before autoplay gives up.
const AUTOPLAY_MISSES: u8 = 3;
/// Suggestions remembered so that they are not made again.
const SUGGESTIONS_KEPT: usize = 8;
/// Songs of a session that autoplay goes by.
const OWN_SONGS: usize = 5;
/// A suggestion skipped before this was not wanted.
const SKIPPED_AT_ONCE: Duration = Duration::from_secs(30);
/// Such skips until autoplay stops going by the song that led to them.
const SKIPS_BORNE: u8 = 2;

#[derive(Debug, Clone, Copy)]
pub struct SessionSettings {
    pub queue_limit: usize,
    pub vote_percent: u8,
    pub empty_hold: Duration,
    pub idle_timeout: Duration,
    pub compact_panel: bool,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            queue_limit: 1000,
            vote_percent: 50,
            empty_hold: Duration::from_secs(10_800),
            idle_timeout: Duration::from_secs(300),
            compact_panel: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimerKind {
    EmptyChannel,
    Idle,
    Sleep,
    /// A station that broke off is tried again.
    Station,
}

#[derive(Debug, Clone)]
pub struct StartRequest {
    /// Which play of a track this belongs to: more than one request does when
    /// it is opened anew.
    pub play: u64,
    pub entry: Entry,
    pub position: Duration,
    pub generation: u64,
    pub paused: bool,
    /// Providers whose delivery already failed for this entry.
    pub exclude: Vec<ProviderId>,
    /// Drop cached stream addresses before resolving again.
    pub refresh: bool,
}

/// What makes two entries the same song without a look at its names.
pub type TrackKey = (ProviderId, String);

pub fn key_of(track: &TrackInfo) -> TrackKey {
    (track.provider, track.id.clone())
}

/// What autoplay goes by. Songs somebody added lead it and not the last one
/// played, which would drift away from them one suggestion at a time.
#[derive(Debug, Clone)]
pub struct Taste {
    /// Between songs that fit as well, their listening history decides.
    pub owner: Option<UserId>,
    /// Songs added to this session, the newest first. That one says what is
    /// wanted now.
    pub own: Vec<TrackInfo>,
    /// Counts the suggestions, so that each starts from another song.
    pub turn: usize,
    /// Songs that led to too many that were skipped at once.
    pub tired: Vec<TrackKey>,
    /// What played last, for when nothing else leads on.
    pub last: TrackInfo,
    /// Not to be suggested, oldest first.
    pub heard: Vec<TrackInfo>,
}

/// A song autoplay found, and the one it was found by.
#[derive(Debug, Clone)]
pub struct Suggestion {
    pub entry: NewEntry,
    pub seed: TrackKey,
}

#[derive(Debug, Clone)]
pub enum Effect {
    Start(Box<StartRequest>),
    /// Tear down decoder, DSP and media connection.
    StopAudio,
    SetPaused(bool),
    Seek {
        position: Duration,
        generation: u64,
    },
    /// Reload the current owner's filter profile.
    Refilter,
    Disconnect,
    Arm {
        kind: TimerKind,
        after: Duration,
        token: u64,
    },
    Disarm(TimerKind),
    Autoplay {
        from: Box<Taste>,
        token: u64,
        /// The last song still plays.
        early: bool,
    },
    /// Something else follows the entry of this generation than before.
    LookAhead(u64),
    /// What goes on after a restart is another broadcast than before, or none.
    Station(Option<Box<NewEntry>>),
    /// Play that loud, in percent, and remember it for the next run.
    Volume(u16),
    /// A requested track actually started playing.
    Played(Box<Entry>),
    Notice(Box<Reply>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Departure {
    /// Explicit leave or idle policy.
    Left,
    /// Removed by an administrator or the channel was deleted.
    Removed,
    /// Connection problem; the driver may recover.
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// Refused stream address or lost connection; resolving again may help.
    Delivery,
    /// The address reached the end of its life. Some live for seconds, so that
    /// a song needs several of them, and none is a failed attempt.
    Expired,
    /// The media cannot be played from this source.
    Source,
    /// Every source was asked and none has the recording.
    Unmatched,
    /// This host cannot play now (stream limit, no voice connection). The
    /// track is not at fault.
    Host,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Denied(#[from] Denied),
    #[error(transparent)]
    Queue(#[from] QueueError),
    #[error("{}", crate::tr!("error.nothing_playing"))]
    NothingPlaying,
    #[error("{}", crate::tr!("error.already_paused"))]
    AlreadyPaused,
    #[error("{}", crate::tr!("error.not_paused"))]
    NotPaused,
    #[error("{}", crate::tr!("error.server_muted"))]
    ServerMuted,
    #[error("{}", crate::tr!("error.cannot_seek"))]
    NotSeekable,
    #[error("{}", crate::tr!("error.already_voted"))]
    AlreadyVoted,
    #[error("{}", crate::tr!("error.only_listeners"))]
    NotEligible,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipOutcome {
    Skipped(usize),
    Voted { have: usize, need: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Idle,
    Loading,
    Playing,
    Paused,
    /// Paused because the channel is empty; audio resources are released.
    Held,
}

/// The song a station plays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnAir {
    pub title: String,
    pub cover: Option<String>,
}

impl From<String> for OnAir {
    fn from(title: String) -> Self {
        Self { title, cover: None }
    }
}

#[derive(Debug)]
pub struct SessionState {
    pub queue: Queue,
    pub settings: SessionSettings,
    pub session_owner: Option<UserId>,
    pub channel: Option<u64>,
    /// The voice driver gave up on the connection to `channel`.
    pub voice_lost: bool,
    /// [`Self::next_repair`] is being asked until it ends.
    repairing: bool,
    /// The repairs begun in a row, and when the last one was.
    repairs: Option<(usize, Instant)>,
    /// How well the music gets through to Discord.
    pub quality: Quality,
    /// The message that says so, and when it last changed.
    condition: Option<(Place, Instant)>,
    pub presence: Presence,
    pub stay_247: bool,
    /// The broadcast that 24/7 mode goes on with after a restart and when
    /// somebody comes back, until somebody ends it.
    station: Option<NewEntry>,
    /// It was heard until the last listener left.
    interrupted: bool,
    /// How often in a row it broke off soon.
    breaks: usize,
    station_token: u64,
    /// Percent, for everything this session plays.
    volume: u16,
    /// What it was before it was turned down to nothing.
    unmuted: u16,
    pub autoplay: bool,
    /// The language of who asked for what was played last.
    pub tongue: Tongue,

    /// Counts the plays from the beginning.
    play: u64,
    generation: u64,
    /// Audio resources exist for `generation`.
    active: bool,
    loading: bool,
    paused: bool,
    held: bool,
    server_muted: bool,
    seekable: bool,
    /// What a broadcaster says it plays now.
    on_air: Option<OnAir>,
    /// A live stream has an advertisement now.
    advert: bool,
    /// How much of the track is left out because it is not music.
    left_out: Duration,
    checkpoint: Duration,
    attempts: u8,
    excluded: Vec<ProviderId>,
    votes: HashSet<UserId>,
    vote_entry: Option<u64>,
    empty_token: u64,
    idle_token: u64,
    sleep_token: u64,
    autoplay_token: u64,
    /// The song after which the queue was empty, until something plays again or
    /// somebody ends the music.
    ended_with: Option<TrackInfo>,
    /// Requests for songs that are still being looked up.
    awaited: usize,
    /// The queue ended meanwhile, which is told when nothing comes of them.
    end_untold: bool,
    /// What autoplay suggested last, so that one that was removed or did not
    /// play does not return.
    suggested: VecDeque<Suggestion>,
    /// Suggestions taken in this session.
    turn: usize,
    /// How often a suggestion from this song was skipped at once.
    skips: Vec<(TrackKey, u8)>,
    /// When the current entry was first heard.
    begun: Option<Instant>,
    /// Songs in a row that did not play, so that autoplay ends some time.
    misses: u8,
    /// The generation and the entry after it that was last looked ahead for.
    foreseen: Option<(u64, Option<EntryId>)>,
    sleeping: bool,
    outbox: Vec<Effect>,
    /// Where a seek that has not finished is heading.
    seeking: Option<Duration>,
    /// How often what a panel shows has changed.
    pub changes: u64,
    /// Told whether the audio that was being prepared started.
    settled: Vec<tokio::sync::oneshot::Sender<bool>>,
    /// Counts [`Self::choice_changed`].
    choices: u64,
}

impl SessionState {
    pub fn new(settings: SessionSettings) -> Self {
        Self {
            queue: Queue::default(),
            settings,
            session_owner: None,
            channel: None,
            voice_lost: false,
            quality: Quality::default(),
            condition: None,
            repairing: false,
            repairs: None,
            presence: Presence::default(),
            stay_247: false,
            station: None,
            interrupted: false,
            breaks: 0,
            station_token: 0,
            volume: 100,
            unmuted: 100,
            autoplay: false,
            tongue: None,
            play: 0,
            generation: 0,
            active: false,
            loading: false,
            paused: false,
            held: false,
            server_muted: false,
            seekable: true,
            on_air: None,
            advert: false,
            left_out: Duration::ZERO,
            checkpoint: Duration::ZERO,
            attempts: 0,
            excluded: Vec::new(),
            votes: HashSet::new(),
            vote_entry: None,
            empty_token: 0,
            idle_token: 0,
            sleep_token: 0,
            autoplay_token: 0,
            ended_with: None,
            awaited: 0,
            end_untold: false,
            suggested: VecDeque::new(),
            turn: 0,
            skips: Vec::new(),
            begun: None,
            misses: 0,
            foreseen: None,
            sleeping: false,
            outbox: Vec::new(),
            seeking: None,
            changes: 0,
            settled: Vec::new(),
            choices: 0,
        }
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        self.look_ahead();
        std::mem::take(&mut self.outbox)
    }

    /// Has the next entry prepared, or one suggested, while this one plays.
    fn look_ahead(&mut self) {
        let next = self.queue.upcoming().map(|e| e.id);
        let seen = Some((self.generation, next));
        if !self.active || self.loading || self.foreseen == seen {
            return;
        }
        self.foreseen = seen;
        if next.is_some() {
            self.emit(Effect::LookAhead(self.generation));
        } else if let Some(entry) = self.queue.current()
            && self.autoplay
            && !entry.track.live
        {
            self.suggest(entry.track.clone(), true);
        }
    }

    fn suggest(&mut self, seed: TrackInfo, early: bool) {
        self.autoplay_token += 1;
        let played = self.queue.history().map(|e| &e.track);
        let suggested = self.suggested.iter().map(|s| &s.entry.track);
        let taste = Taste {
            owner: self.session_owner,
            own: self.added_songs(),
            turn: self.turn,
            tired: self.tired().cloned().collect(),
            last: seed,
            heard: suggested.chain(played).cloned().collect(),
        };
        self.emit(Effect::Autoplay {
            from: Box::new(taste),
            token: self.autoplay_token,
            early,
        });
    }

    fn tired(&self) -> impl Iterator<Item = &TrackKey> {
        let often = self.skips.iter().filter(|(_, times)| *times >= SKIPS_BORNE);
        often.map(|(seed, _)| seed)
    }

    /// The last songs anybody added, the newest first.
    fn added_songs(&self) -> Vec<TrackInfo> {
        let mut own: Vec<TrackInfo> = Vec::new();
        let heard = self.queue.history().rev();
        for entry in self.queue.current().into_iter().chain(heard) {
            let key = key_of(&entry.track);
            if entry.autoplay
                || entry.track.live
                || own.iter().any(|song| key_of(song) == key)
                || self.tired().any(|seed| *seed == key)
            {
                continue;
            }
            own.push(entry.track.clone());
            if own.len() == OWN_SONGS {
                break;
            }
        }
        own
    }

    /// A suggestion that is skipped at once speaks against what led to it.
    fn note_skip(&mut self) {
        let early = self.begun.is_none_or(|at| at.elapsed() < SKIPPED_AT_ONCE);
        let Some(entry) = self.queue.current().filter(|e| e.autoplay && early) else {
            return;
        };
        let key = key_of(&entry.track);
        let from = |s: &&Suggestion| key_of(&s.entry.track) == key;
        let Some(seed) = self
            .suggested
            .iter()
            .rev()
            .find(from)
            .map(|s| s.seed.clone())
        else {
            return;
        };
        match self.skips.iter_mut().find(|(known, _)| *known == seed) {
            Some((_, times)) => *times = times.saturating_add(1),
            None => self.skips.push((seed, 1)),
        }
    }

    /// A message the session posts on its own, and its trace in the log.
    fn tell(&mut self, kind: &'static str, event: Event, text: String) {
        self.post(kind, event.card(text));
    }

    fn post(&mut self, kind: &'static str, card: Reply) {
        tracing::info!(event = kind, channel = self.channel, "session notice");
        self.emit(Effect::Notice(Box::new(card)));
    }

    /// Resolves when the audio being prepared has started or failed.
    pub fn when_settled(&mut self) -> tokio::sync::oneshot::Receiver<bool> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        if self.active && self.loading {
            self.settled.push(sender);
        } else if self.queue.current().is_some() {
            // It plays, or has failed before anyone could ask. The receiver is
            // held right here, so the value cannot be lost.
            let _ = sender.send(self.active);
        }
        // With nothing current the sender is dropped: no audio is coming.
        receiver
    }

    fn settle(&mut self, started: bool) {
        for waiter in self.settled.drain(..) {
            // Nobody listening just means the message is gone.
            let _ = waiter.send(started);
        }
    }

    fn emit(&mut self, effect: Effect) {
        self.outbox.push(effect);
    }

    pub fn status(&self) -> Status {
        if self.queue.current().is_none() {
            Status::Idle
        } else if self.held {
            Status::Held
        } else if self.paused {
            Status::Paused
        } else if self.loading {
            Status::Loading
        } else {
            Status::Playing
        }
    }

    pub fn play_number(&self) -> u64 {
        self.play
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Position to resume from when no pipeline exists.
    /// The target of a seek that the audio has not reached yet.
    pub fn seeking(&self) -> Option<Duration> {
        self.seeking
    }

    pub fn on_sought(&mut self, generation: u64) {
        if generation == self.generation {
            self.seeking = None;
        }
    }

    pub fn is_seekable(&self) -> bool {
        self.seekable
    }

    /// Everything the Now Playing panel shows that can change by itself or
    /// through another user.
    pub fn fingerprint(&self) -> impl PartialEq + Send + use<> {
        (
            (
                self.queue.revision(),
                self.queue.loop_mode,
                self.generation,
                self.loading,
                self.paused,
                self.held,
                self.checkpoint,
                self.seeking,
                (self.on_air.clone(), self.advert, self.left_out),
            ),
            (
                self.channel,
                self.presence.count(),
                self.session_owner,
                self.autoplay,
                self.stay_247,
                self.volume,
                self.sleeping,
                self.votes.len(),
                self.choices,
                self.settings.compact_panel,
            ),
        )
    }

    /// Votes cast and needed to skip the current track, once any were cast.
    pub fn skip_vote(&self) -> Option<(usize, usize)> {
        (!self.votes.is_empty()).then(|| (self.votes.len(), self.votes_needed()))
    }

    /// Half of two listeners is one, who would have the say over what the other
    /// asked for.
    fn votes_needed(&self) -> usize {
        let listeners = self.presence.count();
        if listeners == 2 {
            return 2;
        }
        votes_required(listeners, self.settings.vote_percent)
    }

    pub fn checkpoint(&self) -> Duration {
        self.checkpoint
    }

    pub fn is_sleeping(&self) -> bool {
        self.sleeping
    }

    /// Playing, paused, buffering, recovering or holding a queue.
    pub fn is_session_active(&self) -> bool {
        !self.queue.is_empty()
    }

    pub fn gate(&self, actor: Actor) -> Gate<'_> {
        Gate {
            actor,
            session_owner: self.session_owner,
            presence: &self.presence,
        }
    }

    fn current(&self) -> Result<&Entry, SessionError> {
        self.queue.current().ok_or(SessionError::NothingPlaying)
    }

    // ---------------------------------------------------------------- audio

    /// Begins (or restarts) the current entry, or goes idle.
    fn play_current(&mut self, position: Duration, paused: bool, refresh: bool) {
        self.generation += 1;
        self.autoplay_token += 1;
        let Some(entry) = self.queue.current().cloned() else {
            self.go_idle();
            return;
        };
        self.ended_with = None;
        self.end_untold = false;
        self.idle_token += 1;
        self.emit(Effect::Disarm(TimerKind::Idle));
        self.checkpoint = position;
        self.paused = paused;
        if self.vote_entry != Some(entry.id.0) {
            self.votes.clear();
            self.vote_entry = Some(entry.id.0);
        }
        if self.held {
            // Nobody listens: keep the checkpoint, allocate nothing.
            self.active = false;
            self.loading = false;
            self.settle(false);
            self.emit(Effect::StopAudio);
            return;
        }
        self.active = true;
        self.loading = true;
        self.on_air = None;
        self.advert = false;
        self.left_out = Duration::ZERO;
        self.seeking = None;
        if self.server_muted && !self.paused {
            self.paused = true;
            self.tell("muted", Event::Muted, crate::tr!("notice.muted"));
        }
        self.emit(Effect::Start(Box::new(StartRequest {
            entry,
            position,
            play: self.play,
            generation: self.generation,
            paused: self.paused,
            exclude: self.excluded.clone(),
            refresh,
        })));
    }

    /// Moves to the queue's new current entry from its beginning.
    fn play_fresh(&mut self) {
        self.settled.clear();
        self.attempts = 0;
        self.excluded.clear();
        self.seekable = true;
        self.begun = None;
        self.play += 1;
        self.play_current(Duration::ZERO, false, false);
    }

    fn release_audio(&mut self) {
        if self.active {
            self.active = false;
            self.generation += 1;
            self.emit(Effect::StopAudio);
        }
        self.loading = false;
        self.settle(false);
    }

    fn go_idle(&mut self) {
        // Dropping the senders reports that the wait was overtaken.
        self.settled.clear();
        self.release_audio();
        self.paused = false;
        self.checkpoint = Duration::ZERO;
        self.votes.clear();
        self.vote_entry = None;
        self.arm_idle();
    }

    fn arm_idle(&mut self) {
        self.idle_token += 1;
        if !self.stay_247 && self.channel.is_some() && self.queue.is_empty() {
            self.emit(Effect::Arm {
                kind: TimerKind::Idle,
                after: self.settings.idle_timeout,
                token: self.idle_token,
            });
        }
    }

    /// The opened stream plays for `length`, which not every source announces.
    pub fn on_length(&mut self, generation: u64, length: Option<Duration>) {
        if generation == self.generation
            && let Some(track) = self.queue.current_track()
            && !track.live
        {
            // For a part of a song that is either the song or the part.
            track.duration = match track.excerpt {
                true => length.or(track.duration),
                false => track.duration.or(length),
            };
        }
    }

    /// The pipeline for `generation` produced audio.
    pub fn on_started(&mut self, generation: u64, seekable: bool) {
        if generation != self.generation {
            return;
        }
        self.loading = false;
        self.misses = 0;
        self.begun.get_or_insert_with(Instant::now);
        self.settle(true);
        self.seekable = seekable;
        if let Some(entry) = self.queue.current()
            && !entry.autoplay
            && self.checkpoint.is_zero()
        {
            let entry = entry.clone();
            self.emit(Effect::Played(Box::new(entry)));
        }
        self.note_station();
    }

    /// Goes by what plays now. A suggestion does not replace a station: it only
    /// fills in for one that has failed.
    fn note_station(&mut self) {
        if self.stay_247
            && let Some(entry) = self.queue.current().filter(|entry| !entry.autoplay)
        {
            let station = entry.track.live.then(|| {
                let mut station = NewEntry::by(entry.requester, entry.track.clone(), entry.mode);
                station.owner = entry.owner;
                station
            });
            self.keep_station(station);
        }
    }

    fn keep_station(&mut self, station: Option<NewEntry>) {
        let what = |station: &Option<NewEntry>| {
            let station = station.as_ref()?;
            Some((station.track.url.clone(), station.requester))
        };
        if what(&station) != what(&self.station) {
            self.station = station;
            self.breaks = 0;
            self.tell_station();
        }
    }

    /// Has the station written down. All of that goes through the backend, so
    /// that the last one stands.
    pub fn tell_station(&mut self) {
        self.emit(Effect::Station(self.station.clone().map(Box::new)));
    }

    /// The station of the last run. It begins once somebody listens.
    pub fn restore_station(&mut self, mut station: NewEntry) {
        station.track.live = true;
        self.station = Some(station);
    }

    /// The station does not play any more, though nobody ended it. False when
    /// something else follows, or it is no station.
    fn await_station(&mut self) -> bool {
        let kept = self.station.as_ref().map(|station| &station.track.url);
        let current = self.queue.current().map(|entry| &entry.track.url);
        let others = self.queue.waiting().next().is_some();
        if !self.stay_247 || kept.is_none() || kept != current || others {
            return false;
        }
        if self.begun.is_some_and(|at| at.elapsed() >= STATION_STEADY) {
            self.breaks = 0;
        }
        let after = STATION_WAITS[self.breaks.min(STATION_WAITS.len() - 1)];
        if self.breaks == 0 {
            self.tell(
                "station_lost",
                Event::PlaybackFailed,
                crate::tr!("notice.station_lost"),
            );
        }
        self.breaks += 1;
        self.queue.advance(Ending::Failed);
        self.generation += 1;
        self.go_idle();
        self.station_token += 1;
        self.emit(Effect::Arm {
            kind: TimerKind::Station,
            after,
            token: self.station_token,
        });
        true
    }

    /// Somebody is here, and 24/7 mode goes on with its station.
    fn resume_station(&mut self) {
        let interrupted = std::mem::take(&mut self.interrupted);
        if !self.stay_247 {
            return;
        }
        if self.queue.is_empty() {
            if let Some(station) = self.station.clone()
                && self
                    .queue
                    .push(vec![station], self.settings.queue_limit)
                    .is_ok()
            {
                self.queue.start();
                self.play_fresh();
            }
        } else if interrupted && self.held && self.queue.current().is_some_and(|e| e.track.live) {
            self.held = false;
            self.play_current(Duration::ZERO, false, false);
        }
    }

    /// The broadcaster of `generation` plays something else now.
    pub fn on_title(&mut self, generation: u64, song: OnAir) {
        if generation == self.generation {
            self.on_air = Some(song).filter(|song| !song.title.is_empty());
        }
    }

    /// An advertisement in the stream of `generation` begins or ends. It
    /// may come with gaps, which are not the fault of the connection.
    pub fn on_advert(&mut self, generation: u64, now: bool) {
        if generation != self.generation || self.queue.current().is_none() {
            return;
        }
        if now && !self.advert {
            self.tell("advert", Event::Advert, crate::tr!("notice.advert"));
        }
        self.advert = now;
    }

    pub fn has_advert(&self) -> bool {
        self.advert
    }

    pub fn on_left_out(&mut self, generation: u64, left_out: Duration) {
        if generation == self.generation {
            self.left_out = left_out;
        }
    }

    pub fn left_out(&self) -> Duration {
        self.left_out
    }

    pub fn on_air(&self) -> Option<&OnAir> {
        self.on_air.as_ref()
    }

    /// What may overlap the end of the playing entry, if anything.
    pub fn upcoming(&self, generation: u64) -> Option<&Entry> {
        let audible = generation == self.generation
            && self.active
            && !(self.loading || self.paused || self.held || self.server_muted);
        audible.then(|| self.queue.upcoming()).flatten()
    }

    /// The entries after that of `generation`, for as long as it plays.
    pub fn following(&self, generation: u64, count: usize) -> Vec<Entry> {
        if generation != self.generation || !self.active {
            return Vec::new();
        }
        self.queue.following(count)
    }

    /// Moves on while the playing entry still sounds. The caller blends the
    /// audio, so nothing is emitted. `None` if the queue changed meanwhile.
    pub fn cross_over(&mut self, generation: u64, next: EntryId) -> Option<StartRequest> {
        if self.upcoming(generation)?.id != next {
            return None;
        }
        let entry = self.queue.advance(Ending::Natural)?.clone();
        self.play += 1;
        self.generation += 1;
        self.autoplay_token += 1;
        self.attempts = 0;
        self.excluded.clear();
        self.seekable = true;
        self.on_air = None;
        self.advert = false;
        self.left_out = Duration::ZERO;
        self.loading = true;
        self.checkpoint = Duration::ZERO;
        if self.vote_entry != Some(entry.id.0) {
            self.votes.clear();
            self.vote_entry = Some(entry.id.0);
        }
        Some(StartRequest {
            entry,
            position: Duration::ZERO,
            play: self.play,
            generation: self.generation,
            paused: false,
            exclude: Vec::new(),
            refresh: false,
        })
    }

    pub fn on_finished(&mut self, generation: u64) {
        if generation != self.generation || self.queue.current().is_none() {
            return;
        }
        self.active = false;
        if self.await_station() {
            return;
        }
        let seed = self.queue.current().map(|e| e.track.clone());
        let next = self.queue.advance(Ending::Natural).is_some();
        if next {
            self.play_fresh();
        } else {
            self.finish_queue(seed);
        }
    }

    fn finish_queue(&mut self, seed: Option<TrackInfo>) {
        self.generation += 1;
        self.go_idle();
        self.ended_with.clone_from(&seed);
        if let Some(seed) = seed
            && self.autoplay
            && !self.held
            && self.channel.is_some()
        {
            self.suggest(seed, false);
        } else if self.awaited > 0 {
            self.end_untold = true;
        } else {
            self.tell_ended();
        }
    }

    fn tell_ended(&mut self) {
        if self.channel.is_some() {
            self.tell(
                "queue_ended",
                Event::QueueEnded,
                crate::tr!("notice.queue_ended"),
            );
        }
    }

    /// Somebody's request for a song is being looked up, or no longer is.
    pub fn on_lookup(&mut self, begins: bool) {
        if begins {
            self.awaited += 1;
            return;
        }
        self.awaited = self.awaited.saturating_sub(1);
        if self.awaited == 0
            && std::mem::take(&mut self.end_untold)
            && self.ended_with.is_some()
            && self.queue.current().is_none()
        {
            self.tell_ended();
        }
    }

    /// A candidate from the autoplay request, or none.
    pub fn on_autoplay(&mut self, token: u64, found: Option<Suggestion>) {
        if token != self.autoplay_token || !self.autoplay || self.queue.upcoming().is_some() {
            return;
        }
        let ended = self.queue.current().is_none();
        let Some(found) = found else {
            if !ended {
                return;
            }
            self.tell(
                "autoplay_none",
                Event::QueueEnded,
                crate::tr!("notice.autoplay_none"),
            );
            return;
        };
        if self.suggested.len() == SUGGESTIONS_KEPT {
            self.suggested.pop_front();
        }
        let entry = found.entry.clone();
        self.suggested.push_back(found);
        self.turn += 1;
        let added = self.queue.push(vec![entry], self.settings.queue_limit);
        if added.is_ok() && ended {
            self.queue.start();
            self.play_fresh();
        }
    }

    pub fn on_failed(
        &mut self,
        generation: u64,
        kind: FailureKind,
        provider: Option<ProviderId>,
        position: Duration,
        why: impl Into<Why>,
    ) {
        if generation != self.generation || self.queue.current().is_none() {
            return;
        }
        self.active = false;
        // Playback goes on where a seek under way was to take it.
        let position = self.seeking.take().unwrap_or(position);
        if kind == FailureKind::Host {
            // Keep the entry and the queue: `resume` tries again.
            self.loading = false;
            self.checkpoint = position;
            self.paused = true;
            self.settle(false);
            let title = self.queue.current().map(|e| name(&e.track).to_owned());
            let why = why.into();
            self.tell(
                "play_failed",
                Event::PlaybackFailed,
                crate::tr!(
                    "notice.play_failed",
                    title = title.unwrap_or_default(),
                    reason = why.text
                ),
            );
            return;
        }
        // One that was never good is a failure like any other.
        let outlived = kind == FailureKind::Expired && !self.loading;
        self.attempts += u8::from(!outlived);
        let nowhere = kind == FailureKind::Unmatched;
        if outlived || (self.attempts < ATTEMPTS_PER_ENTRY && !nowhere) {
            // First retry refreshes the address; afterwards another source.
            let switch_source = !outlived && (kind == FailureKind::Source || self.attempts > 1);
            if switch_source
                && let Some(provider) = provider
                && !self.excluded.contains(&provider)
            {
                self.excluded.push(provider);
            }
            let resume = if self.seekable {
                position
            } else {
                Duration::ZERO
            };
            let paused = self.paused;
            self.play_current(resume, paused, true);
            return;
        }
        self.settle(false);
        if self.await_station() {
            return;
        }
        let title = self
            .queue
            .current()
            .map(|e| name(&e.track).to_owned())
            .unwrap_or_default();
        let why = why.into();
        let text = crate::tr!("notice.play_failed", title = title, reason = why.text);
        let card = Event::PlaybackFailed.card(text);
        self.post("play_failed", why.rows.into_iter().fold(card, Reply::row));
        // Only this song is dropped; a failed entry is never requeued, so a
        // looping queue of broken songs still drains.
        self.misses = self.misses.saturating_add(1);
        let failed = self.queue.current().map(|e| (e.autoplay, e.track.clone()));
        if self.queue.advance(Ending::Failed).is_some() {
            self.play_fresh();
        } else {
            let seed =
                failed
                    .filter(|_| self.misses < AUTOPLAY_MISSES)
                    .map(|(suggested, track)| {
                        let played = self.queue.history().next_back();
                        let played = played.filter(|_| suggested).map(|e| e.track.clone());
                        played.unwrap_or(track)
                    });
            self.finish_queue(seed);
        }
    }

    // ------------------------------------------------------------- commands

    /// Claims session ownership for the first initiator, and once the owner has
    /// left the room for the first listener who adds something after that.
    pub fn claim(&mut self, user: UserId) {
        let listens = |user: &UserId| self.presence.contains(*user);
        let left = self.session_owner.is_some_and(|owner| !listens(&owner));
        if self.session_owner.is_none() || !self.is_session_active() || (left && listens(&user)) {
            self.session_owner = Some(user);
        }
    }

    /// Appends entries and starts playback when idle. Returns true if the new
    /// order starts immediately.
    pub fn play(&mut self, actor: Actor, entries: Vec<NewEntry>) -> Result<bool, SessionError> {
        self.play_batch(actor, entries).map(|(started, _)| started)
    }

    /// [`play`](Self::play), also returning the IDs the entries were given.
    pub fn play_batch(
        &mut self,
        actor: Actor,
        entries: Vec<NewEntry>,
    ) -> Result<(bool, Vec<u64>), SessionError> {
        self.gate(actor).play()?;
        self.claim(actor.user);
        let ids = self.queue.push(entries, self.settings.queue_limit)?;
        let ids = ids.into_iter().map(|id| id.0).collect();
        if self.queue.current().is_some() {
            return Ok((false, ids));
        }
        self.queue.start();
        self.play_fresh();
        Ok((true, ids))
    }

    /// Plays `entry` after the current one, for a song whose turn had come but
    /// that could not be played. Like that song, it needs no right to pass
    /// others. Tells whether it starts now, and its id.
    pub fn play_instead(
        &mut self,
        actor: Actor,
        entry: NewEntry,
    ) -> Result<(bool, Vec<u64>), SessionError> {
        if self.queue.current().is_none() {
            return self.play_batch(actor, vec![entry]);
        }
        self.gate(actor).play()?;
        self.claim(actor.user);
        let limit = self.settings.queue_limit;
        self.queue.steer(entry, SteerPosition::Next, limit)?;
        let ids = self.queue.waiting().next().map(|entry| entry.id.0);
        Ok((false, ids.into_iter().collect()))
    }

    pub fn pause(&mut self, actor: Actor) -> Result<(), SessionError> {
        let current = self.current()?;
        self.gate(actor).control_current(current)?;
        if self.paused || self.held {
            return Err(SessionError::AlreadyPaused);
        }
        self.paused = true;
        self.emit(Effect::SetPaused(true));
        Ok(())
    }

    pub fn resume(&mut self, actor: Actor) -> Result<(), SessionError> {
        let current = self.current()?;
        self.gate(actor).control_current(current)?;
        if !self.paused && !self.held {
            return Err(SessionError::NotPaused);
        }
        if self.server_muted {
            return Err(SessionError::ServerMuted);
        }
        self.held = false;
        self.paused = false;
        if self.active {
            self.emit(Effect::SetPaused(false));
        } else {
            let position = self.checkpoint;
            self.play_current(position, false, false);
        }
        Ok(())
    }

    pub fn stop(&mut self, actor: Actor) -> Result<(), SessionError> {
        self.gate(actor).manage_session()?;
        self.keep_station(None);
        self.stop_internal();
        Ok(())
    }

    fn stop_internal(&mut self) {
        self.queue.stop();
        self.ended_with = None;
        self.held = false;
        self.autoplay_token += 1;
        self.go_idle();
    }

    /// Single skip by vote or authority, or an authorised multi-skip.
    pub fn skip(
        &mut self,
        actor: Actor,
        amount: usize,
        force: bool,
    ) -> Result<SkipOutcome, SessionError> {
        let targets = self.queue.skip_targets(amount)?;
        let gate = self.gate(actor);
        if amount > 1 {
            gate.skip_many(&targets)?;
        } else {
            let current = targets[0];
            if force {
                gate.force_skip(current)?;
            } else if gate.skip(current)? == SkipRight::Vote {
                return self.vote(actor);
            }
        }
        self.do_skip(amount)?;
        Ok(SkipOutcome::Skipped(amount))
    }

    fn do_skip(&mut self, amount: usize) -> Result<(), SessionError> {
        self.note_skip();
        let seed = self.queue.current().map(|e| e.track.clone());
        let next = self.queue.skip(amount)?.is_some();
        self.keep_station(None);
        if next {
            self.play_fresh();
        } else {
            self.finish_queue(seed);
        }
        Ok(())
    }

    fn vote(&mut self, actor: Actor) -> Result<SkipOutcome, SessionError> {
        if !actor.in_channel || !self.presence.contains(actor.user) {
            return Err(SessionError::NotEligible);
        }
        if !self.votes.insert(actor.user) {
            return Err(SessionError::AlreadyVoted);
        }
        if self.tally().is_some() {
            self.do_skip(1)?;
            return Ok(SkipOutcome::Skipped(1));
        }
        Ok(SkipOutcome::Voted {
            have: self.votes.len(),
            need: self.votes_needed(),
        })
    }

    /// `Some` when the current votes suffice. Voters who left do not count.
    fn tally(&mut self) -> Option<()> {
        self.votes.retain(|v| self.presence.0.contains(v));
        let need = self.votes_needed();
        (!self.votes.is_empty() && self.votes.len() >= need).then_some(())
    }

    pub fn previous(&mut self, actor: Actor, amount: usize) -> Result<(), SessionError> {
        match self.queue.current() {
            // Interrupting follows the same rule as an immediate skip.
            Some(current) => self.gate(actor).force_skip(current)?,
            None => self.gate(actor).play()?,
        }
        self.queue.previous(amount, self.settings.queue_limit)?;
        self.claim(actor.user);
        self.play_fresh();
        Ok(())
    }

    pub fn replay(&mut self, actor: Actor) -> Result<(), SessionError> {
        match self.queue.current() {
            Some(current) => self.gate(actor).control_current(current)?,
            None => self.gate(actor).play()?,
        }
        self.queue.replay()?;
        self.claim(actor.user);
        self.play_fresh();
        Ok(())
    }

    /// Absolute seek. `position_now` supports the paused-checkpoint case.
    pub fn seek(&mut self, actor: Actor, target: Duration) -> Result<SkipOutcome, SessionError> {
        let current = self.current()?;
        self.gate(actor).seek(current)?;
        if !self.seekable || current.track.live {
            return Err(SessionError::NotSeekable);
        }
        if current.track.duration.is_some_and(|d| target >= d) {
            // Reaching the end is a skip and needs the same authority.
            self.gate(actor).force_skip(current)?;
            self.do_skip(1)?;
            return Ok(SkipOutcome::Skipped(1));
        }
        self.checkpoint = target;
        if self.active {
            self.seeking = Some(target);
            self.emit(Effect::Seek {
                position: target,
                generation: self.generation,
            });
        }
        Ok(SkipOutcome::Skipped(0))
    }

    pub fn jump(&mut self, actor: Actor, position: usize) -> Result<(), SessionError> {
        self.queue.at(position)?;
        let targets = if self.queue.current().is_some() {
            // The current entry plus the waiting entries before the target.
            self.queue.skip_targets(position)?
        } else {
            self.queue.waiting().take(position).collect()
        };
        let gate = self.gate(actor);
        gate.skip_many(&targets)?;
        // The entry being started must itself be authorised.
        gate.mutate(&[self.queue.at(position)?])?;
        self.queue.jump(position)?;
        self.play_fresh();
        Ok(())
    }

    /// Checks `steer` rights before the (slow) resolution happens.
    pub fn check_steer(&self, actor: Actor, position: SteerPosition) -> Result<(), SessionError> {
        let gate = self.gate(actor);
        match (position, self.queue.current()) {
            (SteerPosition::Now, Some(current)) => gate.force_skip(current)?,
            (SteerPosition::Now, None) => gate.play()?,
            (SteerPosition::Next, _) => {
                gate.insert_ahead(&self.queue.waiting().collect::<Vec<_>>())?;
            }
            (SteerPosition::Index(i), _) => {
                if i == 0 || i > self.queue.len() + 1 {
                    return Err(QueueError::OutOfRange(i).into());
                }
                gate.insert_ahead(&self.queue.waiting().skip(i - 1).collect::<Vec<_>>())?;
            }
        }
        Ok(())
    }

    pub fn steer(
        &mut self,
        actor: Actor,
        entry: NewEntry,
        position: SteerPosition,
    ) -> Result<(), SessionError> {
        self.check_steer(actor, position)?;
        self.claim(actor.user);
        let limit = self.settings.queue_limit;
        if self.queue.steer(entry, position, limit)? {
            self.held = false;
            self.play_fresh();
        } else if self.queue.current().is_none() {
            self.queue.start();
            self.play_fresh();
        }
        Ok(())
    }

    pub fn remove(&mut self, actor: Actor, positions: &[usize]) -> Result<usize, SessionError> {
        let affected = self
            .queue
            .positions(positions)?
            .iter()
            .map(|p| self.queue.at(*p))
            .collect::<Result<Vec<_>, _>>()?;
        self.gate(actor).mutate(&affected)?;
        Ok(self.queue.remove(positions)?.len())
    }

    pub fn remove_owner(&mut self, actor: Actor, owner: UserId) -> Result<usize, SessionError> {
        let positions = self.queue.owned_positions(owner);
        if positions.is_empty() {
            self.gate(actor).play()?;
            return Ok(0);
        }
        self.remove(actor, &positions)
    }

    pub fn move_entry(&mut self, actor: Actor, from: usize, to: usize) -> Result<(), SessionError> {
        let entry = self.queue.at(from)?;
        self.queue.at(to)?;
        self.gate(actor).mutate(&[entry])?;
        Ok(self.queue.move_entry(from, to)?)
    }

    pub fn swap(&mut self, actor: Actor, a: usize, b: usize) -> Result<(), SessionError> {
        let entries = [self.queue.at(a)?, self.queue.at(b)?];
        self.gate(actor).mutate(&entries)?;
        Ok(self.queue.swap(a, b)?)
    }

    /// Drops the waiting entries. `seen` is the [`Queue::grown`] a question was
    /// asked at: the answer does not cover entries added since.
    pub fn clear(&mut self, actor: Actor, seen: Option<u64>) -> Result<usize, SessionError> {
        self.gate(actor).manage_session()?;
        if seen.is_some_and(|seen| seen != self.queue.grown()) {
            return Err(QueueError::Stale.into());
        }
        Ok(self.queue.clear())
    }

    pub fn shuffle(&mut self, actor: Actor) -> Result<(), SessionError> {
        self.gate(actor).manage_session()?;
        if self.queue.len() < 2 {
            return Err(QueueError::Empty.into());
        }
        self.queue.shuffle(&mut rand::rng());
        Ok(())
    }

    pub fn set_loop(&mut self, actor: Actor, mode: LoopMode) -> Result<(), SessionError> {
        self.gate(actor).manage_session()?;
        self.queue.loop_mode = mode;
        if mode != LoopMode::Off {
            self.queue.drop_suggestions();
        }
        Ok(())
    }

    pub fn volume(&self) -> u16 {
        self.volume
    }

    /// What to go back to from silence.
    pub fn volume_unmuted(&self) -> u16 {
        self.unmuted
    }

    pub fn set_volume(&mut self, actor: Actor, percent: u16) -> Result<(), SessionError> {
        self.gate(actor).manage_session()?;
        self.restore_volume(percent);
        Ok(())
    }

    /// The volume of the last run.
    pub fn restore_volume(&mut self, percent: u16) {
        if self.volume != percent {
            if percent > 0 {
                self.unmuted = percent;
            }
            self.volume = percent;
            self.tell_volume();
        }
    }

    /// Has the volume applied and written down.
    pub fn tell_volume(&mut self) {
        self.emit(Effect::Volume(self.volume));
    }

    pub fn deduplicate(&mut self, actor: Actor) -> Result<usize, SessionError> {
        self.gate(actor).manage_session()?;
        Ok(self.queue.deduplicate())
    }

    pub fn set_autoplay(&mut self, actor: Actor, on: bool) -> Result<(), SessionError> {
        self.gate(actor).manage_session()?;
        self.autoplay = on;
        self.foreseen = None;
        if !on {
            self.autoplay_token += 1;
            self.queue.drop_suggestions();
        } else if let Some(seed) = self.ended_with.clone()
            && self.channel.is_some()
        {
            // The queue has already ended, so nothing else would ask for one.
            self.suggest(seed, false);
        }
        Ok(())
    }

    pub fn set_sleep(
        &mut self,
        actor: Actor,
        after: Option<Duration>,
    ) -> Result<bool, SessionError> {
        self.gate(actor).manage_session()?;
        self.sleep_token += 1;
        let was = std::mem::replace(&mut self.sleeping, after.is_some());
        match after {
            Some(after) => self.emit(Effect::Arm {
                kind: TimerKind::Sleep,
                after,
                token: self.sleep_token,
            }),
            None => self.emit(Effect::Disarm(TimerKind::Sleep)),
        }
        Ok(was)
    }

    /// Apply the persistent 24/7 mode (permission is checked by the caller).
    pub fn set_247(&mut self, on: bool) {
        self.stay_247 = on;
        if !on {
            self.keep_station(None);
        } else if self.active && !self.loading {
            self.note_station();
        }
        if on {
            self.emit(Effect::Disarm(TimerKind::Idle));
            self.idle_token += 1;
        } else if self.queue.is_empty() {
            self.arm_idle();
        }
    }

    /// The profile of `user` changed.
    pub fn filters_changed(&mut self, user: UserId) -> bool {
        let applies = self.active && self.queue.current().is_some_and(|e| e.owner == user);
        if applies {
            self.emit(Effect::Refilter);
        }
        self.choice_changed(user);
        applies
    }

    /// `user` chose other filters or another quality, which the panel shows for
    /// the owner of the track.
    pub fn choice_changed(&mut self, user: UserId) {
        if self.queue.current().is_some_and(|e| e.owner == user) {
            self.choices += 1;
        }
    }

    // ---------------------------------------------------------------- voice

    /// The bot is connected to `channel`. Moving resets votes.
    pub fn on_connected(&mut self, channel: u64) {
        self.on_voice_restored();
        if self.channel != Some(channel) {
            self.votes.clear();
            self.channel = Some(channel);
            if self.queue.is_empty() {
                self.arm_idle();
            }
        }
    }

    /// An administrator moved the bot; the session follows.
    pub fn on_moved(&mut self, channel: u64) {
        self.tell(
            "moved",
            Event::Moved,
            crate::tr!(
                "notice.moved",
                old = self.channel.unwrap_or(channel),
                new = channel
            ),
        );
        self.on_connected(channel);
    }

    /// `name` now stays in `channel` around the clock in place of this bot.
    pub fn on_relieved(&mut self, channel: u64, name: &str) {
        self.set_247(false);
        self.tell(
            "relieved",
            Event::Moved,
            crate::tr!("notice.relieved", name = name, channel = channel),
        );
    }

    /// The voice driver gave up. The queue stays. True when the caller is to
    /// repair the connection: nobody else is at it.
    pub fn on_voice_lost(&mut self) -> bool {
        self.voice_lost = self.channel.is_some();
        self.voice_lost && !std::mem::replace(&mut self.repairing, true)
    }

    /// The voice driver has a connection, whoever asked for it.
    pub fn on_voice_restored(&mut self) {
        self.voice_lost = false;
        self.quality.new_connection();
    }

    /// The gateway is back, with a new session if `voice_ends`. True when voice
    /// has to be joined again; earlier attempts failed for want of a gateway
    /// and do not count.
    pub fn on_gateway_back(&mut self, voice_ends: bool) -> bool {
        self.repairs = None;
        self.channel.is_some() && (voice_ends || self.voice_lost)
    }

    /// The voice server has answered a heartbeat, or has not. Listeners hear
    /// about it when it goes on being bad while music plays, and when that is
    /// over.
    pub fn on_heartbeat(&mut self, sample: Sample) {
        let playing = self.audible();
        if let Some(change) = self.quality.take(sample, playing) {
            self.tell_condition(change);
        }
    }

    /// The voice server has missed this share of the packets for some seconds.
    pub fn on_loss(&mut self, share: f32) {
        let playing = self.audible();
        if let Some(change) = self.quality.lost(share, playing) {
            self.tell_condition(change);
        }
    }

    fn audible(&self) -> bool {
        self.active && !(self.loading || self.paused || self.held || self.voice_lost || self.advert)
    }

    /// Losses come and go. One message follows them, so that the channel is not
    /// filled and nothing outdated stays in it.
    fn tell_condition(&mut self, change: Change) {
        let (kind, event, text) = match change {
            Change::Worse(cause) => {
                let text = match cause {
                    Cause::Loss(percent) => crate::tr!("notice.unstable_loss", percent = percent),
                    Cause::Host => crate::tr!("notice.unstable_host"),
                    Cause::Network => crate::tr!("notice.unstable_network"),
                    Cause::Source => crate::tr!("notice.unstable_source"),
                    Cause::Unknown => crate::tr!("notice.unstable_unknown"),
                };
                ("unstable", Event::Unstable, text)
            }
            Change::Calm => ("calm", Event::Calm, crate::tr!("notice.calm")),
        };
        let now = Instant::now();
        let place = match self.condition.take() {
            Some((place, last)) if now.duration_since(last) < CONDITION_FOLLOWED => place,
            _ => Place::default(),
        };
        self.condition = Some((place.clone(), now));
        self.post(kind, event.card(text).at(place));
    }

    /// How long to wait before the next attempt to join again. `None` when the
    /// connection is back, or lost for good: then the listeners are told.
    pub fn next_repair(&mut self, now: Instant) -> Option<Duration> {
        let wait = if self.voice_lost {
            let before = self
                .repairs
                .filter(|(_, last)| now.duration_since(*last) < REPAIRS_FORGOTTEN)
                .map_or(0, |(count, _)| count);
            let wait = REPAIR_WAITS.get(before).copied();
            if wait.is_some() {
                self.repairs = Some((before + 1, now));
            } else {
                self.tell(
                    "voice_lost",
                    Event::VoiceLost,
                    crate::tr!("notice.voice_lost"),
                );
            }
            wait
        } else {
            None
        };
        self.repairing = wait.is_some();
        wait
    }

    /// The process is stopping. True when a listener is losing music and is
    /// being told.
    pub fn on_shutdown(&mut self) -> bool {
        let playing = self.channel.is_some() && self.queue.current().is_some();
        if playing {
            self.tell(
                "restarting",
                Event::Disconnected,
                crate::tr!("notice.restarting"),
            );
        }
        playing
    }

    /// The voice connection was rebuilt: play on from `position`.
    pub fn reconnected(&mut self, position: Duration) {
        self.voice_lost = false;
        if !self.active || self.queue.current().is_none() {
            return;
        }
        let at = if self.loading {
            self.checkpoint
        } else if self.seekable {
            position
        } else {
            Duration::ZERO
        };
        let paused = self.paused;
        self.play_current(at, paused, false);
    }

    /// Explicit leave: disconnect, stop and clear, overriding 24/7.
    pub fn leave(&mut self, actor: Actor) -> Result<(), SessionError> {
        if self.is_session_active() {
            self.gate(actor).manage_session()?;
        } else {
            self.gate(actor).play()?;
        }
        self.emit(Effect::Disconnect);
        self.on_disconnected(Departure::Left);
        Ok(())
    }

    /// Clears the session, keeping persistent preferences.
    pub fn reset(&mut self) {
        // Whoever waits for audio is told that none is coming.
        self.settled.clear();
        self.release_audio();
        self.suggested.clear();
        self.skips.clear();
        self.turn = 0;
        self.queue.reset();
        self.keep_station(None);
        self.interrupted = false;
        self.session_owner = None;
        self.paused = false;
        self.held = false;
        self.sleeping = false;
        self.checkpoint = Duration::ZERO;
        self.votes.clear();
        self.vote_entry = None;
        self.excluded.clear();
        self.empty_token += 1;
        self.idle_token += 1;
        self.sleep_token += 1;
        self.autoplay_token += 1;
        self.station_token += 1;
        for kind in [
            TimerKind::EmptyChannel,
            TimerKind::Idle,
            TimerKind::Sleep,
            TimerKind::Station,
        ] {
            self.emit(Effect::Disarm(kind));
        }
    }

    pub fn on_disconnected(&mut self, departure: Departure) {
        match departure {
            Departure::Left | Departure::Removed => {
                if departure == Departure::Removed && self.channel.is_some() {
                    self.tell("removed", Event::Disconnected, crate::tr!("notice.removed"));
                }
                self.reset();
                self.channel = None;
                self.voice_lost = false;
                self.presence = Presence::default();
            }
            // The driver reconnects; keep everything.
            Departure::Lost => {}
        }
    }

    /// Humans in the bot's channel changed. `position` is where playback is.
    pub fn on_presence(&mut self, presence: Presence, position: Duration) {
        let was_empty = self.presence.count() == 0;
        self.presence = presence;
        let empty = self.presence.count() == 0;
        if self.channel.is_none() {
            return;
        }
        if empty && !was_empty {
            if self.queue.current().is_some() {
                if self.active && !self.loading {
                    self.checkpoint = if self.seekable {
                        position
                    } else {
                        Duration::ZERO
                    };
                }
                let live = self.queue.current().is_some_and(|e| e.track.live);
                self.interrupted = self.stay_247 && live && !self.paused;
                self.held = true;
                self.paused = true;
                self.release_audio();
                let text = if self.interrupted {
                    crate::tr!("notice.room_empty_station")
                } else {
                    crate::tr!("notice.room_empty")
                };
                self.tell("room_empty", Event::HeldPaused, text);
            }
            if self.is_session_active() || !self.stay_247 {
                self.empty_token += 1;
                self.emit(Effect::Arm {
                    kind: TimerKind::EmptyChannel,
                    after: self.settings.empty_hold,
                    token: self.empty_token,
                });
            }
        } else if !empty && was_empty {
            // Returning listeners cancel expiry; resuming stays manual, except
            // for a station that is to be on all the time.
            self.empty_token += 1;
            self.emit(Effect::Disarm(TimerKind::EmptyChannel));
            self.resume_station();
        } else if !empty && !self.votes.is_empty() && self.tally().is_some() {
            // A departure may satisfy a pending vote.
            let _ = self.do_skip(1);
        }
    }

    /// Server mute pauses; unmuting requires a manual resume.
    pub fn on_server_mute(&mut self, muted: bool) {
        let changed = self.server_muted != muted;
        self.server_muted = muted;
        if changed && muted && self.queue.current().is_some() && !self.paused {
            self.paused = true;
            self.emit(Effect::SetPaused(true));
            self.tell("muted", Event::Muted, crate::tr!("notice.muted"));
        }
    }

    pub fn on_timer(&mut self, kind: TimerKind, token: u64) {
        match kind {
            TimerKind::EmptyChannel if token == self.empty_token && self.presence.count() == 0 => {
                let had_music = !self.queue.is_empty() || self.queue.current().is_some();
                self.stop_internal();
                self.queue.reset();
                self.session_owner = None;
                if self.stay_247 {
                    if had_music {
                        self.tell(
                            "cleared_empty",
                            Event::EmptyRoom,
                            crate::tr!("notice.cleared_empty"),
                        );
                    }
                } else {
                    self.tell(
                        "left_empty",
                        Event::EmptyRoom,
                        crate::tr!("notice.left_empty"),
                    );
                    self.emit(Effect::Disconnect);
                    self.on_disconnected(Departure::Left);
                }
            }
            TimerKind::Idle
                if token == self.idle_token && self.queue.is_empty() && !self.stay_247 =>
            {
                self.tell(
                    "left_idle",
                    Event::Idle,
                    crate::tr!(
                        "notice.left_idle",
                        duration = crate::domain::input::format_time(self.settings.idle_timeout)
                    ),
                );
                self.emit(Effect::Disconnect);
                self.on_disconnected(Departure::Left);
            }
            TimerKind::Station if token == self.station_token && self.presence.count() > 0 => {
                self.resume_station();
            }
            TimerKind::Sleep if token == self.sleep_token && self.sleeping => {
                self.sleeping = false;
                self.keep_station(None);
                self.stop_internal();
                self.tell(
                    "sleep_done",
                    Event::SleepDone,
                    crate::tr!("notice.sleep_done"),
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
