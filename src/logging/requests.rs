//! The request log: one line per song a user asked for, to its own webhook.
//! Queuing never waits for Discord; when the buffer is full a line is dropped
//! and counted.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use reqwest::Url;
use resonare::ProviderId;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::webhook::post_webhook_payload;

const CAPACITY: usize = 256;
const FLUSH_INTERVAL: Duration = Duration::from_secs(2);
/// A repeated delivery of one request arrives well within this.
const REPEAT_WINDOW: Duration = Duration::from_secs(5);
const REMEMBERED: usize = 64;
/// Discord's message limit.
const MESSAGE: usize = 2000;
const LONGEST_LINK: usize = 512;
/// Discord's message flag for one without a push or desktop notification.
pub(super) const SUPPRESS_NOTIFICATIONS: u64 = 1 << 12;

static DROPPED: AtomicU64 = AtomicU64::new(0);

pub fn dropped_requests() -> u64 {
    DROPPED.load(Ordering::Relaxed)
}

/// The link as it may be shown to others, or `None` when it may not be. Catalog
/// links are public pages; a direct link is whatever the user pasted, so one
/// with a query or credentials, which may be a signature, is left out. So are
/// links that are the only key to what they open: files on Google Drive, and
/// private SoundCloud tracks and sets, which end in a secret.
pub fn public_link(provider: ProviderId, link: &str) -> Option<String> {
    let mut url = Url::parse(link).ok()?;
    let web = matches!(url.scheme(), "http" | "https") && url.host_str().is_some();
    let credentials = !url.username().is_empty() || url.password().is_some();
    let key = match provider {
        ProviderId::Direct => url.query().is_some(),
        ProviderId::GoogleDrive => true,
        ProviderId::SoundCloud => {
            let mut rest = url.path_segments().into_iter().flatten().skip(2);
            rest.any(|segment| segment.starts_with("s-"))
        }
        _ => false,
    };
    if !web || credentials || key {
        return None;
    }
    url.set_fragment(None);
    let url = String::from(url);
    (url.len() <= LONGEST_LINK).then_some(url)
}

#[derive(Debug, Clone)]
struct Request {
    user: u64,
    link: String,
}

#[derive(Clone)]
pub struct RequestLog {
    sender: mpsc::Sender<Request>,
    recent: Arc<Mutex<VecDeque<(Instant, u64, String)>>>,
}

impl RequestLog {
    pub fn new(webhook: String, client: reqwest::Client) -> Self {
        let (sender, receiver) = mpsc::channel(CAPACITY);
        tokio::spawn(deliver(receiver, webhook, client));
        Self {
            sender,
            recent: Arc::default(),
        }
    }

    pub fn record(&self, user: u64, link: String) {
        {
            let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            recent.retain(|(at, ..)| now.duration_since(*at) < REPEAT_WINDOW);
            if recent.iter().any(|(_, u, l)| *u == user && *l == link) {
                return;
            }
            if recent.len() == REMEMBERED {
                recent.pop_front();
            }
            recent.push_back((now, user, link.clone()));
        }
        if self.sender.try_send(Request { user, link }).is_err() {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Joins lines into messages. They show who asked, and notify nobody.
fn messages(requests: &[Request]) -> Vec<serde_json::Value> {
    let mut messages = Vec::new();
    let mut content = String::new();
    let mut finish = |content: &mut String| {
        if !content.is_empty() {
            messages.push(serde_json::json!({
                "content": std::mem::take(content),
                "allowed_mentions": { "parse": [], "replied_user": false },
                "flags": SUPPRESS_NOTIFICATIONS,
            }));
        }
    };
    for request in requests {
        let line = format!("<@{}> {}\n", request.user, request.link);
        if content.len() + line.len() > MESSAGE {
            finish(&mut content);
        }
        content.push_str(&line);
    }
    finish(&mut content);
    messages
}

async fn deliver(mut receiver: mpsc::Receiver<Request>, webhook: String, client: reqwest::Client) {
    let mut batch = Vec::new();
    // Ends once every sender is gone, after what was queued has been sent.
    while let Some(first) = receiver.recv().await {
        batch.push(first);
        tokio::time::sleep(FLUSH_INTERVAL).await;
        while let Ok(next) = receiver.try_recv() {
            batch.push(next);
        }
        for message in messages(&batch) {
            if let Err(error) = post_webhook_payload(&client, &webhook, &message).await {
                // The webhook URL is a secret and transport errors quote it.
                tracing::warn!(
                    error = %super::redact_secrets(&error),
                    "cannot deliver the request log"
                );
            }
        }
        batch.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_links_are_shown() {
        let youtube = "https://www.youtube.com/watch?v=abc#t=1";
        assert_eq!(
            public_link(ProviderId::YouTube, youtube).as_deref(),
            Some("https://www.youtube.com/watch?v=abc")
        );
        for hidden in [
            "https://cdn.example/a.mp3?token=hunter2",
            "https://user:hunter2@example.com/a.mp3",
            "file:///etc/passwd",
            "not a link",
        ] {
            assert_eq!(public_link(ProviderId::Direct, hidden), None, "{hidden}");
        }
        assert!(public_link(ProviderId::Direct, "https://example.com/a.mp3").is_some());
        // Whoever has one of these can open what its owner never published.
        for (provider, shared) in [
            (
                ProviderId::GoogleDrive,
                "https://drive.google.com/file/d/abc/view?resourcekey=0-abc",
            ),
            (
                ProviderId::GoogleDrive,
                "https://drive.google.com/file/d/abc/view",
            ),
            (
                ProviderId::SoundCloud,
                "https://soundcloud.com/a/b/s-Secret",
            ),
            (
                ProviderId::SoundCloud,
                "https://soundcloud.com/a/sets/b/s-Secret",
            ),
        ] {
            assert_eq!(public_link(provider, shared), None, "{shared}");
        }
        assert!(public_link(ProviderId::SoundCloud, "https://soundcloud.com/a/s-b").is_some());
    }

    #[test]
    fn names_are_shown_without_a_ping_and_messages_stay_in_bounds() {
        let requests: Vec<Request> = (0..100)
            .map(|n| Request {
                user: 7 + n % 2,
                link: format!("https://example.com/@everyone/{n:040}"),
            })
            .collect();
        let sent = messages(&requests);
        assert!(sent.len() > 1);
        for message in &sent {
            assert!(message["content"].as_str().unwrap().len() <= MESSAGE);
            assert!(message["content"].as_str().unwrap().contains("<@7> "));
            let nobody = serde_json::json!({"parse": [], "replied_user": false});
            assert_eq!(message["allowed_mentions"], nobody);
            assert_eq!(message["flags"], 4096);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn repeats_are_logged_once_and_a_full_buffer_never_blocks() {
        let (sender, mut receiver) = mpsc::channel(1);
        let log = RequestLog {
            sender,
            recent: Arc::default(),
        };
        let before = dropped_requests();
        log.record(7, "a".into());
        log.record(7, "a".into());
        log.record(7, "b".into());
        assert_eq!(receiver.try_recv().unwrap().link, "a");
        assert!(receiver.try_recv().is_err());
        assert_eq!(dropped_requests(), before + 1);
        tokio::time::advance(REPEAT_WINDOW).await;
        log.record(7, "a".into());
        assert_eq!(receiver.try_recv().unwrap().link, "a");
    }
}
