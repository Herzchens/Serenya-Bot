//! What LISTEN.moe plays. Its main streams do not name their songs, its own
//! gateway does. One connection serves every server that listens, and there is
//! none while nobody does.

use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::Url;
use serde::Deserialize;
use tokio::sync::watch;
use tokio::time::{Instant, sleep, sleep_until, timeout};
use tokio_tungstenite::tungstenite::{self, Message, protocol::WebSocketConfig};

use crate::session::state::OnAir;

const COVERS: &str = "https://cdn.listen.moe/covers/";
/// The gateway answers in a second. A song takes a few KiB.
const ANSWER: Duration = Duration::from_secs(15);
const LARGEST: usize = 1 << 20;
const RETRY: Duration = Duration::from_secs(5);
const LAST_RETRY: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Station {
    Jpop,
    Kpop,
}

type Board = watch::Sender<Option<OnAir>>;

pub struct ListenMoe {
    /// Where the streams are, and where the gateway is.
    host: String,
    gateway: String,
    boards: [Arc<Mutex<Weak<Board>>>; 2],
}

impl Default for ListenMoe {
    fn default() -> Self {
        Self::at("listen.moe", "wss://listen.moe")
    }
}

impl ListenMoe {
    pub fn at(host: &str, gateway: &str) -> Self {
        Self {
            host: host.to_owned(),
            gateway: gateway.to_owned(),
            boards: Default::default(),
        }
    }

    /// The station whose stream `url` is.
    pub fn station(&self, url: &str) -> Option<Station> {
        let url = Url::parse(url).ok()?;
        let kpop = url.path().starts_with("/kpop/");
        (url.authority() == self.host).then_some(if kpop { Station::Kpop } else { Station::Jpop })
    }

    /// What `station` plays, from now on. `None` while that is not known.
    pub fn follow(&self, station: Station) -> watch::Receiver<Option<OnAir>> {
        let (slot, path) = match station {
            Station::Jpop => (&self.boards[0], "/gateway_v2"),
            Station::Kpop => (&self.boards[1], "/kpop/gateway_v2"),
        };
        let mut open = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(board) = open.upgrade() {
            let mut news = board.subscribe();
            news.mark_changed();
            return news;
        }
        let (board, news) = watch::channel(None);
        let board = Arc::new(board);
        *open = Arc::downgrade(&board);
        let address = format!("{}{path}", self.gateway);
        crate::logging::spawn(keep(board, slot.clone(), address));
        news
    }
}

/// Keeps `board` up to date for as long as somebody reads it.
async fn keep(board: Arc<Board>, slot: Arc<Mutex<Weak<Board>>>, address: String) {
    let mut wait = RETRY;
    loop {
        tokio::select! {
            () = board.closed() => {
                let mut open = slot.lock().unwrap_or_else(PoisonError::into_inner);
                // Somebody may have come just now.
                if board.receiver_count() == 0 {
                    *open = Weak::new();
                    return;
                }
            }
            () = async {
                let begun = Instant::now();
                if let Err(error) = listen(&board, &address).await {
                    tracing::debug!(%error, "LISTEN.moe does not say what it plays");
                }
                // One that held for long is mostly there again at once.
                if begun.elapsed() > LAST_RETRY {
                    wait = RETRY;
                } else {
                    board.send_if_modified(|song| song.take().is_some());
                }
                sleep(wait).await;
                wait = (wait * 2).min(LAST_RETRY);
            } => {}
        }
    }
}

#[derive(Deserialize)]
struct Packet {
    op: u8,
    #[serde(default)]
    d: serde_json::Value,
}

#[derive(Deserialize)]
struct Song {
    title: Option<String>,
    #[serde(default)]
    artists: Vec<Named>,
    #[serde(default)]
    albums: Vec<Named>,
}

#[derive(Deserialize)]
struct Named {
    name: Option<String>,
    image: Option<String>,
}

