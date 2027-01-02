//! Executes a session's effects: resolve, open, filter and hand the audio to
//! the voice connection. One task per guild owns the playing pipeline, so
//! effects apply in order and slow loads never block the session.

mod ahead;
mod autoplay;
pub mod filters;
pub mod hints;
pub mod listen_moe;
mod load;
mod segments;
mod smart;
pub mod timings;
mod transition;
pub mod voice;

use std::collections::{BTreeMap, HashMap};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use limare::{Budget, Profile, SAMPLE_RATE};
use resonare::lyrics::LyricsService;
use resonare::{MatchMode, ProviderId, Resonare, TrackInfo};
use serenya_audio::{
    AudioError, Cuts, Engine, Mode, OpenOptions, PipelineEvent, PipelineHandle, Prepared, lighter,
    plan,
};
use serenya_store::{GuildSettings, GuildStats, Quality, Store};
use songbird::input::Input;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::JoinHandle;

use crate::domain::queue::{EntryId, NewEntry};
use crate::language::{self, Tongue};
use crate::logging::requests::public_link;
use crate::session::actor::{Backend, SessionHandle};
use crate::session::state::{Effect, FailureKind, OnAir, StartRequest, Suggestion, Taste};
use crate::ui::events::Event;
use crate::ui::reasons::{self, Why};
use crate::ui::reply::Reply;
use crate::ui::views::linked_line;
use timings::Stage;
use transition::{Overlap, transition_of};

pub use filters::{FilterControl, Filters};
pub use load::{Load, Streams};
pub use segments::Segments;

/// A profile as saved in the user settings.
pub fn stored_profile(json: Option<&str>) -> Profile {
    let keys: Vec<String> = json
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    Profile::from_keys(&keys)
}

/// The guild's voice connection.
pub trait Voice: Send + Sync + 'static {
    /// Replaces whatever is playing. `None` when there is no connection to
    /// play on, in which case the input is dropped.
    fn play(
        &self,
        input: Input,
        paused: bool,
        bitrate: u32,
    ) -> BoxFuture<'_, Option<Box<dyn Playing>>>;
    fn stop(&self) -> BoxFuture<'_, ()>;
    fn disconnect(&self) -> BoxFuture<'_, ()>;
}

/// Control of one playing input.
pub trait Playing: Send + Sync {
    fn set_paused(&self, paused: bool);
}

/// Posts a message where the session was started from.
pub type Announce = Arc<dyn Fn(Reply) + Send + Sync>;

/// Playlist imports at the same time, over all users. Each may hold a file of
/// 16 MiB and what is read from it.
pub const MAX_IMPORTS: usize = 2;

/// Shared by every guild.
pub struct Services {
    pub resolver: Resonare,
    pub engine: Engine,
    pub store: Store,
    pub budget: Budget,
    /// `None` when lyrics are disabled.
    pub lyrics: Option<Arc<LyricsService>>,
    pub default_quality: Quality,
    /// One permit per decode thread the host may run.
    pub streams: Arc<Semaphore>,
    /// Told when the bot is done in a voice channel.
    pub left: Arc<tokio::sync::Notify>,
    /// Playlist imports at work at the same time.
    pub imports: Semaphore,
    /// Application ID to the emojis that application owns, by name.
    pub emojis: RwLock<BTreeMap<u64, BTreeMap<String, String>>>,
    /// What each application turned out to own when it connected.
    pub owned_emojis: RwLock<BTreeMap<u64, BTreeMap<String, String>>>,
    pub dsp: bool,
    pub history: bool,
    /// `None` when videos are played whole.
    pub segments: Option<Arc<Segments>>,
    pub timings: timings::Timings,
    pub playing_from: PlayingFrom,
    pub listen_moe: listen_moe::ListenMoe,
    pub recovery: crate::recovery::Recovery,
    pub load: Arc<Load>,
    /// The panels in use, of every account.
    pub panels: Arc<crate::app::LivePanels>,
    /// What the hints go by, and how many were given.
    pub told: RwLock<hints::Told>,
    pub hinted: AtomicUsize,
}

impl Services {
    /// The language `user` chose to be answered in.
    pub async fn tongue_of(&self, user: u64) -> Tongue {
        match self.store.user_settings(user).await {
            Ok(settings) => settings.display_language.as_deref().map(language::named),
            Err(error) => {
                tracing::warn!(%error, "cannot read what language to answer in");
                None
            }
        }
    }

    /// The emoji `application` has under `name`. A configured one is used
    /// while the application still owns it. Nothing stands in for one that is
    /// missing.
    pub fn emoji(&self, application: u64, name: &str) -> Option<String> {
        let configured = {
            let map = self.emojis.read().unwrap_or_else(PoisonError::into_inner);
            map.get(&application).and_then(|set| set.get(name)).cloned()
        };
        let owned = self
            .owned_emojis
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        match owned.get(&application) {
            None => configured,
            Some(set) => configured
                .filter(|mention| set.values().any(|v| v == mention))
                .or_else(|| set.get(name).cloned()),
        }
    }

    pub fn provide_emojis(&self, application: u64, set: BTreeMap<String, String>) {
        // A failed listing says nothing about what is owned.
        if !set.is_empty() {
            self.owned_emojis
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(application, set);
        }
    }

    /// A provider's name, after its emoji if this account has one.
    pub fn source_label(&self, application: u64, provider: ProviderId) -> String {
        match self.emoji(application, provider.key()) {
            Some(emoji) => format!("{emoji} {}", provider.display_name()),
            None => provider.display_name().to_owned(),
        }
    }

    /// What goes before a track to say who provides it: the emoji alone, or
    /// the name when there is none.
    pub fn source_tag(&self, application: u64, provider: ProviderId) -> String {
        self.emoji(application, provider.key())
            .unwrap_or_else(|| format!("**{}** ·", provider.display_name()))
    }

    /// The filters `owner` has enabled.
    pub async fn profile_of(&self, owner: u64) -> Profile {
        if !self.dsp {
            return Profile::new();
        }
        match self.store.user_settings(owner).await {
            Ok(settings) => stored_profile(settings.filter_profile.as_deref()),
            Err(error) => {
                tracing::warn!(%error, "cannot read filter profile");
                Profile::new()
            }
        }
    }

    /// Opus bitrate in bits per second.
    async fn bitrate(&self, guild: u64, owner: u64) -> u32 {
        self.quality(guild, owner).await.bitrate_kbps() * 1000
    }

