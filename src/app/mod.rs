//! Command handling, independent of Discord. The gateway layer supplies the
//! caller's identity and a [`Platform`], and renders the returned [`Reply`].

mod admin;
mod audio;
mod benchmark;
mod controls;
mod feedback;
mod filter_panel;
mod info;
mod library;
mod panel;
pub use panel::{Listed, LivePanels, PLAYER_MENU, PanelMessage};
pub use servers::{Joined, Memberships};
pub use voice::return_waits;
mod playback;
mod queue;
mod queue_panel;
mod servers;
mod settings;
mod sung;
mod system;
mod voice;

use crate::domain::perms::Denied;
use crate::domain::queue::QueueError;
use crate::language;
use crate::logging::requests::{RequestLog, public_link};
use crate::tr;
use crate::ui::events::Event;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as SyncMutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use resonare::{ProviderId, TrackInfo};
use serenya_store::{Config, GuildSettings};
use tokio::sync::{Mutex, Notify};

use crate::commands::invocation::Invocation;
use crate::domain::perms::{Actor, Presence};
use crate::player::hints::Told;
use crate::player::{Announce, Player, Services, Voice};
use crate::session::actor::SessionHandle;
use crate::session::state::{SessionError, SessionSettings, SessionState};
use crate::ui::reply::{Reply, Row};
pub(crate) use playback::channel_id;

/// Names looked up at once, and how long a listing waits for them.
const NAME_LOOKUPS: usize = 5;
const NAME_TIMEOUT: Duration = Duration::from_secs(4);

/// What the handlers need from the chat platform.
pub trait Platform: Send + Sync + 'static {
    fn join(&self, guild: u64, channel: u64) -> BoxFuture<'_, Result<(), String>>;
    /// Whether `channel` can be joined for its kind; true if that is not known.
    fn is_voice_channel(&self, guild: u64, channel: u64) -> bool;
    /// The voice channel Discord has the bot in, or none; `None` if the server
    /// is not known at the moment.
    fn standing(&self, guild: u64) -> Option<Option<u64>>;
    /// Humans, never bots, in a voice channel.
    fn listeners(&self, guild: u64, channel: u64) -> Presence;
    fn voice(&self, guild: u64) -> Arc<dyn Voice>;
    fn announce(&self, guild: u64, text_channel: u64) -> Announce;
    /// Whether the host runs several accounts and none of them is in `channel`
    /// or free to join it.
    fn all_accounts_busy(&self, guild: u64, channel: u64) -> bool;
    /// Whether an account of this process that belongs to `application` is in
    /// the server.
    fn has_application(&self, guild: u64, application: u64) -> bool;
    /// Where the accounts of this process are.
    fn reach(&self) -> Reach;
    /// The servers the accounts of this process are in, asked anew.
    fn joined(&self) -> BoxFuture<'_, Memberships>;
    /// The code of an invite to the server that does not run out, if it has
    /// one. `account` is an account that may see them.
    fn invite(&self, account: usize, guild: u64) -> BoxFuture<'_, Result<Option<String>, String>>;
    /// Makes one; `None` if `account` may invite to no channel.
    fn new_invite(
        &self,
        account: usize,
        guild: u64,
    ) -> BoxFuture<'_, Result<Option<String>, String>>;
    /// The name Discord knows this account by.
    fn account_name(&self) -> String;
    /// Address of its profile picture.
    fn account_picture(&self) -> Option<String>;

    /// The Discord application this account belongs to, 0 before it connects.
    fn application_id(&self) -> u64;
    /// Gateway heartbeat latency, once one has been measured.
    fn latency(&self, guild: u64) -> Option<Duration>;
    /// Looks at the `scan` newest messages of a text channel and deletes this
    /// bot's messages and the ones that used it: commands addressed by mention
    /// or by `prefix`. The panels that are in use stay.
    fn cleanup(
        &self,
        guild: u64,
        text_channel: u64,
        scan: usize,
        prefix: Option<String>,
        panels: Arc<LivePanels>,
    ) -> BoxFuture<'_, Result<Cleaned, String>>;
}

/// Counts over every account of the process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Reach {
    /// Connected to Discord.
    pub accounts: usize,
    /// A server with two of the accounts counts twice.
    pub servers: usize,
    /// Accounts in a voice channel, playing or not.
    pub calls: usize,
}

/// What a cleanup did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cleaned {
    pub scanned: usize,
    pub removed: usize,
    /// Went no further because Discord only bulk deletes messages younger than
    /// 14 days.
    pub stopped: bool,
    /// Other people's messages left for want of the Manage Messages right.
    pub kept: usize,
}

