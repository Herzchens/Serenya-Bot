//! The serenity and songbird implementation of [`Platform`].

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::future::BoxFuture;
use serenity::all::{Cache, ChannelId, GetMessages, GuildId, Http, MessageId, ShardManager};
use serenity::async_trait;
use songbird::Songbird;
use songbird::events::context_data::DisconnectReason;
use songbird::model::CloseCode;
use songbird::{Call, CoreEvent, Event, EventContext, EventHandler};
use std::sync::Weak;

use super::render::Rendered;
use super::{Fleet, addressed};
use crate::app::{App, Cleaned, Platform};
use crate::commands::registry::{Word, prefix_words};
use crate::domain::perms::Presence;
use crate::player::voice::SongbirdVoice;
use crate::player::{Announce, Voice};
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
}

impl Discord {
    pub fn new(songbird: Arc<Songbird>, fleet: Arc<Fleet>) -> Self {
        Self {
            songbird,
            fleet,
            handles: RwLock::default(),
            app: OnceLock::new(),
        }
    }

    /// Who hears about a voice connection that fails.
    pub fn report_to(&self, app: Weak<App>) {
        let _ = self.app.set(app);
    }

    fn watch(&self, call: &mut Call, guild: u64) {
        let Some(app) = self.app.get() else {
            return;
        };
        // Joining again reuses the call; keep one listener of each.
        call.remove_all_global_events();
        for event in [CoreEvent::DriverReconnect, CoreEvent::DriverDisconnect] {
            let watcher = VoiceWatch {
                app: app.clone(),
                guild,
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
}

#[async_trait]
impl EventHandler for VoiceWatch {
    async fn act(&self, context: &EventContext<'_>) -> Option<Event> {
        match context {
            EventContext::DriverReconnect(_) => {
                tracing::info!(guild_id = self.guild, "voice connection restored");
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
                    if let Some(app) = self.app.upgrade() {
                        app.voice_lost(self.guild).await;
                    }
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
            match self.songbird.join(guild, channel).await {
                Ok(call) => {
                    let mut call = call.lock().await;
                    if let Err(error) = call.deafen(true).await {
                        tracing::warn!(%error, "cannot deafen");
                    }
                    self.watch(&mut call, guild.get());
                    tracing::info!(guild_id = %guild, channel = %channel, "joined voice");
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
        let Some(handles) = self.handles() else {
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

    fn all_accounts_busy(&self, guild: u64, channel: u64) -> bool {
        self.fleet.all_busy(guild, channel)
    }

    fn application_id(&self) -> u64 {
        let id = self.handles().and_then(|h| h.http.application_id());
        id.map_or(0, |id| id.get())
    }

    fn account_name(&self) -> String {
        match self.handles() {
            Some(handles) => handles.cache.current_user().name.clone(),
            None => String::new(),
        }
    }

    fn announce(&self, _: u64, text_channel: u64) -> Announce {
        let http = self.handles().map(|h| h.http.clone());
        Arc::new(move |card: Reply| {
            let Some(http) = http.clone() else {
                return;
            };
            crate::logging::spawn(async move {
                let card = Rendered::from(card);
                if let Err(error) = http
                    .send_message(ChannelId::new(text_channel), Vec::new(), &card.data(false))
                    .await
                {
                    tracing::warn!(%error, "cannot post a notice");
                }
            });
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
    ) -> BoxFuture<'_, Result<Cleaned, String>> {
        Box::pin(async move {
            let Some(handles) = self.handles() else {
                return Err("not connected".into());
            };
            let own = handles.cache.current_user().id.get();
            let words = prefix_words()?;
            // The other accounts of the fleet count as this bot.
            let mut bots = self.fleet.ids();
            bots.push(own);
            let channel = ChannelId::new(text_channel);
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let now = i64::try_from(now).unwrap_or(i64::MAX);

            let mut done = Cleaned::default();
            // With who wrote it.
            let mut doomed: Vec<(MessageId, u64)> = Vec::new();
            let mut before = None;
            while done.scanned < scan {
                let page = (scan - done.scanned).min(PAGE);
                let mut request = GetMessages::new().limit(u8::try_from(page).unwrap_or(1));
                if let Some(id) = before {
                    request = request.before(id);
                }
                let messages = channel
                    .messages(&handles.http, request)
                    .await
                    .map_err(|e| e.to_string())?;
                let Some(oldest) = messages.last() else {
                    break;
                };
                before = Some(oldest.id);
                done.scanned += messages.len();
                for message in &messages {
                    let author = Author {
                        id: message.author.id.get(),
                        bot: message.author.bot,
                    };
                    if !removable(&bots, author, &message.content, prefix.as_deref(), &words) {
                        continue;
                    }
                    if now - message.timestamp.unix_timestamp() >= BULK_AGE_SECONDS {
                        done.old += 1;
                    } else {
                        doomed.push((message.id, author.id));
                    }
                }
            }

            for chunk in doomed.chunks(PAGE) {
                let ids: Vec<MessageId> = chunk.iter().map(|(id, _)| *id).collect();
                if ids.len() > 1 && channel.delete_messages(&handles.http, &ids).await.is_ok() {
                    done.removed += ids.len();
                    continue;
                }
                // One by one: the bot may always delete its own.
                for (id, author) in chunk {
                    match channel.delete_message(&handles.http, *id).await {
                        Ok(()) => done.removed += 1,
                        Err(_) if *author != own => done.kept += 1,
                        Err(e) => return Err(format!("{e} (after {})", done.removed)),
                    }
                }
            }
            Ok(done)
        })
    }
}

/// Discord's largest page of messages, and largest bulk delete.
const PAGE: usize = 100;
/// Bulk deletion refuses anything older.
const BULK_AGE_SECONDS: i64 = 14 * 24 * 60 * 60;

#[derive(Debug, Clone, Copy)]
struct Author {
    id: u64,
    bot: bool,
}

/// Whether `cleanup` deletes a message: one of `bots` wrote it, or it is a
/// person using one. Chat that merely starts like a command stays.
fn removable(
    bots: &[u64],
    author: Author,
    content: &str,
    prefix: Option<&str>,
    words: &HashMap<&'static str, Word>,
) -> bool {
    if bots.contains(&author.id) {
        return true;
    }
    if author.bot {
        return false;
    }
    bots.iter()
        .find_map(|bot| addressed(content, *bot, prefix))
        .and_then(|text| text.split_whitespace().next())
        .is_some_and(|word| words.contains_key(word.to_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_takes_the_bots_messages_and_the_commands_that_used_it() {
        let words = prefix_words().unwrap();
        let person = Author { id: 7, bot: false };
        let takes = |content| removable(&[5, 6], person, content, Some("s."), &words);
        assert!(takes("<@6> skip"));
        let sibling = Author { id: 6, bot: true };
        assert!(removable(&[5, 6], sibling, "", None, &words));
        assert!(takes("s.play song"));
        assert!(takes("S.NP"));
        assert!(takes("<@5> skip"));
        assert!(takes("<@!5> queue"));
        assert!(!takes("s.o.s please help"));
        assert!(!takes("<@5> you are great"));
        assert!(!takes("!play song"));
        assert!(!takes("play song"));
        // Its own messages, whatever they say; other bots' never.
        let own = Author { id: 5, bot: true };
        assert!(removable(&[5], own, "", None, &words));
        let other = Author { id: 9, bot: true };
        assert!(!removable(&[5], other, "s.play", Some("s."), &words));
        // Without a prefix only mentions count.
        assert!(!removable(&[5], person, "s.play song", None, &words));
        assert!(removable(&[5], person, "<@5> play song", None, &words));
    }
}