    /// The preset in force: user, then guild, then host default.
    pub async fn quality(&self, guild: u64, owner: u64) -> Quality {
        let unread = |error: serenya_store::Error| {
            tracing::warn!(%error, "cannot read the quality setting; the next default counts");
            None
        };
        let user = self.store.user_settings(owner).await;
        if let Some(quality) = user.map_or_else(unread, |u| u.quality) {
            return quality;
        }
        let guild = self.store.guild_settings(guild).await;
        guild
            .map_or_else(unread, |g| g.default_quality)
            .unwrap_or(self.default_quality)
    }
}

/// Where the position of the current entry comes from.
#[derive(Clone)]
enum Position {
    /// Not playing yet: the position asked for.
    Fixed(Duration),
    Live(PipelineHandle),
}

type Shared = Arc<Mutex<Position>>;

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Message {
    Effect(SessionHandle, Effect),
    Opened(u64, Box<Result<Loaded, Failure>>),
    /// The playing pipeline of this generation reached its cue.
    Cue(u64),
    /// The overlap for this generation and plan finished opening.
    Prepared(u64, u64, Box<Result<Loaded, Failure>>, smart::Around),
    /// Smart Mix planned the overlap, or could not.
    Aligned(u64, u64, EntryId, Box<Loaded>, Option<smart::Planned>),
    /// What is not music in the playing video became known, and whether the
    /// video may still jump over its beginning.
    Segments(u64, Vec<segments::Segment>, bool),
    /// A jump ended: place the cue again.
    Rearm(u64),
}

/// The [`Backend`] of one guild session.
pub struct Player {
    inbox: mpsc::UnboundedSender<Message>,
    position: Shared,
}

impl Player {
    pub fn spawn(
        services: Arc<Services>,
        voice: Arc<dyn Voice>,
        guild: u64,
        application: u64,
        announce: Announce,
    ) -> Arc<Self> {
        let (inbox, messages) = mpsc::unbounded_channel();
        let position: Shared = Arc::new(Mutex::new(Position::Fixed(Duration::ZERO)));
        let worker = Worker {
            services,
            voice,
            guild,
            announce,
            application,
            position: position.clone(),
            inbox: inbox.downgrade(),
            loading: None,
            current: None,
            loads: 0,
            plan: 0,
            planning: None,
            ahead: None,
            foreseen: ahead::Foreseen::default(),
            volume: 100,
            announced: None,
            announcements: 0,
            started: Arc::new(AtomicU64::new(0)),
        };
        crate::logging::spawn(Box::new(worker).run(messages));
        Arc::new(Self { inbox, position })
    }
}

impl Backend for Player {
    fn execute(&self, session: &SessionHandle, effect: Effect) {
        // Visible at once, so a checkpoint taken while loading is right.
        if let Effect::Start(request) = &effect {
            *lock(&self.position) = Position::Fixed(request.position);
        }
        // The worker only stops after this sender is dropped.
        let _ = self.inbox.send(Message::Effect(session.clone(), effect));
    }

    fn position(&self) -> Duration {
        match &*lock(&self.position) {
            Position::Fixed(at) => *at,
            Position::Live(pipeline) => pipeline.position(),
        }
    }

    fn gaps(&self) -> u64 {
        match &*lock(&self.position) {
            Position::Fixed(_) => 0,
            Position::Live(pipeline) => pipeline.underruns(),
        }
    }
}

/// What is not music at the beginning of a video is still left when no more
/// than this of it was heard.
const BARELY_HEARD: Duration = Duration::from_secs(2);

/// How long a stream waits for another one to end.
const ADMISSION_WAIT: Duration = Duration::from_secs(2);

/// Where the audio an account plays in a guild really came from, which is not
/// the requested source when a matching recording plays.
#[derive(Default)]
pub struct PlayingFrom(Mutex<HashMap<(u64, u64), (String, ProviderId)>>);

impl PlayingFrom {
    fn set(&self, application: u64, guild: u64, url: &str, provider: ProviderId) {
        lock(&self.0).insert((application, guild), (url.to_owned(), provider));
    }

    fn forget(&self, application: u64, guild: u64) {
        lock(&self.0).remove(&(application, guild));
    }

    /// Whether the account has a track on in the guild, paused or not.
    pub fn playing(&self, application: u64, guild: u64) -> bool {
        lock(&self.0).contains_key(&(application, guild))
    }

    /// `url` is the current entry's, so that an older track does not answer.
    pub fn of(&self, application: u64, guild: u64, url: &str) -> Option<ProviderId> {
        lock(&self.0)
            .get(&(application, guild))
            .filter(|(playing, _)| playing == url)
            .map(|(_, provider)| *provider)
    }
}

struct Loading {
    id: u64,
    session: SessionHandle,
    request: StartRequest,
    task: JoinHandle<()>,
}

struct Loaded {
    /// What the requested track is called, when the entry knew only its link.
    named: Option<TrackInfo>,
    /// The recording whose stream was opened, which a failure invalidates.
    recording: TrackInfo,
    pipeline: Prepared,
    filters: Option<FilterControl>,
    provider: ProviderId,
    /// The station, where its titles come from elsewhere than the stream.
    station: Option<listen_moe::Station>,
    bitrate: u32,
    notices: Vec<Reply>,
    /// Another recording of the track than the requested one is what plays.
    substituted: bool,
    admission: Weak<Admission>,
    /// Where it starts, which is after what is left out at the beginning.
    start: Duration,
    cuts: Cuts,
    /// They are not known yet.
    pending: Option<segments::Pending>,
}

/// A place among the streams the host allows.
type Admission = OwnedSemaphorePermit;

/// The post for a newly started track. `matched_for` names the requested
/// source when another recording of the track is what plays.
fn now_playing(tag: &str, track: &TrackInfo, matched_for: Option<&str>) -> String {
    let mut post = crate::tr!("notice.now_playing", tag = tag, track = linked_line(track));
    if let Some(requested) = matched_for {
        post.push_str(&crate::tr!("notice.matched_from", source = requested));
    }
    post
}

fn failure_kind(error: &AudioError) -> FailureKind {
    match error {
        AudioError::Expired => FailureKind::Expired,
        error if error.is_delivery() => FailureKind::Delivery,
        _ => FailureKind::Source,
    }
}

#[derive(Clone)]
struct Failure {
    kind: FailureKind,
    provider: ProviderId,
    why: Why,
    /// For the log.
    detail: String,
}

