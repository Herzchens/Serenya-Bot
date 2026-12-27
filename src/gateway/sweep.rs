//! Deletes what the bot and the people who used it left in a channel.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{StreamExt as _, stream};
use serenity::all::{ChannelId, GetMessages, Http, MessageId};
use serenity::http::StatusCode;
use tokio::sync::mpsc;

use super::addressed;
use crate::app::{Cleaned, LivePanels};
use crate::commands::registry::{Word, prefix_words};
use crate::logging::causes;

/// What a cleanup takes and what it leaves.
pub(super) struct Sweep {
    pub own: u64,
    /// Every account of the fleet, `own` among them.
    pub bots: Vec<u64>,
    pub prefix: Option<String>,
    pub panels: Arc<LivePanels>,
}

/// A message to delete, with who wrote it.
type Doomed = (MessageId, u64);

impl Sweep {
    /// Reads and deletes side by side: Discord limits the two separately, and
    /// each page can only be asked for once the one before it is there.
    pub async fn run(
        &self,
        http: &Http,
        channel: ChannelId,
        scan: usize,
    ) -> Result<Cleaned, String> {
        let words = prefix_words()?;
        let (found, waiting) = mpsc::unbounded_channel();
        let (read, deleted) = tokio::join!(
            self.read(http, channel, scan, &words, found),
            self.delete(http, channel, waiting),
        );
        let (removed, kept) = deleted?;
        let (scanned, stopped) = read.map_err(|e| format!("{e} (after {removed})"))?;
        Ok(Cleaned {
            scanned,
            removed,
            stopped,
            kept,
        })
    }

    /// Passes on what to delete among the newest `scan` messages. Tells how
    /// many it read, and whether it stopped where they get too old.
    async fn read(
        &self,
        http: &Http,
        channel: ChannelId,
        scan: usize,
        words: &HashMap<&'static str, Word>,
        found: mpsc::UnboundedSender<Doomed>,
    ) -> Result<(usize, bool), String> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let oldest = i64::try_from(now).unwrap_or(i64::MAX) - BULK_AGE_SECONDS;
        let mut scanned = 0;
        let mut before = None;
        while scanned < scan {
            let page = (scan - scanned).min(PAGE);
            let mut request = GetMessages::new().limit(u8::try_from(page).unwrap_or(1));
            if let Some(id) = before {
                request = request.before(id);
            }
            let messages = lasting(|| channel.messages(http, request))
                .await
                .map_err(|e| e.to_string())?;
            let Some(last) = messages.last() else {
                break;
            };
            before = Some(last.id);
            for message in &messages {
                // All that follow are older still.
                if message.timestamp.unix_timestamp() <= oldest {
                    return Ok((scanned, true));
                }
                scanned += 1;
                let author = Author {
                    id: message.author.id.get(),
                    bot: message.author.bot,
                };
                let prefix = self.prefix.as_deref();
                if removable(&self.bots, author, &message.content, prefix, words)
                    && found.send((message.id, author.id)).is_err()
                {
                    // Deleting has failed, and says why.
                    return Ok((scanned, false));
                }
            }
        }
        Ok((scanned, false))
    }

    /// Deletes what arrives, a hundred at a time where that is allowed. Tells
    /// how many are gone and how many it had to leave.
    async fn delete(
        &self,
        http: &Http,
        channel: ChannelId,
        mut waiting: mpsc::UnboundedReceiver<Doomed>,
    ) -> Result<(usize, usize), String> {
        let (mut removed, mut kept) = (0, 0);
        let mut may_bulk = true;
        let mut batch: Vec<Doomed> = Vec::with_capacity(PAGE);
        loop {
            let room = PAGE - batch.len();
            let more = waiting.recv_many(&mut batch, room).await;
            if more > 0 && batch.len() < PAGE {
                continue;
            }
            if batch.is_empty() {
                return Ok((removed, kept));
            }
            // Looked up last: a new track moves the panel to a new message.
            batch.retain(|(id, _)| !self.panels.contains(id.get()));
            if may_bulk && batch.len() > 1 {
                let ids: Vec<MessageId> = batch.iter().map(|(id, _)| *id).collect();
                match lasting(|| channel.delete_messages(http, &ids)).await {
                    Ok(()) => {
                        removed += ids.len();
                        batch.clear();
                        continue;
                    }
                    Err(e) if status(&e) == Some(StatusCode::FORBIDDEN) => may_bulk = false,
                    Err(e) => return Err(format!("{e} (after {removed})")),
                }
            }
            // The bot may always delete its own, but only one by one. Without
            // the right to more, asking for those of others is no use.
            let (own, others): (Vec<_>, Vec<_>) =
                batch.drain(..).partition(|(_, by)| *by == self.own);
            let mut tried = own;
            if may_bulk {
                tried.extend(others);
            } else {
                kept += others.len();
            }
            let tried = tried.into_iter().map(|(id, by)| async move {
                let answer = lasting(|| channel.delete_message(http, id)).await;
                (by, answer)
            });
            let mut answers = stream::iter(tried).buffer_unordered(AT_ONCE);
            while let Some((by, answer)) = answers.next().await {
                match answer {
                    Ok(()) => removed += 1,
                    Err(e) => match status(&e) {
                        // Somebody was faster.
                        Some(StatusCode::NOT_FOUND) => {}
                        Some(StatusCode::FORBIDDEN) if by != self.own => kept += 1,
                        _ => return Err(format!("{e} (after {removed})")),
                    },
                }
            }
        }
    }
}

