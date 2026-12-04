//! Command handling, independent of Discord. The gateway layer supplies the
//! caller's identity and a [`Platform`], and renders the returned [`Reply`].

mod audio;
mod playback;
mod queue;
mod system;

use std::collections::HashMap;
use std::sync::{Arc, Mutex as SyncMutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use resonare::ProviderId;
use serenya_store::Config;
use tokio::sync::Mutex;

use crate::commands::invocation::Invocation;
use crate::domain::perms::{Actor, Presence};
use crate::player::{Announce, Player, Services, Voice};
use crate::session::actor::SessionHandle;
use crate::session::state::{SessionError, SessionSettings, SessionState};
use crate::ui::reply::Reply;

/// What the handlers need from the chat platform.
pub trait Platform: Send + Sync + 'static {
    fn join(&self, guild: u64, channel: u64) -> BoxFuture<'_, Result<(), String>>;
    /// Humans, never bots, in a voice channel.
    fn listeners(&self, guild: u64, channel: u64) -> Presence;
    fn voice(&self, guild: u64) -> Arc<dyn Voice>;
    fn announce(&self, guild: u64, text_channel: u64) -> Announce;
}

/// Who invoked a command and from where.
#[derive(Debug, Clone, Copy)]
pub struct Caller {
    pub user: u64,
    pub guild: u64,
    pub text_channel: u64,
    pub voice_channel: Option<u64>,
    pub guild_admin: bool,
}

/// A failure whose message is shown to the caller.
#[derive(Debug)]
pub(crate) struct Failed(String);

impl<E: std::fmt::Display> From<E> for Failed {
    fn from(error: E) -> Self {
        Self(error.to_string())
    }
}

pub(crate) type Outcome = Result<Reply, Failed>;

pub(crate) fn refuse<T>(message: impl Into<String>) -> Result<T, Failed> {
    Err(Failed(message.into()))
}

pub(crate) fn provider_id(name: &str) -> Result<ProviderId, Failed> {
    name.parse()
        .or_else(|()| refuse(format!("Unknown provider `{}`.", name.escape_default())))
}

pub struct App {
    pub(crate) config: Arc<Config>,
    pub(crate) services: Arc<Services>,
    pub(crate) platform: Arc<dyn Platform>,
    sessions: Mutex<HashMap<u64, SessionHandle>>,
    pub(crate) choices: SyncMutex<playback::Pending>,
}

impl App {
    pub fn new(config: Arc<Config>, services: Arc<Services>, platform: Arc<dyn Platform>) -> Self {
        Self {
            config,
            services,
            platform,
            sessions: Mutex::default(),
            choices: SyncMutex::default(),
        }
    }

    pub(crate) fn pending(&self) -> std::sync::MutexGuard<'_, playback::Pending> {
        self.choices.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The guild's session, if one exists.
    pub async fn session(&self, guild: u64) -> Option<SessionHandle> {
        let sessions = self.sessions.lock().await;
        sessions.get(&guild).filter(|s| !s.is_closed()).cloned()
    }

    pub(crate) async fn open_session(&self, caller: Caller) -> Result<SessionHandle, Failed> {
        let mut sessions = self.sessions.lock().await;
        if let Some(session) = sessions.get(&caller.guild)
            && !session.is_closed()
        {
            return Ok(session.clone());
        }
        let guild = self.services.store.guild_settings(caller.guild).await?;
        let limits = self.services.store.limits();
        let settings = SessionSettings {
            queue_limit: guild.effective_queue_limit(&limits) as usize,
            vote_percent: guild.vote_ratio_percent.unwrap_or(50),
            empty_hold: Duration::from_secs(guild.effective_empty_hold_seconds(&limits)),
            idle_timeout: Duration::from_secs(guild.effective_idle_timeout_seconds(&limits)),
        };
        let player = Player::spawn(
            self.services.clone(),
            self.platform.voice(caller.guild),
            caller.guild,
            self.platform.announce(caller.guild, caller.text_channel),
        );
        let autoplay = self.config.features.autoplay && guild.default_autoplay;
        let stay = guild.stay_247;
        let (session, _) = SessionHandle::spawn(settings, player, move |state| {
            state.autoplay = autoplay;
            state.stay_247 = stay;
        });
        sessions.insert(caller.guild, session.clone());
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
        let owner = self.config.bot.owner_id;
        let result = session
            .run(move |state, position| {
                let actor = actor_for(owner, caller, state);
                work(state, actor, position)
            })
            .await?;
        Ok(result?)
    }

    /// Runs one validated command.
    pub async fn dispatch(&self, caller: Caller, invocation: Invocation) -> Reply {
        match self.route(caller, &invocation).await {
            Ok(reply) => reply,
            Err(Failed(message)) => Reply::error(message),
        }
    }

    /// A button or menu on an earlier reply.
    pub async fn component(&self, caller: Caller, action: &str, values: &[String]) -> Reply {
        let result = match action.split_once(':') {
            Some(("pick", id)) => self.pick(caller, id, values).await,
            Some(("replace", effect)) => self.replace_filter(caller, effect).await,
            _ => refuse("That control is no longer available."),
        };
        result.unwrap_or_else(|Failed(message)| Reply::error(message))
    }

    async fn route(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        invocation.validate()?;
        let command = invocation.command.path;
        match command {
            "play" => self.play(caller, invocation).await,
            "steer" => self.steer(caller, invocation).await,
            "search" => self.search(caller, invocation).await,
            "pause" | "resume" | "stop" | "skip" | "previous" | "replay" => {
                self.transport(caller, invocation).await
            }
            "seek" | "fw" | "rw" => self.seek(caller, invocation).await,
            "nowplaying" => self.now_playing(caller).await,
            "join" => self.join(caller, invocation).await,
            "leave" => self.leave(caller).await,
            "247" => self.stay(caller, invocation).await,
            "queue" | "remove" | "move" | "swap" | "jump" | "clear" | "shuffle" | "loop"
            | "deduplicate" => self.queue(caller, invocation).await,
            "autoplay" => self.autoplay(caller, invocation).await,
            "sleep set" | "sleep cancel" => self.sleep(caller, invocation).await,
            "quality" => self.quality(caller, invocation).await,
            "filter reset" => self.reset_filters(caller, invocation).await,
            _ if command.starts_with("filter ") && command != "filter panel" => {
                self.filter(caller, invocation).await
            }
            "help" | "ping" | "about" | "invite" | "support" => {
                Ok(self.about(caller, invocation).await)
            }
            "provider list" | "provider status" | "provider info" => self.provider(invocation),
            _ => refuse(format!("`{command}` is not available yet.")),
        }
    }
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
mod tests;