/// How long a pipeline may take to go over from passing audio on to processing
/// it before the track is opened again instead.
const CONVERSION: Duration = Duration::from_millis(500);
/// Smart Mix wants to have heard this much of a track, and prepares ahead.
const BEAT_HEARD: Duration = Duration::from_secs(60);

struct Current {
    session: SessionHandle,
    request: StartRequest,
    pipeline: PipelineHandle,
    filters: Option<FilterControl>,
    playing: Box<dyn Playing>,
    bitrate: u32,
    watcher: JoinHandle<()>,
    overlap: Overlap,
    /// Smart Mix: where the music ends, if that is before the track does.
    ends: Option<Duration>,
    /// Held by its decoder for as long as that runs.
    admission: Weak<Admission>,
    provider: ProviderId,
    /// What plays, which may be a substitute for the entry.
    recording: Arc<TrackInfo>,
    /// Whether effects change the sound now.
    affected: bool,
    counted: load::Counted,
    cuts: Cuts,
    /// Waits to be told what those are.
    asking: Option<segments::Task>,
}

impl Current {
    /// Where it is over.
    fn duration(&self) -> Option<Duration> {
        self.length().map(|length| self.cuts.end(length))
    }

    fn length(&self) -> Option<Duration> {
        let known = self.pipeline.info().duration;
        known.or(self.request.entry.track.duration)
    }

    /// Where that much of the track is left to be heard until `end`.
    fn before(&self, end: Duration, heard: Duration) -> Duration {
        self.cuts.before(end, self.passes(heard))
    }

    /// How much of the track passes while this much of it is heard.
    fn passes(&self, heard: Duration) -> Duration {
        let speed = self.filters.as_ref().map_or(1.0, FilterControl::speed);
        heard.mul_f64(speed)
    }

    /// Whether what is queued may be made anew: what was heard of the beat so
    /// far is forgotten, and the next song counts on it.
    fn may_go_back(&self) -> bool {
        let far = match &self.overlap {
            Overlap::Off | Overlap::Alone => true,
            Overlap::Waiting { at, .. } => {
                at.saturating_sub(self.pipeline.position()) > self.passes(BEAT_HEARD)
            }
            Overlap::Opening { .. } | Overlap::Ready { .. } | Overlap::Aligned { .. } => false,
        };
        self.pipeline.mode() != Mode::Transcode || far
    }

    fn count(&mut self, affected: bool) {
        self.affected = affected;
        let (mode, paused) = (self.pipeline.mode(), self.request.paused);
        self.counted.update(mode, affected, paused);
    }
}

struct Worker {
    application: u64,
    services: Arc<Services>,
    voice: Arc<dyn Voice>,
    guild: u64,
    announce: Announce,
    position: Shared,
    inbox: mpsc::WeakUnboundedSender<Message>,
    loading: Option<Loading>,
    current: Option<Current>,
    loads: u64,
    /// Counts overlap plans, so that work for a replaced one is discarded.
    plan: u64,
    /// The work of the current plan, which a new plan cancels.
    planning: Option<JoinHandle<()>>,
    /// Finds out about the next entries, or for one to suggest.
    ahead: Option<JoinHandle<()>>,
    foreseen: ahead::Foreseen,
    /// Percent.
    volume: u16,
    /// The play last announced, so that one opened anew stays quiet.
    announced: Option<u64>,
    /// How many plays were announced.
    announcements: u64,
    /// Generation last reported as started, so a reopen is not a new play.
    started: Arc<AtomicU64>,
}

impl Worker {
    async fn run(mut self: Box<Self>, mut messages: mpsc::UnboundedReceiver<Message>) {
        while let Some(message) = messages.recv().await {
            let report = self.reporter(&message);
            // Boxed, or this task would hold room for it all along.
            let handled = AssertUnwindSafe(Box::pin(self.handle(message)));
            // The panic itself is in the log already.
            if handled.catch_unwind().await.is_err() {
                self.recover(report).await;
            }
        }
        self.release();
        self.forget_source();
    }

    /// The session and the play that `message` is about, to be told if that
    /// cannot be handled.
    fn reporter(&self, message: &Message) -> Option<(SessionHandle, u64)> {
        if let Message::Effect(session, Effect::Start(request)) = message {
            return Some((session.clone(), request.generation));
        }
        let loading = self.loading.as_ref();
        let loading = loading.map(|l| (&l.session, l.request.generation));
        let current = self.current.as_ref();
        let current = current.map(|c| (&c.session, c.request.generation));
        let (session, generation) = loading.or(current)?;
        Some((session.clone(), generation))
    }

    /// Starts over after a panic, which may have left anything half done: the
    /// sound stops, and the session keeps its queue and can resume.
    async fn recover(&mut self, report: Option<(SessionHandle, u64)>) {
        let at = match &*lock(&self.position) {
            Position::Fixed(at) => *at,
            Position::Live(pipeline) => pipeline.position(),
        };
        let silence = async {
            self.release();
            self.voice.stop().await;
        };
        // A second panic is in the log as well, and must not end this task.
        let silent = AssertUnwindSafe(silence).catch_unwind().await.is_ok();
        *lock(&self.position) = Position::Fixed(at);
        tracing::error!(guild_id = self.guild, silent, "the player started over");
        if let Some((session, generation)) = report {
            // A closed session wants no report.
            let _ = session
                .post(move |state, _| {
                    let reason = crate::tr!("reason.other");
                    state.on_failed(generation, FailureKind::Host, None, at, reason);
                })
                .await;
        }
    }

    /// Handles `message` in the language of whoever asked for its track.
    async fn handle(&mut self, message: Message) {
        let opened = match &message {
            Message::Opened(id, _) => self.loading.as_ref().filter(|l| l.id == *id),
            _ => None,
        };
        let user = opened
            .map(|l| l.request.entry.requester)
            .or_else(|| Some(self.current.as_ref()?.request.entry.requester));
        let tongue = match user {
            Some(user) => self.services.tongue_of(user).await,
            None => None,
        };
        language::speaking(tongue, self.obey(message)).await;
    }