/// Who invoked a command and from where.
#[derive(Debug, Clone, Copy)]
pub struct Caller {
    pub user: u64,
    pub guild: u64,
    pub text_channel: u64,
    pub voice_channel: Option<u64>,
    pub guild_admin: bool,
    /// Holds Manage Messages in the text channel, or more.
    pub moderator: bool,
}

/// A failure shown to the caller as one of the approved cards.
#[derive(Debug)]
pub(crate) struct Failed(String, Event, Vec<Row>);

impl<E: std::fmt::Display + 'static> From<E> for Failed {
    fn from(error: E) -> Self {
        let any: &dyn std::any::Any = &error;
        if let Some(cause) = any.downcast_ref::<resonare::Error>() {
            tracing::info!(%cause, "the resolver refused");
            let text = crate::ui::reasons::resolver(cause);
            return Self(text, Event::BadInput, Vec::new());
        }
        let session = any.downcast_ref::<SessionError>();
        let queue = any.downcast_ref::<QueueError>().or(match session {
            Some(SessionError::Queue(queue)) => Some(queue),
            _ => None,
        });
        let denied = any.downcast_ref::<Denied>().or(match session {
            Some(SessionError::Denied(denied)) => Some(denied),
            _ => None,
        });
        let (text, event) = match (queue, denied, session) {
            (Some(QueueError::Full(_)), ..) => (tr!("body.queue_full"), Event::QueueFull),
            (Some(QueueError::OutOfRange(_)), ..) => (error.to_string(), Event::BadPosition),
            (Some(QueueError::NothingPlaying), ..) | (.., Some(SessionError::NothingPlaying)) => {
                (tr!("body.nothing_playing"), Event::NothingPlaying)
            }
            (_, Some(Denied::NotInChannel), _) => (error.to_string(), Event::WrongVoice),
            (_, Some(Denied::OwnerOnlyMove), _) => (error.to_string(), Event::MoveDenied),
            (_, Some(_), _) => (error.to_string(), Event::NotAllowed),
            _ => (error.to_string(), Event::BadInput),
        };
        Self(text, event, Vec::new())
    }
}

impl Failed {
    fn reply(self) -> Reply {
        let card = self.1.card(self.0).private();
        self.2.into_iter().fold(card, Reply::row)
    }
}

pub(crate) type Outcome = Result<Reply, Failed>;

/// A command or button that ended in an error.
fn refused(caller: Caller, what: &str, why: &str) {
    tracing::info!(
        guild_id = caller.guild,
        command = what,
        why,
        "request refused"
    );
}

pub(crate) fn refuse<T>(message: impl Into<String>) -> Result<T, Failed> {
    Err(Failed(message.into(), Event::BadInput, Vec::new()))
}

pub(crate) fn warn<T>(event: Event, message: impl Into<String>) -> Result<T, Failed> {
    Err(Failed(message.into(), event, Vec::new()))
}

pub(crate) fn provider_id(name: &str) -> Result<ProviderId, Failed> {
    name.parse()
        .or_else(|()| refuse(tr!("app.unknown_provider", name = name.escape_default())))
}

pub struct App {
    /// Shared with the other accounts of the process, like the next two.
    config: Arc<RwLock<Arc<Config>>>,
    config_path: Option<PathBuf>,
    pub(crate) services: Arc<Services>,
    pub(crate) platform: Arc<dyn Platform>,
    sessions: Mutex<HashMap<u64, SessionHandle>>,
    choices: SyncMutex<playback::Pending>,
    batches: SyncMutex<feedback::Batches>,
    pub controls: controls::OpenControls,
    panels: SyncMutex<HashMap<u64, Arc<panel::Panel>>>,
    /// What is known of the lyrics to the song that plays, by server.
    sung: SyncMutex<HashMap<u64, sung::Known>>,
    /// Counts the redraws that were asked for, by server.
    redraws: [AtomicU64; 64],
    /// Whose language a panel is in instead of that of the requester, by
    /// server: the queue entry it was asked about, and who asked.
    askers: SyncMutex<HashMap<u64, (u64, u64)>>,
    reconnects: SyncMutex<HashMap<u64, Instant>>,
    /// Guilds whose connection `reconnect` is rebuilding right now, each with
    /// the signal that Discord has seen the old one end.
    rejoining: SyncMutex<HashMap<u64, Arc<Notify>>>,
    /// Guilds whose voice has to be joined again once the gateway is back.
    suspended: SyncMutex<Vec<u64>>,
    /// How many sessions Discord has given this account. It ends the voice of
    /// each when it forgets that session, half a minute later or so.
    gateway_sessions: AtomicU64,
    /// By server, the gateway session under which the bot joined voice.
    joined_under: SyncMutex<HashMap<u64, u64>>,
    /// Where requested songs are listed, if anywhere.
    requests: Option<RequestLog>,
    maintenance: Arc<AtomicBool>,
    started: Instant,
    /// Held while a benchmark samples, so that two do not disturb each other.
    benchmarking: Arc<Mutex<()>>,
}

