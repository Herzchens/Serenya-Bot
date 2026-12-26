//! The serenity and songbird implementation of [`Platform`].

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::future::BoxFuture;
use serenity::all::{Cache, ChannelId, GetMessages, GuildId, Http, MessageId, ShardManager};
use serenity::async_trait;
use songbird::Songbird;
use songbird::driver::Scheduler;
use songbird::events::context_data::DisconnectReason;
use songbird::model::CloseCode;
use songbird::{Call, CoreEvent, Event, EventContext, EventHandler};
use std::sync::Weak;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Fleet, addressed, notify};
use crate::app::{App, Cleaned, LivePanels, Memberships, Platform, Reach};
use crate::commands::registry::{Word, prefix_words};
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

    fn announce(&self, _: u64, text_channel: u64) -> Announce {
        let http = self.handles().map(|h| h.http.clone());
        let app = self.app.get().cloned();
        Arc::new(move |card: Reply| {
            let Some(http) = http.clone() else {
                return;
            };
            let app = app.as_ref().and_then(Weak::upgrade);
            let channel = ChannelId::new(text_channel);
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

/// What a cleanup takes and what it leaves.
struct Sweep {
    own: u64,
    /// Every account of the fleet, `own` among them.
    bots: Vec<u64>,
    prefix: Option<String>,
    panels: Arc<LivePanels>,
}

impl Sweep {
    async fn run(&self, http: &Http, channel: ChannelId, scan: usize) -> Result<Cleaned, String> {
        let words = prefix_words()?;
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
                .messages(http, request)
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
                if !removable(
                    &self.bots,
                    author,
                    &message.content,
                    self.prefix.as_deref(),
                    &words,
                ) {
                    continue;
                }
                if now - message.timestamp.unix_timestamp() >= BULK_AGE_SECONDS {
                    done.old += 1;
                } else {
                    doomed.push((message.id, author.id));
                }
            }
        }

        // Looked up last: a new track moves the panel to a new message.
        doomed.retain(|(id, _)| !self.panels.contains(id.get()));
        for chunk in doomed.chunks(PAGE) {
            let ids: Vec<MessageId> = chunk.iter().map(|(id, _)| *id).collect();
            if ids.len() > 1 && channel.delete_messages(http, &ids).await.is_ok() {
                done.removed += ids.len();
                continue;
            }
            // One by one: the bot may always delete its own.
            for (id, author) in chunk {
                match channel.delete_message(http, *id).await {
                    Ok(()) => done.removed += 1,
                    Err(_) if *author != self.own => done.kept += 1,
                    Err(e) => return Err(format!("{e} (after {})", done.removed)),
                }
            }
        }
        Ok(done)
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
    use serde_json::{Value, json};

    use super::*;

    /// A channel with `messages`, newest first, as (id, author). Tells what it
    /// was asked to delete.
    fn channel(messages: &[(u64, u64)]) -> (Http, std::sync::mpsc::Receiver<Vec<String>>) {
        use std::io::{BufRead as _, BufReader, Read as _, Write as _};

        let now = serenity::all::Timestamp::now().to_string();
        let page: Vec<Value> = messages
            .iter()
            .map(|(id, author)| {
                json!({
                    "id": id.to_string(), "channel_id": "9", "content": "",
                    "author": {
                        "id": author.to_string(), "username": "a", "discriminator": "0",
                        "avatar": null, "bot": true,
                    },
                    "timestamp": now, "edited_timestamp": null, "tts": false,
                    "mention_everyone": false, "mentions": [], "mention_roles": [],
                    "attachments": [], "embeds": [], "pinned": false, "type": 0,
                })
            })
            .collect();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let (sent, seen) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let mut reader = BufReader::new(socket);
                let (mut head, mut length) = (String::new(), 0);
                while reader.read_line(&mut head).unwrap() > 2 {
                    let line = head.lines().last().unwrap().to_ascii_lowercase();
                    if let Some(value) = line.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let (status, answer) = if head.starts_with("GET") {
                    let first = !head.contains("before=");
                    let page = if first { json!(page) } else { json!([]) };
                    ("200 OK", page.to_string())
                } else {
                    let asked: Value = serde_json::from_slice(&body).unwrap();
                    let ids = asked["messages"].as_array().unwrap().iter();
                    let ids = ids.map(|id| id.as_str().unwrap().to_owned()).collect();
                    let _ = sent.send(ids);
                    ("204 No Content", String::new())
                };
                let _ = write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        resonare::net::ensure_crypto_provider();
        let http = serenity::all::HttpBuilder::new("t")
            .proxy(proxy)
            .ratelimiter_disabled(true)
            .build();
        (http, seen)
    }

    #[tokio::test]
    async fn cleanup_leaves_the_panels_in_use() {
        // 5 cleans up; 6 is another account of the fleet with a panel of its own.
        let (http, deleted) = channel(&[(16, 5), (15, 6), (14, 6), (13, 5), (12, 5)]);
        let panels = Arc::new(LivePanels::default());
        let (_own, _sibling) = (panels.list(13), panels.list(15));
        drop(panels.list(12));
        let sweep = Sweep {
            own: 5,
            bots: vec![5, 6],
            prefix: None,
            panels,
        };
        let done = sweep.run(&http, ChannelId::new(9), 100).await.unwrap();
        assert_eq!(deleted.recv().unwrap(), ["16", "14", "12"]);
        assert_eq!((done.scanned, done.removed), (5, 3));
    }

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