    async fn obey(&mut self, message: Message) {
        match message {
            Message::Effect(session, effect) => self.effect(session, effect).await,
            Message::Opened(id, result) => self.opened(id, *result).await,
            Message::Cue(generation) => self.cue(generation).await,
            Message::Prepared(generation, plan, result, around) => {
                if plan == self.plan {
                    self.prepared(generation, *result, around);
                }
            }
            Message::Aligned(generation, plan, next, loaded, planned) => {
                if plan == self.plan {
                    self.aligned(generation, next, *loaded, planned);
                }
            }
            Message::Segments(generation, segments, jump) => {
                self.leave_out(generation, &segments, jump).await;
            }
            Message::Rearm(generation) => {
                if self.playing(generation) {
                    self.arm().await;
                }
            }
        }
    }

    fn forget_source(&self) {
        self.services
            .playing_from
            .forget(self.application, self.guild);
    }

    /// Cancels work for the overlap planned so far, which frees its stream.
    fn replan(&mut self) {
        self.plan += 1;
        if let Some(task) = self.planning.take() {
            task.abort();
        }
    }

    /// Stops loading and tears down the pipeline.
    fn release(&mut self) {
        self.replan();
        self.forget_ahead();
        if let Some(loading) = self.loading.take() {
            loading.task.abort();
        }
        if let Some(current) = self.current.take() {
            current.watcher.abort();
            let at = current.pipeline.stop();
            let mut position = lock(&self.position);
            if matches!(*position, Position::Live(_)) {
                *position = Position::Fixed(at);
            }
        }
    }

    async fn effect(&mut self, session: SessionHandle, effect: Effect) {
        match effect {
            Effect::Start(request) => {
                self.release();
                *lock(&self.position) = Position::Fixed(request.position);
                self.voice.stop().await;
                self.load(session, *request);
            }
            Effect::StopAudio => {
                self.release();
                self.voice.stop().await;
            }
            Effect::Disconnect => {
                self.release();
                self.forget_source();
                self.voice.disconnect().await;
            }
            Effect::SetPaused(paused) => {
                if let Some(current) = &mut self.current {
                    current.request.paused = paused;
                    current.playing.set_paused(paused);
                    current.count(current.affected);
                } else if let Some(loading) = &mut self.loading {
                    loading.request.paused = paused;
                }
            }
            Effect::Seek {
                position,
                generation,
            } => self.seek(&session, position, generation),
            Effect::Refilter => self.refilter().await,
            Effect::Volume(percent) => {
                // It is also told again to be written down, for which nobody
                // waits.
                if std::mem::replace(&mut self.volume, percent) != percent {
                    self.refilter().await;
                }
                let store = &self.services.store;
                if let Err(error) = store
                    .set_stay_volume(self.application, self.guild, percent)
                    .await
                {
                    tracing::warn!(guild_id = self.guild, %error, "cannot remember the volume");
                }
            }
            Effect::Autoplay { from, token, early } => {
                let after = if early { ahead::SETTLE } else { Duration::ZERO };
                self.autoplay(session, *from, token, after);
            }
            Effect::LookAhead(generation) => {
                let after = match &self.current {
                    // The end is near, or not known.
                    Some(current) if matches!(current.overlap, Overlap::Off) => Duration::ZERO,
                    _ => ahead::SETTLE,
                };
                self.look_ahead(session, generation, after);
            }
            Effect::Played(entry) => {
                let stored = serenya_store::Entry::from_track(&entry.track, entry.mode);
                if self.services.history
                    && let Err(error) = self
                        .services
                        .store
                        .add_history(entry.requester, stored)
                        .await
                {
                    tracing::warn!(%error, "cannot record history");
                }
                let played = GuildStats {
                    songs_played: 1,
                    listening_seconds: 0,
                };
                if let Err(error) = self
                    .services
                    .store
                    .add_guild_stats(self.guild, played)
                    .await
                {
                    tracing::warn!(%error, "cannot record statistics");
                }
            }
            Effect::Station(station) => {
                let station = station.map(|station| serenya_store::Station {
                    user: station.requester,
                    entry: serenya_store::Entry::from_track(&station.track, station.mode),
                });
                let store = &self.services.store;
                if let Err(error) = store
                    .set_station(self.application, self.guild, station)
                    .await
                {
                    tracing::warn!(guild_id = self.guild, %error, "cannot remember the station");
                }
            }
            Effect::Notice(card) => (self.announce)(*card),
            // Timers belong to the session actor.
            Effect::Arm { .. } | Effect::Disarm(_) => {}
        }
    }

    /// Starts resolving and opening in the background.
    fn load(&mut self, session: SessionHandle, request: StartRequest) {
        let Some(inbox) = self.inbox.upgrade() else {
            return;
        };
        if let Some(old) = self.loading.take() {
            old.task.abort();
        }
        self.loads += 1;
        let id = self.loads;
        let services = self.services.clone();
        let (guild, volume) = (self.guild, self.volume);
        let (wanted, foreseen) = (request.clone(), self.foreseen.clone());
        // What is reopened while it plays stays one stream: the new decoder
        // takes over as soon as it is ready.
        let held = self.current.as_ref().and_then(|c| c.admission.upgrade());
        // Whoever opened a live stream may have to wait for its programme.
        let (tell, mut adverts) = watch::channel(false);
        let (listening, generation) = (session.clone(), request.generation);
        crate::logging::spawn(language::carried(async move {
            while adverts.changed().await.is_ok() {
                let now = *adverts.borrow_and_update();
                let told = listening.post(move |state, _| state.on_advert(generation, now));
                if told.await.is_err() {
                    return;
                }
            }
        }));
        let task = crate::logging::spawn(async move {
            let result = async {
                let opening = open(
                    &services,
                    guild,
                    &wanted,
                    &foreseen,
                    held,
                    volume,
                    Some(tell),
                );
                let opened = AssertUnwindSafe(opening).catch_unwind().await;
                // Someone waits for an answer, whatever happened.
                opened.unwrap_or_else(|_| {
                    Err(Failure {
                        kind: FailureKind::Source,
                        provider: wanted.entry.track.provider,
                        why: crate::tr!("reason.other").into(),
                        detail: "opening it panicked".into(),
                    })
                })
            };
            let tongue = services.tongue_of(wanted.entry.requester).await;
            let result = language::speaking(tongue, result).await;
            // The worker is gone only when the session ended.
            let _ = inbox.send(Message::Opened(id, Box::new(result)));
        });
        self.loading = Some(Loading {
            id,
            session,
            request,
            task,
        });
    }