impl App {
    /// `config_path` is the file `admin reload` reads again, if there is one.
    pub fn new(
        config: Arc<Config>,
        config_path: Option<PathBuf>,
        services: Arc<Services>,
        platform: Arc<dyn Platform>,
    ) -> Self {
        Self {
            config: Arc::new(RwLock::new(config)),
            config_path,
            services,
            platform,
            sessions: Mutex::default(),
            choices: SyncMutex::default(),
            batches: SyncMutex::default(),
            controls: controls::OpenControls::default(),
            panels: SyncMutex::default(),
            sung: SyncMutex::default(),
            redraws: [const { AtomicU64::new(0) }; 64],
            askers: SyncMutex::default(),
            reconnects: SyncMutex::default(),
            rejoining: SyncMutex::default(),
            suspended: SyncMutex::default(),
            gateway_sessions: AtomicU64::new(0),
            joined_under: SyncMutex::default(),
            requests: None,
            maintenance: Arc::default(),
            started: Instant::now(),
            benchmarking: Arc::default(),
        }
    }

    /// The same bot under another account: it has sessions and menus of its
    /// own, and shares the services, the configuration and maintenance mode.
    pub fn sibling(&self, platform: Arc<dyn Platform>) -> Self {
        Self {
            config: self.config.clone(),
            config_path: self.config_path.clone(),
            services: self.services.clone(),
            platform,
            sessions: Mutex::default(),
            choices: SyncMutex::default(),
            batches: SyncMutex::default(),
            controls: controls::OpenControls::default(),
            panels: SyncMutex::default(),
            sung: SyncMutex::default(),
            redraws: [const { AtomicU64::new(0) }; 64],
            askers: SyncMutex::default(),
            reconnects: SyncMutex::default(),
            rejoining: SyncMutex::default(),
            suspended: SyncMutex::default(),
            gateway_sessions: AtomicU64::new(0),
            joined_under: SyncMutex::default(),
            requests: None,
            maintenance: self.maintenance.clone(),
            started: self.started,
            benchmarking: self.benchmarking.clone(),
        }
    }

    pub fn with_requests(mut self, requests: Option<RequestLog>) -> Self {
        self.requests = requests;
        self
    }

    /// Lists a song or collection someone asked for, if its link is public.
    fn requested(&self, user: u64, provider: ProviderId, link: &str) {
        if let Some(log) = &self.requests
            && let Some(link) = public_link(provider, link)
        {
            log.record(user, link);
        }
    }