/// Reads the gateway until it ends.
async fn listen(board: &Board, address: &str) -> Result<(), tungstenite::Error> {
    let late = || std::io::Error::from(std::io::ErrorKind::TimedOut);
    let config = WebSocketConfig::default()
        .max_message_size(Some(LARGEST))
        .read_buffer_size(4096);
    let connecting = tokio_tungstenite::connect_async_with_config(address, Some(config), true);
    let (mut socket, _) = timeout(ANSWER, connecting).await.map_err(|_| late())??;
    let mut every = Duration::from_secs(30);
    let mut beat = Instant::now() + every;
    let mut heard = Instant::now();
    loop {
        let message = tokio::select! {
            message = socket.next() => message,
            () = sleep_until(beat) => {
                // Every beat is answered.
                if heard.elapsed() > every * 2 + ANSWER {
                    return Err(late().into());
                }
                socket.send(Message::text(r#"{"op":9}"#)).await?;
                beat += every;
                continue;
            }
        };
        heard = Instant::now();
        let text = match message.transpose()? {
            Some(Message::Text(text)) => text,
            Some(Message::Close(_)) | None => return Ok(()),
            Some(_) => continue,
        };
        let Ok(Packet { op, mut d }) = serde_json::from_str(&text) else {
            continue;
        };
        match op {
            0 => {
                if let Some(ms) = d["heartbeat"].as_u64() {
                    every = Duration::from_millis(ms.clamp(1000, 120_000));
                    beat = heard + every;
                }
            }
            1 => {
                if let Ok(song) = serde_json::from_value::<Song>(d["song"].take()) {
                    board.send_replace(on_air(song));
                }
            }
            _ => {}
        }
    }
}

/// Named as other stations do it: the artists, then the title.
fn on_air(song: Song) -> Option<OnAir> {
    let title = song.title.filter(|title| !title.is_empty())?;
    let artists: Vec<_> = song.artists.into_iter().filter_map(|a| a.name).collect();
    let cover = song.albums.into_iter().find_map(|album| album.image);
    Some(OnAir {
        title: match artists.join(", ") {
            artists if artists.is_empty() => title,
            artists => format!("{artists} - {title}"),
        },
        cover: cover.and_then(|name| Some(Url::parse(COVERS).ok()?.join(&name).ok()?.into())),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const SONG: &str = r#"{"op":1,"t":"TRACK_UPDATE","d":{"song":{"id":1,"title":"Yuunagi",
        "artists":[{"name":"Yumi Hara","image":null},{"name":"Aimer"}],
        "albums":[{"name":"Y","image":null},{"name":"Z","image":"Live in 武道館.jpg"}]}}}"#;

    /// A gateway that names one song and then `stays` or hangs up, and how many
    /// connections are open.
    pub(crate) async fn gateway(stays: bool) -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("ws://{}", listener.local_addr().unwrap());
        let open = Arc::new(AtomicUsize::new(0));
        let count = open.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let count = count.clone();
                tokio::spawn(async move {
                    let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
                    count.fetch_add(1, Ordering::SeqCst);
                    for text in [r#"{"op":0,"d":{"heartbeat":1000}}"#, "what?", SONG] {
                        socket.send(Message::text(text)).await.unwrap();
                    }
                    if !stays {
                        sleep(Duration::from_millis(300)).await;
                        return;
                    }
                    while let Some(Ok(message)) = socket.next().await {
                        if message.is_text() {
                            assert_eq!(message.to_text().unwrap(), r#"{"op":9}"#);
                            socket.send(Message::text(r#"{"op":10}"#)).await.unwrap();
                        }
                    }
                    count.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        (address, open)
    }

    #[test]
    fn its_streams_are_told_from_others() {
        let moe = ListenMoe::default();
        let of = |url| moe.station(url);
        assert_eq!(of("https://listen.moe/stream"), Some(Station::Jpop));
        assert_eq!(of("https://listen.moe/opus"), Some(Station::Jpop));
        assert_eq!(of("https://listen.moe/kpop/fallback"), Some(Station::Kpop));
        assert_eq!(of("https://listen.moe.example.com/stream"), None);
        assert_eq!(of("https://example.com/listen.moe"), None);
    }

    #[tokio::test]
    async fn one_connection_serves_everybody_and_ends_with_the_last() {
        let (address, open) = gateway(true).await;
        let moe = ListenMoe::at("x", &address);
        let mut first = moe.follow(Station::Jpop);
        let song = first.wait_for(Option::is_some).await.unwrap().clone();
        let song = song.unwrap();
        assert_eq!(song.title, "Yumi Hara, Aimer - Yuunagi");
        assert_eq!(
            song.cover.as_deref(),
            Some("https://cdn.listen.moe/covers/Live%20in%20%E6%AD%A6%E9%81%93%E9%A4%A8.jpg")
        );

        // The next one learns at once what plays.
        let mut second = moe.follow(Station::Jpop);
        second.changed().await.unwrap();
        assert!(second.borrow_and_update().is_some());
        // A beat is due after a second.
        sleep(Duration::from_millis(1200)).await;
        assert_eq!(open.load(Ordering::SeqCst), 1);

        drop((first, second));
        for _ in 0..100 {
            if open.load(Ordering::SeqCst) == 0 {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(open.load(Ordering::SeqCst), 0);
        let mut again = moe.follow(Station::Jpop);
        again.wait_for(Option::is_some).await.unwrap();
    }
}