    /// Posts what starts to play, each time it does, if the server wants that.
    async fn announce_track(
        &mut self,
        session: &SessionHandle,
        request: &StartRequest,
        source: ProviderId,
        substituted: bool,
    ) {
        // A later position means a resume or a reopen, not a new play.
        if !request.position.is_zero() || self.announced == Some(request.play) {
            return;
        }
        let track = &request.entry.track;
        match self.services.store.guild_settings(self.guild).await {
            Ok(settings) if settings.announce => {
                self.announced = Some(request.play);
                let requested = substituted
                    .then(|| self.services.source_label(self.application, track.provider));
                let post = Reply::info(now_playing(
                    &self.services.source_tag(self.application, source),
                    track,
                    requested.as_deref(),
                ));
                self.announcements += 1;
                let hint = if settings.hints {
                    self.hint(session, request, &settings).await
                } else {
                    None
                };
                (self.announce)(match hint {
                    Some(hint) => post.footer(hint),
                    None => post,
                });
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "cannot read server settings"),
        }
    }

    /// What to tell under the announcement of `request`, now and then.
    async fn hint(
        &self,
        session: &SessionHandle,
        request: &StartRequest,
        settings: &GuildSettings,
    ) -> Option<String> {
        if !hints::is_due(self.announcements) {
            return None;
        }
        // A session that ended needs no hint.
        let autoplay = session.run(|state, _| state.autoplay).await.ok()?;
        let profile = self.services.profile_of(request.entry.owner).await;
        self.services
            .hint(settings.prefix.as_deref(), autoplay, &profile)
    }

    /// Passes on what an entry turned out to be, and in which language it is
    /// spoken of from here on.
    async fn name(session: &SessionHandle, request: &mut StartRequest, loaded: &mut Loaded) {
        let named = loaded.named.take();
        if let Some(track) = &named {
            request.entry.track = track.clone();
        }
        let tongue = language::spoken().flatten();
        // A closed session shows nothing any more.
        let _ = session
            .post(move |state, _| {
                state.tongue = tongue;
                if let Some(track) = &named {
                    state.queue.describe(track);
                }
            })
            .await;
    }

    async fn opened(&mut self, id: u64, result: Result<Loaded, Failure>) {
        // A superseded load drops its pipeline here, which stops it.
        let Some(loading) = self.loading.take_if(|l| l.id == id) else {
            return;
        };
        let Loading {
            session,
            mut request,
            ..
        } = loading;
        let generation = request.generation;
        let mut loaded = match result {
            Ok(loaded) => loaded,
            // A reopen failed while the audio it was to replace still plays:
            // keep that, and the session as it is.
            Err(failure)
                if self
                    .current
                    .as_ref()
                    .is_some_and(|c| c.request.generation == generation) =>
            {
                tracing::warn!(reason = failure.detail, "cannot reopen the track");
                (self.announce)(Event::EffectFailed.card(crate::tr!("notice.filters_failed")));
                // A closed session has no panel left to correct.
                let _ = session
                    .post(move |state, _| state.on_sought(generation))
                    .await;
                return;
            }
            Err(failure) => {
                let track = &request.entry.track;
                tracing::warn!(
                    provider = failure.provider.key(),
                    reason = failure.detail,
                    link = public_link(track.provider, &track.url),
                    "cannot open a track"
                );
                let at = request.position;
                // A closed session needs no report.
                let _ = session
                    .post(move |state, _| {
                        state.on_failed(
                            generation,
                            failure.kind,
                            Some(failure.provider),
                            at,
                            failure.why,
                        );
                    })
                    .await;
                return;
            }
        };
        Self::name(&session, &mut request, &mut loaded).await;
        self.announce_track(&session, &request, loaded.provider, loaded.substituted)
            .await;
        for notice in std::mem::take(&mut loaded.notices) {
            (self.announce)(notice);
        }
        // The previous pipeline of a reopen is still playing until now.
        if let Some(old) = self.current.take() {
            old.watcher.abort();
            old.pipeline.stop();
        }
        self.play(session, request, loaded).await;
    }

    /// Hands a loaded pipeline to the voice connection.
    async fn play(&mut self, session: SessionHandle, request: StartRequest, loaded: Loaded) {
        self.services.playing_from.set(
            self.application,
            self.guild,
            &request.entry.track.url,
            loaded.provider,
        );
        let pipeline = loaded.pipeline.into_pipeline();
        *lock(&self.position) = Position::Live(pipeline.handle.clone());
        let playing = self
            .voice
            .play(pipeline.input, request.paused, loaded.bitrate)
            .await;
        let Some(playing) = playing else {
            pipeline.handle.stop();
            *lock(&self.position) = Position::Fixed(request.position);
            let (generation, position) = (request.generation, request.position);
            // A closed session wants no report.
            let _ = session
                .post(move |state, _| {
                    let reason = crate::tr!("reason.no_voice");
                    state.on_failed(generation, FailureKind::Host, None, position, reason);
                })
                .await;
            return;
        };
        let affected = loaded.filters.is_some();
        let counted = load::Counted::new(
            &self.services.load,
            pipeline.handle.mode(),
            affected,
            request.paused,
        );
        let recording = Arc::new(loaded.recording);
        let watcher = self.watcher(
            &session,
            &request,
            &pipeline.handle,
            pipeline.events,
            Origin {
                provider: loaded.provider,
                recording: recording.clone(),
                from: loaded.start,
                station: loaded.station,
            },
        );
        let asking = self.await_segments(request.generation, loaded.pending, true);
        self.current = Some(Current {
            session,
            request,
            pipeline: pipeline.handle,
            filters: loaded.filters,
            playing,
            bitrate: loaded.bitrate,
            watcher,
            overlap: Overlap::Off,
            ends: None,
            admission: loaded.admission,
            provider: loaded.provider,
            recording,
            affected,
            counted,
            cuts: loaded.cuts,
            asking,
        });
        self.tell_left_out().await;
        self.arm().await;
    }

    /// Passes on what is not music in the track of `generation` once it is known.
    fn await_segments(
        &self,
        generation: u64,
        pending: Option<segments::Pending>,
        jump: bool,
    ) -> Option<segments::Task> {
        let segments::Pending { answer, task } = pending?;
        let inbox = self.inbox.clone();
        Some(segments::Task::spawn(async move {
            // Given up together.
            let _task = task;
            if let Ok(found) = answer.await
                && let Some(inbox) = inbox.upgrade()
            {
                // The worker is gone only when the session ended.
                let _ = inbox.send(Message::Segments(generation, found, jump));
            }
        }))
    }