/// Asks again when the connection fails or Discord has trouble of its own.
/// Asking for the same twice does no harm here.
async fn lasting<T, F: Future<Output = serenity::Result<T>>>(
    ask: impl Fn() -> F,
) -> serenity::Result<T> {
    for wait in RETRIES {
        match ask().await {
            Err(e) if status(&e).is_none_or(|s| s.is_server_error()) => {
                tracing::info!(
                    error = causes(&e),
                    "a request of a cleanup failed; asking again"
                );
                tokio::time::sleep(wait).await;
            }
            answer => return answer,
        }
    }
    ask().await
}

/// What Discord refused a request with.
fn status(error: &serenity::Error) -> Option<StatusCode> {
    match error {
        serenity::Error::Http(error) => error.status_code(),
        _ => None,
    }
}

/// Discord's largest page of messages, and largest bulk delete.
const PAGE: usize = 100;
/// Bulk deletion refuses anything older than 14 days. An hour less, as some
/// time passes until it is asked.
const BULK_AGE_SECONDS: i64 = (14 * 24 - 1) * 60 * 60;
/// The pauses before a request that failed is made again.
const RETRIES: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];
/// Messages deleted one by one at the same time.
const AT_ONCE: usize = 5;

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
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use serde_json::{Value, json};

    use super::*;

    const DAY: i64 = 24 * 60 * 60;

    /// A channel as Discord shows it.
    struct Channel {
        /// Newest first: the message, who wrote it and how many days ago.
        messages: Vec<(u64, u64, i64)>,
        /// Whether the bot may delete what others wrote.
        manages: bool,
        /// How many answers get lost.
        lost: AtomicUsize,
        /// What was asked for: `read`, `bulk <ids>` or `one <id>`.
        asked: Mutex<Vec<String>>,
    }

    impl Channel {
        fn new(messages: Vec<(u64, u64, i64)>, manages: bool) -> (Http, Arc<Self>) {
            let asked = Mutex::default();
            let channel = Arc::new(Self {
                messages,
                manages,
                lost: AtomicUsize::new(0),
                asked,
            });
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let proxy = format!("http://{}", listener.local_addr().unwrap());
            let served = channel.clone();
            std::thread::spawn(move || {
                for socket in listener.incoming().flatten() {
                    let served = served.clone();
                    std::thread::spawn(move || served.serve(socket));
                }
            });
            resonare::net::ensure_crypto_provider();
            let http = serenity::all::HttpBuilder::new("t")
                .proxy(proxy)
                .ratelimiter_disabled(true)
                .build();
            (http, channel)
        }

        fn serve(&self, socket: std::net::TcpStream) {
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
            let lose = |n: usize| n.checked_sub(1);
            if self.lost.try_update(Relaxed, Relaxed, lose).is_ok() {
                return;
            }
            let (status, answer) = self.answer(head.lines().next().unwrap(), &body);
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }

        fn answer(&self, asked: &str, body: &[u8]) -> (&'static str, String) {
            let path = asked.split(' ').nth(1).unwrap();
            let refused = || {
                let why = json!({"code": 50013, "message": "Missing Permissions"});
                ("403 Forbidden", why.to_string())
            };
            if asked.starts_with("GET") {
                let number = |name: &str| -> Option<u64> {
                    let value = path.split(['?', '&']).find_map(|p| p.strip_prefix(name));
                    value.map(|v| v.parse().unwrap())
                };
                self.asked.lock().unwrap().push("read".into());
                // Discord takes its time.
                std::thread::sleep(Duration::from_millis(50));
                let before = number("before=").unwrap_or(u64::MAX);
                let most = number("limit=").unwrap() as usize;
                let page = self.messages.iter().filter(|m| m.0 < before).take(most);
                let page: Vec<Value> = page.map(|m| shown(*m)).collect();
                return ("200 OK", json!(page).to_string());
            }
            if asked.starts_with("POST") {
                let body: Value = serde_json::from_slice(body).unwrap();
                let ids = body["messages"].as_array().unwrap().iter();
                let ids: Vec<_> = ids.map(|id| id.as_str().unwrap()).collect();
                let asked = format!("bulk {}", ids.join(" "));
                self.asked.lock().unwrap().push(asked);
                return if self.manages {
                    ("204 No Content", String::new())
                } else {
                    refused()
                };
            }
            let id: u64 = path.rsplit('/').next().unwrap().parse().unwrap();
            self.asked.lock().unwrap().push(format!("one {id}"));
            let own = self.messages.iter().any(|m| m.0 == id && m.1 == 5);
            if own || self.manages {
                ("204 No Content", String::new())
            } else {
                refused()
            }
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    fn shown((id, author, days): (u64, u64, i64)) -> Value {
        let now = serenity::all::Timestamp::now().unix_timestamp();
        let sent = serenity::all::Timestamp::from_unix_timestamp(now - days * DAY).unwrap();
        json!({
            "id": id.to_string(), "channel_id": "9", "content": "",
            "author": {
                "id": author.to_string(), "username": "a", "discriminator": "0",
                "avatar": null, "bot": true,
            },
            "timestamp": sent.to_string(), "edited_timestamp": null, "tts": false,
            "mention_everyone": false, "mentions": [], "mention_roles": [],
            "attachments": [], "embeds": [], "pinned": false, "type": 0,
        })
    }

    /// 5 cleans up; 6 is another account of the fleet.
    fn sweep() -> Sweep {
        Sweep {
            own: 5,
            bots: vec![5, 6],
            prefix: None,
            panels: Arc::default(),
        }
    }

    async fn clean(http: &Http, scan: usize) -> Cleaned {
        let done = sweep().run(http, ChannelId::new(9), scan).await;
        done.unwrap()
    }

    #[tokio::test]
    async fn cleanup_leaves_the_panels_in_use() {
        let messages = [(16, 5), (15, 6), (14, 6), (13, 5), (12, 5)];
        let messages = messages.map(|(id, by)| (id, by, 0)).to_vec();
        let (http, channel) = Channel::new(messages, true);
        let sweep = sweep();
        let (_own, _sibling) = (sweep.panels.list(13), sweep.panels.list(15));
        drop(sweep.panels.list(12));
        let done = sweep.run(&http, ChannelId::new(9), 100).await.unwrap();
        assert!(channel.asked().contains(&"bulk 16 14 12".to_owned()));
        assert_eq!((done.scanned, done.removed), (5, 3));
    }

    /// Two thousand messages used to be read to the end before the first one
    /// was deleted.
    #[tokio::test]
    async fn cleanup_deletes_while_it_reads_on() {
        let messages = (0..1000).rev().map(|n| (1000 + n, 5, 0)).collect();
        let (http, channel) = Channel::new(messages, true);
        let done = clean(&http, 1000).await;
        assert_eq!((done.scanned, done.removed), (1000, 1000));
        let asked = channel.asked();
        let first = asked.iter().position(|a| a.starts_with("bulk")).unwrap();
        let last = asked.iter().rposition(|a| a == "read").unwrap();
        assert!(first < last, "it read everything first");
        assert_eq!(asked.iter().filter(|a| a.starts_with("bulk")).count(), 10);
    }

    #[tokio::test]
    async fn cleanup_reads_no_further_than_it_can_delete() {
        // From the 151st on they are too old.
        let messages = (0..1000)
            .map(|n| (5000 - n, 5, if n < 150 { 1 } else { 20 }))
            .collect();
        let (http, channel) = Channel::new(messages, true);
        let done = clean(&http, 1000).await;
        assert_eq!((done.scanned, done.removed), (150, 150));
        assert!(done.stopped);
        assert_eq!(channel.asked().iter().filter(|a| *a == "read").count(), 2);
    }

    /// Each message of another account used to cost a request that could only
    /// be refused.
    #[tokio::test]
    async fn without_the_right_to_more_only_its_own_are_asked_for() {
        let messages = (0..200).map(|n| (900 - n, 5 + n % 2, 0)).collect();
        let (http, channel) = Channel::new(messages, false);
        let done = clean(&http, 200).await;
        assert_eq!((done.removed, done.kept), (100, 100));
        let asked = channel.asked();
        assert_eq!(asked.iter().filter(|a| a.starts_with("bulk")).count(), 1);
        assert_eq!(asked.iter().filter(|a| a.starts_with("one")).count(), 100);
    }

    /// One lost answer used to end it, or to make it delete one by one.
    #[tokio::test]
    async fn a_cleanup_outlasts_a_connection_that_fails() {
        let messages = (0..150).map(|n| (900 - n, 5, 0)).collect();
        let (http, channel) = Channel::new(messages, true);
        channel.lost.store(2, Relaxed);
        let done = clean(&http, 150).await;
        assert_eq!((done.scanned, done.removed), (150, 150));
        assert!(!channel.asked().iter().any(|a| a.starts_with("one")));
    }

    #[tokio::test]
    async fn cleanup_checks_as_many_as_it_was_told() {
        let messages = (0..500).map(|n| (900 - n, 5, 0)).collect();
        let (http, _channel) = Channel::new(messages, true);
        let done = clean(&http, 130).await;
        assert_eq!((done.scanned, done.removed), (130, 130));
        assert!(!done.stopped);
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
