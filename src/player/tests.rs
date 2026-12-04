//! Real resolver, engine, store and session against a local HTTP server. Only
//! the voice connection is replaced.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use resonare::{MatchMode, ProviderId, Resonare, ResonareConfig, TrackInfo};
use serenya_audio::{Engine, EngineConfig};
use serenya_dsp::Budget;
use serenya_store::{Quality, Store, StoreLimits};
use songbird::input::{Input, LiveInput};

use super::{Player, Playing, Services, Voice};
use crate::domain::perms::{Actor, Presence};
use crate::domain::queue::NewEntry;
use crate::session::actor::SessionHandle;
use crate::session::state::{SessionSettings, Status};

const USER: u64 = 7;
const WAV: &[u8] = include_bytes!("../../crates/serenya-audio/tests/fixtures/tone.wav");

/// Serves `/<anything>.wav` with ranges; every other path is missing.
pub(crate) fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut request = [0; 4096];
                let read = socket.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).to_lowercase();
                let found = request
                    .split_whitespace()
                    .nth(1)
                    .is_some_and(|path| path.ends_with(".wav") && !path.contains("missing"));
                if !found {
                    let _ = socket.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    return;
                }
                let range = request.split("range: bytes=").nth(1).and_then(|r| {
                    let (from, to) = r.split_once("\r\n")?.0.split_once('-')?;
                    let last = WAV.len() - 1;
                    Some((
                        from.parse::<usize>().ok()?,
                        to.parse().unwrap_or(last).min(last),
                    ))
                });
                let (status, from, to) = match range {
                    Some((from, to)) if from <= to => ("206 Partial Content", from, to),
                    _ => ("200 OK", 0, WAV.len() - 1),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: audio/wav\r\nAccept-Ranges: bytes\r\n\
                     Content-Range: bytes {from}-{to}/{}\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n",
                    WAV.len(),
                    to - from + 1
                );
                let _ = socket.write_all(head.as_bytes());
                let _ = socket.write_all(&WAV[from..=to]);
            });
        }
    });
    format!("http://{address}")
}

#[derive(Default)]
pub(crate) struct Heard {
    /// Bytes consumed per played input.
    pub(crate) inputs: Vec<usize>,
    stops: usize,
}

/// Consumes each input as fast as it can, like a mixer would.
#[derive(Default)]
pub(crate) struct FakeVoice(pub(crate) Arc<Mutex<Heard>>);

struct Silent;

impl Playing for Silent {
    fn set_paused(&self, _: bool) {}
}