    /// Leaves what is not music out of a track that plays already.
    async fn leave_out(&mut self, generation: u64, segments: &[segments::Segment], jump: bool) {
        if !self.playing(generation) {
            return;
        }
        let Some(current) = &mut self.current else {
            return;
        };
        current.asking = None;
        let length = current.recording.duration.or(current.length());
        let Some(length) = length.filter(|_| !current.pipeline.info().live) else {
            return;
        };
        let cuts = segments::cuts(segments, length);
        if cuts.is_empty() {
            return;
        }
        // An ended pipeline has nothing left to leave out.
        if current.pipeline.set_cuts(cuts.clone()).is_err() {
            return;
        }
        if let Some(filters) = &current.filters {
            filters.end_at(to_frames(cuts.end(length)));
        }
        let start = cuts.start(Duration::ZERO);
        // Somebody who has listened for a while is not thrown out of it.
        let begins = jump
            && current.request.position.is_zero()
            && current.pipeline.position() < BARELY_HEARD
            && !start.is_zero();
        current.cuts = cuts;
        if begins {
            let pipeline = current.pipeline.clone();
            crate::logging::spawn(async move {
                match pipeline.seek(start).await {
                    // It was replaced, or somebody went elsewhere.
                    Ok(()) | Err(AudioError::Stopped | AudioError::Superseded) => {}
                    Err(error) => tracing::warn!(%error, "cannot leave out the beginning"),
                }
            });
        }
        self.tell_left_out().await;
        self.arm().await;
    }

    /// Lets the panel say how much is left out.
    async fn tell_left_out(&self) {
        let Some(current) = &self.current else {
            return;
        };
        let generation = current.request.generation;
        let length = current.length().unwrap_or_default();
        let left_out = current.cuts.total(length);
        // A closed session has no panel.
        let _ = current
            .session
            .post(move |state, _| state.on_left_out(generation, left_out))
            .await;
    }

    fn watcher(
        &self,
        session: &SessionHandle,
        request: &StartRequest,
        pipeline: &PipelineHandle,
        events: mpsc::UnboundedReceiver<PipelineEvent>,
        origin: Origin,
    ) -> JoinHandle<()> {
        crate::logging::spawn(language::carried(watch(Watch {
            events,
            inbox: self.inbox.clone(),
            session: session.clone(),
            generation: request.generation,
            seekable: pipeline.info().seekable,
            length: pipeline.info().duration,
            origin,
            started: self.started.clone(),
            services: self.services.clone(),
            guild: self.guild,
        })))
    }

    fn seek(&mut self, session: &SessionHandle, position: Duration, generation: u64) {
        if let Some(loading) = &mut self.loading
            && loading.request.generation == generation
        {
            loading.request.position = position;
            let (session, request) = (loading.session.clone(), loading.request.clone());
            *lock(&self.position) = Position::Fixed(position);
            self.load(session, request);
        } else if let Some(current) = &mut self.current
            && current.request.generation == generation
        {
            // The old cue must not fire while the position moves.
            current.pipeline.set_cue(None);
            current.overlap = Overlap::Off;
            let pipeline = current.pipeline.clone();
            let (provider, recording) = (current.provider, current.recording.clone());
            self.replan();
            let announce = self.announce.clone();
            let inbox = self.inbox.clone();
            let session = session.clone();
            let services = self.services.clone();
            crate::logging::spawn(language::carried(async move {
                // `Stopped` means the pipeline was replaced meanwhile.
                match pipeline.seek(position).await {
                    Ok(()) | Err(AudioError::Stopped) => {}
                    // The later seek reports where playback is.
                    Err(AudioError::Superseded) => return,
                    // Only the address is bad: open the song where the seek
                    // wanted to go, not where it was.
                    Err(error) if error.is_delivery() => {
                        tracing::debug!(provider = provider.key(), %error, "opening again to seek");
                        services.resolver.invalidate_audio(&recording);
                        let kind = failure_kind(&error);
                        let _ = session
                            .post(move |state, _| {
                                let reason = reasons::audio(&error);
                                state.on_failed(generation, kind, Some(provider), position, reason);
                            })
                            .await;
                        return;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "cannot seek");
                        announce(Event::PlaybackFailed.card(crate::tr!("notice.seek_failed")));
                    }
                }
                // A closed session has no panel left to correct.
                let _ = session
                    .post(move |state, _| state.on_sought(generation))
                    .await;
                if let Some(inbox) = inbox.upgrade() {
                    // The worker is gone only when the session ended.
                    let _ = inbox.send(Message::Rearm(generation));
                }
            }));
        }
    }

    async fn refilter(&mut self) {
        if let Some(loading) = &self.loading {
            let (session, request) = (loading.session.clone(), loading.request.clone());
            self.load(session, request);
            return;
        }
        let Some(current) = &mut self.current else {
            return;
        };
        let owner = current.request.entry.owner;
        let profile = self.services.profile_of(owner).await;
        let profile = profile.at_volume(self.volume);
        let mode = current.pipeline.mode();
        let blends = transition_of(&profile).is_some();
        if let Some(control) = &current.filters
            && !(blends && mode == Mode::Encode)
        {
            let affected = !profile.is_empty();
            let refused = if control.may_restart(&profile) && current.may_go_back() {
                let refused = control.set_held(profile);
                // It has ended, or this one is replaced: both start anew.
                let _ = current.pipeline.renew();
                refused
            } else {
                control.set(profile)
            };
            current.count(affected);
            self.tell_refused(refused);
            self.arm().await;
            return;
        }
        if profile.is_empty() {
            return;
        }
        let start = to_frames(current.cuts.start(Duration::ZERO));
        let duration = current.duration().map(to_frames);
        if !(blends && mode != Mode::Transcode) {
            // From what is heard now to what was asked for.
            let made = Filters::new(&Profile::new(), &self.services.budget, start, duration);
            if let Ok((filters, control)) = made {
                let early = mode == Mode::Passthrough || current.may_go_back();
                let refused = match early {
                    true => control.set_held(profile),
                    false => control.set(profile),
                };
                let filters = Box::new(filters);
                let installed = if mode == Mode::Passthrough {
                    let bitrate = self.services.bitrate(self.guild, owner).await;
                    let converted = current.pipeline.convert(filters, bitrate);
                    // One that waits for its source answers when that does.
                    let converted = tokio::time::timeout(CONVERSION, converted).await;
                    converted.unwrap_or(Err(AudioError::NeedsRestart))
                } else {
                    let installed = current.pipeline.set_processor(Some(filters));
                    installed.and_then(|()| match early {
                        true => current.pipeline.renew(),
                        false => Ok(()),
                    })
                };
                if installed.is_ok() {
                    current.filters = Some(control);
                    current.count(true);
                    self.tell_refused(refused);
                    self.arm().await;
                    return;
                }
            }
        }
        if mode != Mode::Transcode {
            // Processing needs decoded audio: reopen where we are.
            let mut request = current.request.clone();
            request.position = current.pipeline.position();
            let session = current.session.clone();
            self.load(session, request);
            return;
        }
        tracing::warn!("cannot apply filters");
        (self.announce)(Event::EffectFailed.card(crate::tr!("notice.filters_failed")));
        self.arm().await;
    }

    /// Says so when there is no room for the filters that were asked for.
    fn tell_refused(&self, refused: tokio::sync::oneshot::Receiver<limare::AdmissionError>) {
        let announce = self.announce.clone();
        crate::logging::spawn(async move {
            if refused.await.is_ok() {
                announce(Event::EffectFailed.card(crate::tr!("notice.filters_failed")));
            }
        });
    }

    fn autoplay(&mut self, session: SessionHandle, taste: Taste, token: u64, after: Duration) {
        self.forget_ahead();
        let services = self.services.clone();
        self.ahead = Some(crate::logging::spawn(async move {
            tokio::time::sleep(after).await;
            let found = services.suggestion(taste).await;
            // A closed session wants no suggestion.
            let _ = session
                .post(move |state, _| {
                    let found = found.zip(state.session_owner);
                    let found = found.map(|((track, seed), owner)| {
                        let mut entry = NewEntry::by(owner, track, MatchMode::Exact);
                        entry.autoplay = true;
                        Suggestion { entry, seed }
                    });
                    state.on_autoplay(token, found);
                })
                .await;
        }));
    }
}