    /// The configuration in force; `admin reload` replaces it.
    pub(crate) fn config(&self) -> Arc<Config> {
        self.config
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Looks up what tracks known only by their link are called. Those that do
    /// not answer in time are left out.
    async fn describe(
        &self,
        unnamed: impl IntoIterator<Item = (ProviderId, String)>,
    ) -> Vec<TrackInfo> {
        let mut wanted: Vec<_> = unnamed.into_iter().collect();
        wanted.sort_unstable();
        wanted.dedup();
        let resolver = &self.services.resolver;
        let mut lookups = futures_util::stream::iter(wanted)
            .map(|(provider, id)| async move { resolver.track(provider, &id).await })
            .buffer_unordered(NAME_LOOKUPS);
        let mut found = Vec::new();
        // Failures leave the link, which still works.
        let all = tokio::time::timeout(NAME_TIMEOUT, async {
            while let Some(track) = lookups.next().await {
                match track {
                    Ok(track) => found.push(track),
                    Err(error) => tracing::debug!(%error, "cannot look up a name"),
                }
            }
        });
        if all.await.is_err() {
            tracing::debug!("some names did not arrive in time");
        }
        found
    }

    /// A provider's name, with the host's emoji for it if one is configured.
    fn source_tag(&self, provider: ProviderId) -> String {
        self.services
            .source_tag(self.platform.application_id(), provider)
    }

    fn source_label(&self, provider: ProviderId) -> String {
        self.services
            .source_label(self.platform.application_id(), provider)
    }

    /// The provider's emoji and a space, or nothing.
    fn source_icon(&self, provider: ProviderId) -> String {
        let label = self.source_label(provider);
        let icon = label.strip_suffix(provider.display_name());
        icon.unwrap_or_default().to_owned()
    }

    /// Uploads this account's missing emojis and notes which it owns.
    pub async fn provision_emojis(&self, http: &serenity::all::Http) {
        let application = self.platform.application_id();
        crate::emoji_sync::provision(http, application, &self.services).await;
    }

    fn replace_config(&self, config: Config) {
        publish_emojis(&self.services, &config);
        let told = &self.services.told;
        *told.write().unwrap_or_else(PoisonError::into_inner) = Told::from_config(&config);
        *self.config.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(config);
    }

    /// The text prefix in force for a guild.
    pub(crate) async fn prefix(&self, guild: u64) -> Result<String, serenya_store::Error> {
        let own = self.services.store.guild_settings(guild).await?.prefix;
        Ok(own.unwrap_or_else(|| self.config().bot.prefix.clone()))
    }

    fn is_owner(&self, user: u64) -> bool {
        // 0 is "no owner configured"; Discord never issues that id.
        user != 0 && user == self.config().bot.owner_id
    }

    fn pending(&self) -> MutexGuard<'_, playback::Pending> {
        self.choices.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn askers(&self) -> MutexGuard<'_, HashMap<u64, (u64, u64)>> {
        self.askers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn panels(&self) -> MutexGuard<'_, HashMap<u64, Arc<panel::Panel>>> {
        self.panels.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn batches(&self) -> MutexGuard<'_, feedback::Batches> {
        self.batches.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reconnects(&self) -> MutexGuard<'_, HashMap<u64, Instant>> {
        self.reconnects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn suspended(&self) -> MutexGuard<'_, Vec<u64>> {
        self.suspended
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn joined_under(&self) -> MutexGuard<'_, HashMap<u64, u64>> {
        self.joined_under
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn rejoining(&self) -> MutexGuard<'_, HashMap<u64, Arc<Notify>>> {
        self.rejoining
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    async fn sessions(&self) -> Vec<(u64, SessionHandle)> {
        let sessions = self.sessions.lock().await;
        sessions
            .iter()
            .filter(|(_, s)| !s.is_closed())
            .map(|(guild, s)| (*guild, s.clone()))
            .collect()
    }

    fn session_settings(&self, guild: &GuildSettings) -> SessionSettings {
        let limits = self.services.store.limits();
        SessionSettings {
            queue_limit: guild.effective_queue_limit(&limits) as usize,
            vote_percent: guild.vote_ratio_percent.unwrap_or(50),
            empty_hold: Duration::from_secs(guild.effective_empty_hold_seconds(&limits)),
            idle_timeout: Duration::from_secs(guild.effective_idle_timeout_seconds(&limits)),
        }
    }

    /// Server channel restrictions. Admins and the owner are exempt so that a
    /// bad setting can be undone.
    async fn allowed(&self, caller: Caller) -> Result<(), Failed> {
        if caller.guild_admin || self.is_owner(caller.user) {
            return Ok(());
        }
        let guild = self.services.store.guild_settings(caller.guild).await?;
        let channels = guild.allowed_text_channels;
        if channels.is_empty() || channels.contains(&caller.text_channel) {
            Ok(())
        } else {
            refuse(tr!("app.channel_denied"))
        }
    }

    /// While in maintenance nothing new is accepted from anyone but the owner.
    fn accepting(&self, caller: Caller) -> Result<(), Failed> {
        if self.maintenance.load(Ordering::Relaxed) && !self.is_owner(caller.user) {
            refuse(tr!("app.maintenance"))
        } else {
            Ok(())
        }
    }

    /// Discord accepts the commands: startup is over, and so is the use of
    /// the memory and code it took.
    pub fn mark_ready(&self) {
        self.services.timings.mark_ready();
        let capacity = self.config().limits.max_active_streams;
        if self.services.streams.available_permits() >= capacity {
            tokio::task::spawn_blocking(crate::memory::settle);
        }
    }

    /// The guild's session, if one exists.
    pub async fn session(&self, guild: u64) -> Option<SessionHandle> {
        let sessions = self.sessions.lock().await;
        sessions.get(&guild).filter(|s| !s.is_closed()).cloned()
    }

    pub(crate) async fn open_session(&self, caller: Caller) -> Result<SessionHandle, Failed> {
        self.open_session_for(caller.guild, caller.text_channel, Some(caller.user))
            .await
    }

    /// The session of a server, posting to `text_channel` if it is new.
    async fn open_session_for(
        &self,
        id: u64,
        text_channel: u64,
        user: Option<u64>,
    ) -> Result<SessionHandle, Failed> {
        if let Some(session) = self.session(id).await {
            return Ok(session);
        }
        // Read before the lock, which every server shares.
        let guild = self.services.store.guild_settings(id).await?;
        let settings = self.session_settings(&guild);
        let stay = self.stays_in(id).await?;
        // The one who starts the session decides, if they have a preference.
        let preference = match user {
            Some(user) => self.services.store.user_settings(user).await?.autoplay,
            None => None,
        };
        let mut sessions = self.sessions.lock().await;
        // Another command may have opened it meanwhile.
        if let Some(session) = sessions.get(&id)
            && !session.is_closed()
        {
            return Ok(session.clone());
        }
        let player = Player::spawn(
            self.services.clone(),
            self.platform.voice(id),
            id,
            self.platform.application_id(),
            self.platform.announce(id, text_channel),
        );
        let autoplay =
            self.config().features.autoplay && preference.unwrap_or(guild.default_autoplay);
        let (session, _) = SessionHandle::spawn(settings, player, move |state| {
            state.autoplay = autoplay;
            state.stay_247 = stay;
        });
        sessions.insert(id, session.clone());
        Ok(session)
    }

    /// Runs a session command with the caller's current facts. Without a
    /// session there is nothing to act on.
    pub(crate) async fn control<T: Send + 'static>(
        &self,
        caller: Caller,
        work: impl FnOnce(&mut SessionState, Actor, Duration) -> Result<T, SessionError>
        + Send
        + 'static,
    ) -> Result<T, Failed> {
        let Some(session) = self.session(caller.guild).await else {
            return Err(SessionError::NothingPlaying.into());
        };
        let owner = self.config().bot.owner_id;
        let result = session
            .run(move |state, position| {
                let actor = actor_for(owner, caller, state);
                work(state, actor, position)
            })
            .await?;
        Ok(result?)
    }

