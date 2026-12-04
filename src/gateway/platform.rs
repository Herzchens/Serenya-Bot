//! The serenity and songbird implementation of [`Platform`].

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serenity::all::{
    Cache, ChannelId, CreateAllowedMentions, CreateMessage, GetMessages, GuildId, Http,
    ShardManager,
};
use songbird::Songbird;

use crate::app::Platform;
use crate::domain::perms::Presence;
use crate::player::voice::SongbirdVoice;
use crate::player::{Announce, Voice};

/// What exists only once the client has been built.
pub struct Handles {
    pub http: Arc<Http>,
    pub cache: Arc<Cache>,
    pub shards: Arc<ShardManager>,
}

pub struct Discord {
    songbird: Arc<Songbird>,
    handles: OnceLock<Handles>,
}

impl Discord {
    pub fn new(songbird: Arc<Songbird>) -> Self {
        Self {
            songbird,
            handles: OnceLock::new(),
        }
    }

    pub fn attach(&self, handles: Handles) {
        // Attached once, right after the client is built.
        let _ = self.handles.set(handles);
    }
}

impl Platform for Discord {
    fn join(&self, guild: u64, channel: u64) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let (guild, channel) = (GuildId::new(guild), ChannelId::new(channel));
            match self.songbird.join(guild, channel).await {
                Ok(call) => {
                    if let Err(error) = call.lock().await.deafen(true).await {
                        tracing::warn!(%error, "cannot deafen");
                    }
                    Ok(())
                }
                Err(error) => {
                    // A half-open call would block the next attempt.
                    if let Err(error) = self.songbird.remove(guild).await {
                        tracing::debug!(%error, "nothing to clean up");
                    }
                    Err(error.to_string())
                }
            }
        })
    }

    /// Unknown members count as people, so that playback is not held by mistake.
    fn listeners(&self, guild: u64, channel: u64) -> Presence {
        let Some(handles) = self.handles.get() else {
            return Presence::default();
        };
        let own = handles.cache.current_user().id;
        let Some(guild) = handles.cache.guild(GuildId::new(guild)) else {
            return Presence::default();
        };
        Presence(
            guild
                .voice_states
                .values()
                .filter(|state| state.channel_id.map(ChannelId::get) == Some(channel))
                .filter(|state| state.user_id != own)
                .filter(|state| {
                    let member = state
                        .member
                        .as_ref()
                        .or_else(|| guild.members.get(&state.user_id));
                    !member.is_some_and(|m| m.user.bot)
                })
                .map(|state| state.user_id.get())
                .collect(),
        )
    }

    fn voice(&self, guild: u64) -> Arc<dyn Voice> {
        Arc::new(SongbirdVoice::new(
            self.songbird.clone(),
            GuildId::new(guild),
        ))
    }

    fn announce(&self, _: u64, text_channel: u64) -> Announce {
        let http = self.handles.get().map(|h| h.http.clone());
        Arc::new(move |text: String| {
            let Some(http) = http.clone() else {
                return;
            };
            tokio::spawn(async move {
                let message = CreateMessage::new()
                    .content(crate::ui::reply::truncate(&text, 2_000))
                    .allowed_mentions(CreateAllowedMentions::new());
                if let Err(error) = ChannelId::new(text_channel)
                    .send_message(&http, message)
                    .await
                {
                    tracing::warn!(%error, "cannot post a notice");
                }
            });
        })
    }

    fn latency(&self, _: u64) -> Option<Duration> {
        let shards = &self.handles.get()?.shards;
        let runners = shards.runners.try_lock().ok()?;
        runners.values().find_map(|runner| runner.latency)
    }

    fn cleanup(
        &self,
        _: u64,
        text_channel: u64,
        amount: usize,
    ) -> BoxFuture<'_, Result<usize, String>> {
        Box::pin(async move {
            let Some(handles) = self.handles.get() else {
                return Err("not connected".into());
            };
            let own = handles.cache.current_user().id;
            let channel = ChannelId::new(text_channel);
            let recent = channel
                .messages(&handles.http, GetMessages::new().limit(100))
                .await
                .map_err(|e| e.to_string())?;
            let mut removed = 0;
            for message in recent.iter().filter(|m| m.author.id == own).take(amount) {
                channel
                    .delete_message(&handles.http, message.id)
                    .await
                    .map_err(|e| format!("{e} (after {removed})"))?;
                removed += 1;
            }
            Ok(removed)
        })
    }
}