fn to_frames(time: Duration) -> u64 {
    u64::try_from(time.as_millis())
        .unwrap_or(u64::MAX / 1000)
        .saturating_mul(u64::from(SAMPLE_RATE) / 1000)
}

/// `held` is the admission of the stream that the new one replaces.
async fn open(
    services: &Services,
    guild: u64,
    request: &StartRequest,
    foreseen: &ahead::Foreseen,
    held: Option<Arc<Admission>>,
    volume: u16,
    adverts: Option<watch::Sender<bool>>,
) -> Result<Loaded, Failure> {
    let entry = &request.entry;
    let failed = |kind, provider, why: Why, detail: String| Failure {
        kind,
        provider,
        why,
        detail,
    };
    // Taken before any work, so that simultaneous requests cannot all pass.
    // The wait covers a replaced pipeline whose thread is still leaving.
    let admitted = async {
        let free = services.streams.clone().acquire_owned();
        let permit = tokio::time::timeout(ADMISSION_WAIT, free).await.ok()?;
        permit.ok().map(Arc::new)
    };
    let permit = match held {
        Some(held) => Some(held),
        None => admitted.await,
    };
    let Some(permit) = permit else {
        return Err(failed(
            FailureKind::Host,
            entry.track.provider,
            crate::tr!("reason.host_full").into(),
            "the host's stream limit is reached".into(),
        ));
    };
    let admission = Arc::downgrade(&permit);
    let asked = Instant::now();
    let mut segments = services.ask_segments(guild, &entry.track).await;
    let known = if request.refresh {
        services.resolver.invalidate_audio(&entry.track);
        foreseen.forget(entry.id);
        None
    } else {
        foreseen.of(entry.id).filter(|_| request.exclude.is_empty())
    };
    let answer = match known {
        Some(answer) => answer,
        None => ahead::find(services, entry, &request.exclude).await,
    };
    let ahead::Found { named, resolution } = *answer?;
    let track = named.as_ref().unwrap_or(&entry.track);
    let source = resolution.source;
    let recording = resolution.track;
    let provider = source.provider;
    let station = services.listen_moe.station(&source.url);
    let resolve_ms = asked.elapsed().as_millis();
    // The video that plays may be another one than the link leads to.
    if (recording.provider, &recording.id) != (entry.track.provider, &entry.track.id) {
        segments = services.ask_segments(guild, &recording).await;
    }

    let mut notices = Vec::new();
    // A reopen at a later position has said this already.
    if source.preview && request.position.is_zero() {
        notices.push(Event::Fallback.card(crate::tr!("notice.preview", title = track.title)));
    }

    let bitrate = services.bitrate(guild, entry.owner).await;
    let profile = services.profile_of(entry.owner).await.at_volume(volume);
    let (found, pending) = segments.map_or_else(Default::default, segments::Asked::now);
    let length = recording.duration.or(track.duration);
    let cuts = length.map_or_else(Cuts::default, |length| segments::cuts(&found, length));
    let start = match request.position {
        Duration::ZERO => cuts.start(Duration::ZERO),
        position => position,
    };
    let duration = length.map(|length| to_frames(cuts.end(length)));
    let (mut processor, mut control) = (None, None);
    if !profile.is_empty() {
        let begins = to_frames(cuts.start(Duration::ZERO));
        let filters = |profile: &Profile| Filters::new(profile, &services.budget, begins, duration);
        let made = match filters(&profile) {
            Ok(made) => Some(made),
            Err(error) => {
                tracing::warn!(%error, "playing without filters");
                notices.push(Event::EffectFailed.card(crate::tr!("notice.no_filters")));
                // The volume needs no room, and without it the song would be
                // louder or quieter than the others.
                let alone = Profile::new().at_volume(volume);
                (!alone.is_empty()).then(|| filters(&alone).ok()).flatten()
            }
        };
        if let Some((filters, handle)) = made {
            processor = Some(Box::new(filters) as Box<dyn serenya_audio::Processor>);
            control = Some(handle);
        }
    }
    // A transition blends decoded audio.
    let encode = transition_of(&profile).is_none().then_some(bitrate);
    let engine = match adverts {
        Some(adverts) if entry.track.live => services.engine.telling(adverts),
        _ => services.engine.clone(),
    };
    let small = match &processor {
        Some(_) => None,
        None => lighter(&source, bitrate),
    };
    let small = match small {
        Some(small) => {
            let options = OpenOptions {
                start,
                mode: Mode::Passthrough,
                processor: None,
                encode,
                cuts: cuts.clone(),
                live: track.live,
            };
            let opened = engine.prepare_holding(small, options, permit.clone()).await;
            opened
                .inspect_err(|error| tracing::debug!(%error, "the lighter rendition does not play"))
                .ok()
        }
        None => None,
    };
    let pipeline = match small {
        Some(pipeline) => Ok(pipeline),
        None => {
            let options = OpenOptions {
                start,
                mode: plan(&source, bitrate, processor.is_some()),
                processor,
                encode,
                cuts: cuts.clone(),
                live: track.live,
            };
            engine.prepare_holding(source, options, permit).await
        }
    };
    let pipeline = match pipeline {
        Ok(pipeline) => pipeline,
        Err(error) => {
            // The address may be a substitute's, which a retry would not name.
            services.resolver.invalidate_audio(&recording);
            let (kind, reason) = (failure_kind(&error), reasons::audio(&error));
            return Err(failed(kind, provider, reason.into(), error.to_string()));
        }
    };
    let open_ms = asked.elapsed().as_millis() - resolve_ms;
    tracing::info!(
        provider = provider.key(),
        resolve_ms,
        open_ms,
        "stream ready"
    );
    let millis = |ms: u128| Duration::from_millis(u64::try_from(ms).unwrap_or(u64::MAX));
    services.timings.record(Stage::Open, millis(open_ms));
    Ok(Loaded {
        named,
        recording,
        pipeline,
        filters: control,
        provider,
        station,
        bitrate,
        notices,
        substituted: resolution.substituted,
        admission,
        start,
        cuts,
        pending,
    })
}