    /// Runs `work` with its messages in the language `user` chose.
    pub async fn answering<T>(&self, user: u64, work: impl Future<Output = T>) -> T {
        if language::spoken().is_some() {
            return work.await;
        }
        language::speaking(self.services.tongue_of(user).await, work).await
    }

    /// Runs one validated command.
    pub async fn dispatch(&self, caller: Caller, invocation: Invocation) -> Reply {
        self.answering(caller.user, self.run(caller, invocation))
            .await
    }

    async fn run(&self, caller: Caller, invocation: Invocation) -> Reply {
        let command = invocation.command.path;
        let reply = match self.route(caller, &invocation).await {
            Ok(reply) => reply,
            Err(failed) => {
                refused(caller, command, &failed.0);
                failed.reply()
            }
        };
        self.illustrate(Self::dress(command, reply))
    }

    /// A button or menu on an earlier reply.
    pub async fn component(
        self: &Arc<Self>,
        caller: Caller,
        action: &str,
        values: &[String],
    ) -> Reply {
        if action.starts_with(PLAYER_MENU) {
            self.menu_used(caller.guild);
        }
        self.answering(caller.user, self.used(caller, action, values))
            .await
    }

    async fn used(&self, caller: Caller, action: &str, values: &[String]) -> Reply {
        // A direct message is in no channel that a server could close.
        let allowed = match action.starts_with("dm:") {
            true => Ok(()),
            false => self.allowed(caller).await,
        };
        let result = match allowed {
            Ok(()) => match action.split_once(':') {
                Some(("pick", id)) => self.pick(caller, id, values).await,
                Some(("exact", item)) => {
                    let item = values.first().map_or(item, String::as_str);
                    self.play_exact(caller, item).await
                }
                None if action == "again" => self.play_again(caller, values).await,
                Some(("delete", id)) => self.confirm_delete(caller, id).await,
                Some(("found", rest)) => self.found_action(caller, rest).await,
                Some(("save", rest)) => self.save_found(caller, rest, values).await,
                Some(("control", name)) => self.press_control(caller, name).await,
                Some(("advanced", menu)) => self.advanced(caller, menu, values).await,
                Some(("modal", "tempo")) => self.tempo_typed(caller, values).await,
                Some(("modal", "volume")) => self.volume_typed(caller, values).await,
                Some(("modal", "seek")) => self.seek_to(caller, values).await,
                Some(("modal", rest)) if rest.starts_with("move:") => {
                    self.queue_move(caller, &rest[5..], values).await
                }
                Some(("replace", effect)) => self.replace_filter(caller, effect).await,
                Some(("filters", rest)) => self.filter_action(caller, rest, values).await,
                Some(("view", "queue")) => self.view_queue(caller).await,
                Some(("q", rest)) => self.queue_action(caller, rest, values).await,
                Some(("turn" | "dm", rest)) => self.turn_page(caller, rest).await,
                Some(("servers", rest)) => self.server_action(caller, rest).await,
                Some(("batch", rest)) => self.batch_action(caller, rest, values).await,
                _ => warn(Event::Expired, tr!("body.expired")),
            },
            Err(refused) => Err(refused),
        };
        let reply = result.unwrap_or_else(|failed| {
            refused(caller, action, &failed.0);
            failed.reply()
        });
        // A control button is its command; the others title themselves.
        let command = action.strip_prefix("control:").unwrap_or(action);
        self.illustrate(Self::dress(command, reply))
    }