impl Voice for FakeVoice {
    fn play(&self, input: Input, _: bool, _: u32) -> BoxFuture<'_, Box<dyn Playing>> {
        let heard = self.0.clone();
        let index = {
            let mut heard = heard.lock().unwrap();
            heard.inputs.push(0);
            heard.inputs.len() - 1
        };
        let Input::Live(LiveInput::Raw(mut stream), _) = input else {
            panic!("raw input expected");
        };
        std::thread::spawn(move || {
            let mut buffer = [0u8; 7_680];
            while let Ok(read @ 1..) = stream.input.read(&mut buffer) {
                heard.lock().unwrap().inputs[index] += read;
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        Box::pin(async { Box::new(Silent) as Box<dyn Playing> })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        self.0.lock().unwrap().stops += 1;
        Box::pin(async {})
    }

    fn disconnect(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// The real services, limited to direct links and allowed to reach loopback.
pub(crate) async fn services() -> Arc<Services> {
    let resolver = Resonare::new(ResonareConfig {
        providers: vec![ProviderId::Direct],
        search_order: Vec::new(),
        audio_order: Vec::new(),
        allow_private_networks: true,
        ..ResonareConfig::default()
    })
    .unwrap();
    let engine = Engine::new(EngineConfig {
        allow_private_network: true,
        retry_backoff: Duration::from_millis(5),
        ..EngineConfig::default()
    })
    .unwrap();
    Arc::new(Services {
        resolver,
        engine,
        store: Store::open_in_memory(StoreLimits::default()).await.unwrap(),
        budget: Budget::new(1000),
        lyrics: None,
        default_quality: Quality::Quality,
        max_active_streams: 4,
        dsp: true,
        history: true,
    })
}

struct Rig {
    session: SessionHandle,
    services: Arc<Services>,
    heard: Arc<Mutex<Heard>>,
    notices: Arc<Mutex<Vec<String>>>,
    base: String,
}

impl Rig {
    async fn new() -> Self {
        let services = services().await;
        let voice = FakeVoice::default();
        let heard = voice.0.clone();
        let notices = Arc::new(Mutex::new(Vec::new()));
        let sink = notices.clone();
        let player = Player::spawn(
            services.clone(),
            Arc::new(voice),
            1,
            Arc::new(move |text| sink.lock().unwrap().push(text)),
        );
        let (session, _) = SessionHandle::spawn(SessionSettings::default(), player, |state| {
            state.on_connected(1);
            state.on_presence(Presence([USER].into()), Duration::ZERO);
        });
        Self {
            session,
            services,
            heard,
            notices,
            base: serve(),
        }
    }

    async fn play(&self, names: &[&str]) {
        let entries = names
            .iter()
            .map(|name| {
                let url = format!("{}/{name}.wav", self.base);
                let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, *name);
                NewEntry::by(USER, track, MatchMode::Exact)
            })
            .collect();
        let actor = Actor {
            user: USER,
            in_channel: true,
            ..Actor::default()
        };
        self.session
            .run(move |state, _| state.play(actor, entries))
            .await
            .unwrap()
            .unwrap();
    }

    /// Waits until the queue has drained and returns the played titles.
    async fn history_once_idle(&self) -> Vec<String> {
        tokio::time::timeout(Duration::from_secs(30), async {
            while self.session.run(|s, _| s.status()).await.unwrap() != Status::Idle {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the queue should drain");
        // Bookkeeping follows the state change.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let page = self.services.store.history_page(USER, 1, 10).await.unwrap();
        page.items.iter().map(|i| i.entry.title.clone()).collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_tracks_play_through_and_are_recorded() {
    let rig = Rig::new().await;
    rig.play(&["one", "two"]).await;
    let mut played = rig.history_once_idle().await;
    played.sort();
    assert_eq!(played, ["one", "two"]);
    let heard = rig.heard.lock().unwrap().inputs.clone();
    assert_eq!(heard.len(), 2);
    assert!(heard.iter().all(|&bytes| bytes > 48_000), "{heard:?}");
    assert_eq!(
        rig.services
            .store
            .guild_stats(1)
            .await
            .unwrap()
            .songs_played,
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broken_track_is_skipped_and_the_rest_still_plays() {
    let rig = Rig::new().await;
    rig.play(&["missing-1", "missing-2", "missing-3", "missing-4", "good"])
        .await;
    assert_eq!(rig.history_once_idle().await, ["good"]);
    let notices = rig.notices.lock().unwrap();
    for n in 1..=4 {
        let title = format!("missing-{n}");
        assert!(notices.iter().any(|x| x.contains(&title)), "{notices:?}");
    }
    assert_eq!(rig.heard.lock().unwrap().inputs.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filter_profile_is_applied_and_released() {
    let rig = Rig::new().await;
    rig.services
        .store
        .update_user_settings(USER, |s| {
            s.filter_profile = Some(r#"["bassboost"]"#.into());
        })
        .await
        .unwrap();
    rig.play(&["filtered"]).await;
    assert_eq!(rig.history_once_idle().await, ["filtered"]);
    assert!(rig.heard.lock().unwrap().inputs[0] > 48_000);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while rig.services.budget.used() != 0 || rig.services.engine.active_pipelines() != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "resources not released"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracks_are_announced_unless_the_server_turned_it_off() {
    for announce in [true, false] {
        let rig = Rig::new().await;
        rig.services
            .store
            .update_guild_settings(1, move |s| s.announce = announce)
            .await
            .unwrap();
        rig.play(&["anthem"]).await;
        let heard = rig.heard.clone();
        for _ in 0..200 {
            if heard.lock().unwrap().inputs.first().is_some_and(|n| *n > 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let notices = rig.notices.lock().unwrap().clone();
        let announced = notices
            .iter()
            .filter(|n| n.starts_with("Now playing") && n.contains("anthem"))
            .count();
        assert_eq!(announced, usize::from(announce), "{notices:?}");
    }
}
