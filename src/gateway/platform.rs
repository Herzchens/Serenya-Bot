//! The serenity and songbird implementation of [`Platform`].

use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serenity::all::{Cache, ChannelId, GuildId, Http, ShardManager};
use serenity::async_trait;
use songbird::Songbird;
use songbird::driver::Scheduler;
use songbird::events::context_data::DisconnectReason;
use songbird::model::CloseCode;
use songbird::{Call, CoreEvent, Event, EventContext, EventHandler};
use std::sync::Weak;
use std::sync::atomic::{AtomicU64, Ordering};

use super::sweep::Sweep;
use super::{Fleet, notify};
use crate::app::{App, Cleaned, LivePanels, Memberships, Platform, Reach};
use crate::domain::perms::Presence;
use crate::logging::causes;
use crate::player::voice::SongbirdVoice;
use crate::player::{Announce, Voice};
use crate::session::quality::Sample;
use crate::ui::reply::Reply;

/// What exists only once the client has been built.
#[derive(Clone)]
pub struct Handles {
    pub http: Arc<Http>,
    pub cache: Arc<Cache>,
    pub shards: Arc<ShardManager>,
}

pub struct Discord {
    songbird: Arc<Songbird>,
    /// Replaced each time the gateway client is rebuilt.
    handles: RwLock<Option<Handles>>,
    app: OnceLock<Weak<App>>,
    fleet: Arc<Fleet>,
    /// Which of the accounts of the fleet this is.
    index: usize,
    /// Sends the packets of all calls.
    scheduler: Scheduler,
}

impl Discord {
    pub fn new(
        songbird: Arc<Songbird>,
        scheduler: Scheduler,
        fleet: Arc<Fleet>,
        index: usize,
    ) -> Self {
        Self {
            scheduler,
            songbird,
            index,
            fleet,
            handles: RwLock::default(),
            app: OnceLock::new(),
        }
    }

    /// Who hears about a voice connection that fails.
    pub fn report_to(&self, app: Weak<App>) {
        self.fleet.introduce(self.index, app.clone());
        let _ = self.app.set(app);
    }

    fn watch(&self, call: &mut Call, guild: u64) {
        let Some(app) = self.app.get() else {
            return;
        };
        // Joining again reuses the call; keep one listener of each.
        call.remove_all_global_events();
        let connections = Arc::new(AtomicU64::new(0));
        for event in [
            CoreEvent::DriverConnect,
            CoreEvent::DriverReconnect,
            CoreEvent::DriverDisconnect,
            CoreEvent::DriverHeartbeat,
            CoreEvent::DriverDelivery,
        ] {
            let watcher = VoiceWatch {
                app: app.clone(),
                guild,
                scheduler: self.scheduler.clone(),
                connections: connections.clone(),
            };
            call.add_global_event(Event::Core(event), watcher);
        }
    }

    pub fn attach(&self, handles: Handles) {
        *self.handles.write().unwrap_or_else(PoisonError::into_inner) = Some(handles);
    }