    async fn route(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        invocation.validate()?;
        self.allowed(caller).await?;
        let command = invocation.command.path;
        let queues = matches!(
            command,
            "play"
                | "radio"
                | "steer"
                | "join"
                | "playlist play"
                | "favorite play"
                | "history replay"
        );
        if queues {
            self.accepting(caller)?;
        }
        match command {
            "play" => self.play(caller, invocation).await,
            "radio" => self.radio(caller, invocation).await,
            "steer" => self.steer(caller, invocation).await,
            "search" => self.search(caller, invocation).await,
            "pause" | "resume" | "stop" | "skip" | "previous" | "replay" => {
                self.transport(caller, invocation).await
            }
            "seek" | "fw" | "rw" => self.seek(caller, invocation).await,
            "nowplaying" => self.asked_playing(caller).await,
            "join" => self.join(caller, invocation).await,
            "leave" => self.leave(caller).await,
            "247" => self.stay(caller, invocation).await,
            "queue" | "remove" | "move" | "swap" | "jump" | "clear" | "shuffle" | "loop"
            | "deduplicate" => self.queue(caller, invocation).await,
            "autoplay" => self.autoplay(caller, invocation).await,
            "sleep set" | "sleep cancel" => self.sleep(caller, invocation).await,
            "volume" => self.volume(caller, invocation).await,
            "quality" => self.quality(caller, invocation).await,
            "reconnect" => self.reconnect(caller).await,
            "filter reset" => self.reset_filters(caller, invocation).await,
            "filter panel" => self.filter_panel(caller).await,
            "songinfo" => self.song_info(caller, invocation).await,
            "lyrics" => self.lyrics(caller, invocation).await,
            "settings user" => self.user_settings(caller, invocation).await,
            "settings guild" => self.guild_settings(caller, invocation).await,
            "settings reset" => self.reset_settings(caller, invocation).await,
            "help" | "about" | "invite" | "support" => Ok(self.about(caller, invocation).await),
            "ping" => Ok(self.ping(caller)),
            "stats" => self.stats(caller).await,
            "benchmark" => self.benchmark(caller, invocation).await,
            "cleanup" => self.cleanup(caller, invocation).await,
            "server list" => {
                let page = invocation.integer("page").unwrap_or(1).max(1);
                self.server_list(caller, page).await
            }
            "provider list" | "provider status" | "provider info" => self.provider(invocation),
            _ => match invocation.command.root() {
                "filter" => self.filter(caller, invocation).await,
                "playlist" => self.playlist(caller, invocation).await,
                "favorite" => self.favorite(caller, invocation).await,
                "history" => self.history(caller, invocation).await,
                "diagnostics" => self.diagnostics(caller, invocation).await,
                "admin" => self.admin(caller, invocation).await,
                _ => refuse(tr!("app.not_yet", command = command)),
            },
        }
    }
}

fn publish_emojis(services: &Services, config: &Config) {
    let mut emojis = services
        .emojis
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    emojis.clone_from(&config.application_emojis);
}

fn actor_for(owner: u64, caller: Caller, state: &SessionState) -> Actor {
    Actor {
        user: caller.user,
        bot_owner: caller.user == owner,
        guild_admin: caller.guild_admin,
        in_channel: caller.voice_channel.is_some() && caller.voice_channel == state.channel,
    }
}

#[cfg(test)]
pub(crate) mod tests;