struct Watch {
    events: mpsc::UnboundedReceiver<PipelineEvent>,
    inbox: mpsc::WeakUnboundedSender<Message>,
    session: SessionHandle,
    generation: u64,
    seekable: bool,
    length: Option<Duration>,
    origin: Origin,
    started: Arc<AtomicU64>,
    services: Arc<Services>,
    guild: u64,
}

/// What a pipeline plays, and from where on.
struct Origin {
    provider: ProviderId,
    recording: Arc<TrackInfo>,
    from: Duration,
    station: Option<listen_moe::Station>,
}

/// Each title of a station edits the panel, so of those that come faster than
/// this only the last is shown.
const TITLE_PAUSE: Duration = Duration::from_secs(10);

/// Reports what the pipeline does back to the session.
async fn watch(mut watch: Watch) {
    let generation = watch.generation;
    let mut title: Option<OnAir> = None;
    // What the stream itself says, which it does not repeat.
    let mut told = OnAir::default();
    let mut quiet_until = tokio::time::Instant::now();
    let station = watch.origin.station;
    let mut news = station.map(|station| watch.services.listen_moe.follow(station));
    loop {
        let event = tokio::select! {
            biased;
            event = watch.events.recv() => match event {
                Some(event) => event,
                None => break,
            },
            song = async {
                let Some(news) = &mut news else {
                    return std::future::pending().await;
                };
                if news.changed().await.is_err() {
                    return std::future::pending().await;
                }
                news.borrow_and_update().clone()
            } => {
                // These are minutes apart.
                quiet_until = tokio::time::Instant::now();
                title = Some(song.unwrap_or_else(|| told.clone()));
                continue;
            }
            () = tokio::time::sleep_until(quiet_until), if title.is_some() => {
                quiet_until = tokio::time::Instant::now() + TITLE_PAUSE;
                let song = title.take().unwrap_or_default();
                // A closed session has no panel.
                let _ = watch
                    .session
                    .post(move |state, _| state.on_title(generation, song))
                    .await;
                continue;
            }
        };
        // A closed session needs no further reports.
        let _ = match event {
            PipelineEvent::Reached => {
                if let Some(inbox) = watch.inbox.upgrade() {
                    // The worker is gone only when the session ended.
                    let _ = inbox.send(Message::Cue(generation));
                }
                continue;
            }
            PipelineEvent::Started => {
                if watch.started.swap(generation, Ordering::Relaxed) == generation {
                    continue;
                }
                tracing::info!(provider = watch.origin.provider.key(), "audio started");
                let (seekable, length) = (watch.seekable, watch.length);
                watch
                    .session
                    .post(move |state, _| {
                        state.on_length(generation, length);
                        state.on_started(generation, seekable);
                    })
                    .await
            }
            PipelineEvent::Title(newer) => {
                // The station itself knows better.
                told = newer.into();
                if news.as_ref().is_none_or(|news| news.borrow().is_none()) {
                    title = Some(told.clone());
                }
                continue;
            }
            PipelineEvent::Finished { position } => {
                let listened = GuildStats {
                    songs_played: 0,
                    listening_seconds: position.saturating_sub(watch.origin.from).as_secs(),
                };
                if let Err(error) = watch
                    .services
                    .store
                    .add_guild_stats(watch.guild, listened)
                    .await
                {
                    tracing::warn!(%error, "cannot record statistics");
                }
                watch
                    .session
                    .post(move |state, _| state.on_finished(generation))
                    .await
            }
            PipelineEvent::Failed { error, position } => {
                tracing::warn!(provider = watch.origin.provider.key(), %error, "playback failed");
                let kind = failure_kind(&error);
                let provider = watch.origin.provider;
                watch
                    .services
                    .resolver
                    .invalidate_audio(&watch.origin.recording);
                watch
                    .session
                    .post(move |state, _| {
                        let reason = reasons::audio(&error);
                        state.on_failed(generation, kind, Some(provider), position, reason);
                    })
                    .await
            }
        };
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod playing_from_tests {
    use super::*;

    #[test]
    fn accounts_in_a_guild_do_not_answer_for_each_other() {
        let from = PlayingFrom::default();
        from.set(1, 9, "a", ProviderId::Direct);
        from.set(2, 9, "a", ProviderId::SoundCloud);
        assert_eq!(from.of(1, 9, "a"), Some(ProviderId::Direct));
        assert_eq!(from.of(2, 9, "a"), Some(ProviderId::SoundCloud));
        from.set(1, 9, "b", ProviderId::Direct);
        assert_eq!(from.of(1, 9, "a"), None);
        from.forget(1, 9);
        assert_eq!(from.of(1, 9, "b"), None);
        assert_eq!(from.of(2, 9, "a"), Some(ProviderId::SoundCloud));
    }
}