    fn handles(&self) -> Option<Handles> {
        self.handles
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

struct VoiceWatch {
    app: Weak<App>,
    guild: u64,
    scheduler: Scheduler,
    /// Voice servers reached since the bot joined.
    connections: Arc<AtomicU64>,
}

/// How long Discord may take to say where the bot is after ending its voice
/// connection, or to give it another one.
const TAKEN_OUT: Duration = Duration::from_secs(10);

#[async_trait]
impl EventHandler for VoiceWatch {
    async fn act(&self, context: &EventContext<'_>) -> Option<Event> {
        match context {
            // The first is also what a move brings.
            EventContext::DriverConnect(_) | EventContext::DriverReconnect(_) => {
                self.connections.fetch_add(1, Ordering::Relaxed);
                tracing::info!(guild_id = self.guild, "voice connected");
                if let Some(app) = self.app.upgrade() {
                    app.voice_restored(self.guild).await;
                }
            }
            EventContext::DriverHeartbeat(data) => {
                let late = self.scheduler.late_steps();
                let sample = Sample {
                    round_trip: data.round_trip,
                    woken_late: late.woken,
                    worked_late: late.worked,
                    gaps: 0,
                };
                if let Some(app) = self.app.upgrade() {
                    app.voice_heartbeat(self.guild, sample).await;
                }
            }
            EventContext::DriverDelivery(data) => {
                tracing::warn!(
                    guild_id = self.guild,
                    lost = data.lost,
                    repeating = data.repeating,
                    "the voice server missed packets"
                );
                if let Some(app) = self.app.upgrade() {
                    app.voice_loss(self.guild, data.lost).await;
                }
            }
            EventContext::DriverDisconnect(data) => {
                // No reason, or Discord saying the bot was taken out of the
                // channel, is not a failure; the voice state covers it.
                let expected = matches!(
                    data.reason,
                    None | Some(
                        DisconnectReason::Requested
                            | DisconnectReason::AttemptDiscarded
                            | DisconnectReason::WsClosed(Some(CloseCode::Disconnected))
                    )
                );
                if !expected {
                    tracing::warn!(guild_id = self.guild, reason = ?data.reason, "voice lost");
                    // Noted here, so that a connection that follows at once is
                    // not taken for the one that was lost. The repair takes a
                    // while and ends this connection, whose events wait for
                    // this handler.
                    if let Some(app) = self.app.upgrade()
                        && app.note_voice_lost(self.guild).await
                    {
                        let guild = self.guild;
                        tokio::spawn(async move { app.repair_voice(guild).await });
                    }
                } else if matches!(data.reason, Some(DisconnectReason::WsClosed(_))) {
                    // Whoever took the bot out ends the session through the
                    // voice state, and a move brings another connection. With
                    // neither, the session would sit in silence.
                    let (app, guild) = (self.app.clone(), self.guild);
                    let connections = self.connections.clone();
                    let before = connections.load(Ordering::Relaxed);
                    tokio::spawn(async move {
                        tokio::time::sleep(TAKEN_OUT).await;
                        if connections.load(Ordering::Relaxed) == before
                            && Arc::strong_count(&connections) > 1
                            && let Some(app) = app.upgrade()
                        {
                            tracing::warn!(guild_id = guild, "voice ended without a reason");
                            app.voice_lost(guild).await;
                        }
                    });
                }
            }
            _ => {}
        }
        None
    }
}

impl Platform for Discord {
    fn join(&self, guild: u64, channel: u64) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let (guild, channel) = (GuildId::new(guild), ChannelId::new(channel));
            let before = match self.songbird.get(guild) {
                Some(call) => call.lock().await.current_channel(),
                None => None,
            };
            match self.songbird.join(guild, channel).await {
                Ok(call) => {
                    let mut call = call.lock().await;
                    if let Err(error) = call.deafen(true).await {
                        tracing::warn!(error = causes(&error), "cannot deafen");
                    }
                    self.watch(&mut call, guild.get());
                    tracing::info!(guild_id = %guild, channel = %channel, "joined voice");
                    Ok(())
                }
                Err(error) => {
                    // An unanswered move leaves the bot where it plays.
                    if let Some(call) = self.songbird.get(guild)
                        && before.is_some_and(|c| c != channel.into())
                        && call.lock().await.current_channel() == before
                    {
                        return Err(crate::tr!("playback.move_unanswered"));
                    }
                    // A half-open call would block the next attempt.
                    if let Err(error) = self.songbird.remove(guild).await {
                        tracing::debug!(error = causes(&error), "nothing to clean up");
                    }
                    Err(error.to_string())
                }
            }
        })
    }

    fn is_voice_channel(&self, guild: u64, channel: u64) -> bool {
        let servers = &self.fleet.servers;
        let known = servers.read_server(self.index, guild, |server| {
            server.voice_channels().any(|(id, _)| id == channel)
        });
        known.unwrap_or(true)
    }

    fn standing(&self, guild: u64) -> Option<Option<u64>> {
        self.fleet.servers.standing(self.index, guild)
    }

    /// Unknown members count as people, so that playback is not held by mistake.
    fn listeners(&self, guild: u64, channel: u64) -> Presence {
        let Some(handles) = self.handles() else {
            return Presence::default();
        };
        let own = handles.cache.current_user().id;
        let people = self.fleet.servers.read_server(self.index, guild, |server| {
            let people = server.people_in(channel);
            people.filter(|user| *user != own.get()).collect()
        });
        people.map_or_else(Presence::default, Presence)
    }

    fn voice(&self, guild: u64) -> Arc<dyn Voice> {
        Arc::new(SongbirdVoice::new(
            self.songbird.clone(),
            GuildId::new(guild),
        ))
    }

    fn has_application(&self, guild: u64, application: u64) -> bool {
        self.fleet.has(guild, application)
    }

    fn all_accounts_busy(&self, guild: u64, channel: u64) -> bool {
        self.fleet.all_busy(guild, channel)
    }

    fn stand_in(&self, guild: u64, channel: u64) -> Option<Arc<App>> {
        self.fleet.stand_in(guild, channel)
    }

    fn application_id(&self) -> u64 {
        let id = self.handles().and_then(|h| h.http.application_id());
        id.map_or(0, |id| id.get())
    }

    fn reach(&self) -> Reach {
        self.fleet.reach()
    }

    fn joined(&self) -> BoxFuture<'_, Memberships> {
        Box::pin(self.fleet.joined())
    }

    fn invite(&self, account: usize, guild: u64) -> BoxFuture<'_, Result<Option<String>, String>> {
        Box::pin(self.fleet.invite(account, guild))
    }

    fn new_invite(
        &self,
        account: usize,
        guild: u64,
    ) -> BoxFuture<'_, Result<Option<String>, String>> {
        Box::pin(self.fleet.new_invite(account, guild))
    }

    fn account_name(&self) -> String {
        match self.handles() {
            Some(handles) => handles.cache.current_user().name.clone(),
            None => String::new(),
        }
    }

    fn account_picture(&self) -> Option<String> {
        Some(self.handles()?.cache.current_user().face())
    }

    fn announce(&self, _: u64, to: Arc<AtomicU64>) -> Announce {
        let http = self.handles().map(|h| h.http.clone());
        let app = self.app.get().cloned();
        Arc::new(move |card: Reply| {
            let Some(http) = http.clone() else {
                return;
            };
            let app = app.as_ref().and_then(Weak::upgrade);
            let channel = ChannelId::new(to.load(Ordering::Relaxed));
            crate::logging::spawn(notify(http, app, channel, card));
        })
    }

    fn latency(&self, _: u64) -> Option<Duration> {
        let shards = &self.handles()?.shards;
        let runners = shards.runners.try_lock().ok()?;
        runners.values().find_map(|runner| runner.latency)
    }

    fn cleanup(
        &self,
        _: u64,
        text_channel: u64,
        scan: usize,
        prefix: Option<String>,
        panels: Arc<LivePanels>,
    ) -> BoxFuture<'_, Result<Cleaned, String>> {
        Box::pin(async move {
            let Some(handles) = self.handles() else {
                return Err("not connected".into());
            };
            let own = handles.cache.current_user().id.get();
            // The other accounts of the fleet count as this bot.
            let mut bots = self.fleet.ids();
            bots.push(own);
            let sweep = Sweep {
                own,
                bots,
                prefix,
                panels,
            };
            let channel = ChannelId::new(text_channel);
            sweep.run(&handles.http, channel, scan).await
        })
    }
}
