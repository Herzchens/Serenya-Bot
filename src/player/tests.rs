//! Real resolver, engine, store and session against a local HTTP server. Only
//! the voice connection is replaced.

mod segments;

use std::collections::HashSet;
use std::io::{Read, Write};
use std::ops::Range;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use resonare::{MatchMode, ProviderId, Resonare, ResonareConfig, TrackInfo};
use serenya_audio::{Engine, EngineConfig};
use serenya_dsp::Budget;
use serenya_store::{Quality, Store, StoreLimits};
use songbird::input::{Input, LiveInput, Parsed};

use super::autoplay::{another_lead, first_found, first_unheard};
use super::timings::Stage;
use super::{Player, Playing, Services, Voice};
use crate::domain::perms::{Actor, Presence};
use crate::domain::queue::{LoopMode, NewEntry};
use crate::session::actor::SessionHandle;
use crate::session::state::{SessionSettings, Status};

const USER: u64 = 7;
const WAV: &[u8] = include_bytes!("../../crates/serenya-audio/tests/fixtures/tone.wav");
const OPUS: &[u8] = include_bytes!("../../crates/serenya-audio/tests/fixtures/tone.opus");

/// Serves `/<anything>.wav` and `/<anything>.opus` with ranges; every other path is missing.
pub(crate) fn serve() -> String {
    let long = Arc::new(silence(14));
    let beats = Arc::new(drums(70));
    // From the 50th second on 3 dB less every second.
    let mut faded = drums(70);
    for (n, sample) in faded[44 + 50 * 16_000..]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .enumerate()
    {
        let gain = 10.0_f64.powf(-3.0 * n as f64 / 8_000.0 / 20.0);
        *sample = ((f64::from(i16::from_le_bytes(*sample)) * gain) as i16).to_le_bytes();
    }
    let faded = Arc::new(faded);
    let longer = Arc::new(drums(100));
    let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let long = long.clone();
            let (beats, faded, longer) = (beats.clone(), faded.clone(), longer.clone());
            let gone = gone.clone();
            std::thread::spawn(move || {
                let mut request = [0; 4096];
                let read = socket.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).to_lowercase();
                let found = request.split_whitespace().nth(1).is_some_and(|path| {
                    (path.ends_with(".wav") || path.ends_with(".opus")) && !path.contains("missing")
                });
                // `/withdraw` ends what `/fleeting` files were there for.
                gone.fetch_or(request.contains("/withdraw"), Ordering::Relaxed);
                let found =
                    found && !(request.contains("/fleeting") && gone.load(Ordering::Relaxed));
                let opus = request
                    .split_whitespace()
                    .nth(1)
                    .is_some_and(|path| path.ends_with(".opus"));
                if request.contains("get /page") {
                    let _ = socket.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 6\r\n\
                          Connection: close\r\n\r\n<html>",
                    );
                    return;
                }
                if !found {
                    let _ = socket.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    return;
                }
                let long_wanted = request
                    .split_whitespace()
                    .nth(1)
                    .is_some_and(|path| path.contains("long"));
                let beats_wanted = request
                    .split_whitespace()
                    .nth(1)
                    .is_some_and(|path| path.contains("beats"));
                // A source that takes a while, as a real provider does.
                if request.contains("/beats-two.wav") {
                    std::thread::sleep(Duration::from_secs(1));
                }
                let body: &[u8] = if request.contains("/empty") {
                    &silence(0)
                } else if opus {
                    OPUS
                } else if request.contains("/beats-faded") {
                    &faded
                } else if request.contains("/beats-long") {
                    &longer
                } else if beats_wanted {
                    &beats
                } else if long_wanted {
                    &long
                } else {
                    WAV
                };
                let range = request.split("range: bytes=").nth(1).and_then(|r| {
                    let (from, to) = r.split_once("\r\n")?.0.split_once('-')?;
                    let last = body.len() - 1;
                    Some((
                        from.parse::<usize>().ok()?,
                        to.parse().unwrap_or(last).min(last),
                    ))
                });
                let (status, from, to) = match range {
                    Some((from, to)) if from <= to => ("206 Partial Content", from, to),
                    _ => ("200 OK", 0, body.len() - 1),
                };
                let kind = if opus { "audio/opus" } else { "audio/wav" };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nAccept-Ranges: bytes\r\n\
                     Content-Range: bytes {from}-{to}/{}\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n",
                    body.len(),
                    to - from + 1
                );
                let _ = socket.write_all(head.as_bytes());
                let _ = socket.write_all(&body[from..=to]);
            });
        }
    });
    format!("http://{address}")
}

/// A mono 8 kHz WAV of the given length.
fn silence(seconds: u32) -> Vec<u8> {
    let (rate, data) = (8_000u32, seconds * 16_000);
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + data).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend([1, 0, 1, 0]);
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend([2, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend(data.to_le_bytes());
    wav.resize(wav.len() + data as usize, 0);
    wav
}

/// A decaying low thump twice a second, every fourth louder, on a level far too
/// low to hear that tells it from the silence of a pipeline that is behind.
fn drums(seconds: u32) -> Vec<u8> {
    let mut wav = silence(seconds);
    let samples = &mut wav[44..];
    for (n, bytes) in samples.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let (beat, into) = (n / 4_000, (n % 4_000) as f32 / 8_000.0);
        let level = if beat.is_multiple_of(4) {
            20_000.0
        } else {
            8_000.0
        };
        let tone = (into * 60.0 * std::f32::consts::TAU).sin();
        *bytes = ((level * tone * (-into * 25.0).exp()) as i16 + 1).to_le_bytes();
    }
    wav
}

#[derive(Default)]
pub(crate) struct Heard {
    /// Bytes consumed per played input.
    pub(crate) inputs: Vec<usize>,
    stops: usize,
    /// What was read of all inputs, where a test listens to it.
    sound: Option<Vec<u8>>,
    /// Bytes of an input that are consumed more slowly.
    unhurried: Option<Range<usize>>,
    /// Wait for a pipeline that is behind, and leave out the silence it gives
    /// meanwhile. The tracks must have none of their own.
    patient: bool,
    /// Consume one 20 ms frame every 20 ms, as a voice connection does.
    realtime: bool,
    frames: u64,
    /// Read a little of an input, then nothing for a while.
    pub(crate) stalled: bool,
    /// There is no voice connection to play on.
    no_call: bool,
    /// Whatever plays next panics.
    broken: bool,
    /// Frames that arrived more than a frame after they were due.
    late: u64,
    /// When a silence between others ended, and how many frames it had.
    gaps: Vec<(Instant, u64)>,
}

/// Consumes each input far faster than a mixer would, except where a test
/// needs the player to have its usual time to react.
#[derive(Default)]
pub(crate) struct FakeVoice(pub(crate) Arc<Mutex<Heard>>);

struct Silent;

impl Playing for Silent {
    fn set_paused(&self, _: bool) {}
}

impl Voice for FakeVoice {
    fn play(&self, input: Input, _: bool, _: u32) -> BoxFuture<'_, Option<Box<dyn Playing>>> {
        let heard = self.0.clone();
        let broken = std::mem::take(&mut heard.lock().unwrap().broken);
        assert!(!broken, "the voice connection is broken");
        if heard.lock().unwrap().no_call {
            return Box::pin(async { None });
        }
        let index = {
            let mut heard = heard.lock().unwrap();
            heard.inputs.push(0);
            heard.inputs.len() - 1
        };
        let input = match input {
            Input::Live(LiveInput::Parsed(parsed), _) if heard.lock().unwrap().realtime => {
                std::thread::spawn(move || play_packets(parsed, &heard, index));
                return Box::pin(async { Some(Box::new(Silent) as Box<dyn Playing>) });
            }
            input => input,
        };
        let mut stream: Box<dyn Read + Send> = match input {
            Input::Live(LiveInput::Raw(stream), _) => Box::new(stream.input),
            Input::Live(LiveInput::Parsed(parsed), _) => Box::new(Packets {
                parsed,
                pending: Vec::new(),
                cursor: 0,
            }),
            _ => panic!("a live input expected"),
        };
        std::thread::spawn(move || {
            let mut buffer = [0u8; 7_680];
            if heard.lock().unwrap().realtime {
                return consume_as_a_connection_would(&mut stream, &heard, index);
            }
            if heard.lock().unwrap().stalled {
                let _ = stream.read_exact(&mut buffer[..1_024]);
                std::thread::sleep(Duration::from_secs(10));
            }
            while let Ok(read @ 1..) = stream.read(&mut buffer) {
                let pause = {
                    let mut heard = heard.lock().unwrap();
                    if heard.patient && is_silence(&buffer[..read]) {
                        drop(heard);
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    heard.inputs[index] += read;
                    if let Some(sound) = &mut heard.sound {
                        sound.extend_from_slice(&buffer[..read]);
                    }
                    let at = heard.inputs[index];
                    let slow = heard.unhurried.as_ref().is_some_and(|r| r.contains(&at));
                    if slow { 15 } else { 1 }
                };
                std::thread::sleep(Duration::from_millis(pause));
            }
        });
        Box::pin(async { Some(Box::new(Silent) as Box<dyn Playing>) })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        self.0.lock().unwrap().stops += 1;
        Box::pin(async {})
    }

    fn disconnect(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Reads the packets of a parsed passthrough input as the DCA frames the
/// pipeline used to write, so that both paths are counted the same way.
struct Packets {
    parsed: Parsed,
    pending: Vec<u8>,
    cursor: usize,
}

impl Read for Packets {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cursor == self.pending.len() {
            let Ok(Some(packet)) = self.parsed.format.next_packet() else {
                return Ok(0);
            };
            self.pending.clear();
            let length = i16::try_from(packet.data.len()).expect("an Opus packet fits a DCA frame");
            self.pending.extend_from_slice(&length.to_le_bytes());
            self.pending.extend_from_slice(&packet.data);
            self.cursor = 0;
        }
        let n = buf.len().min(self.pending.len() - self.cursor);
        buf[..n].copy_from_slice(&self.pending[self.cursor..self.cursor + n]);
        self.cursor += n;
        Ok(n)
    }
}

/// Opus silence, without its length.
const NOTHING: &[u8] = &[0xf8, 0xff, 0xfe];

/// What a pipeline gives when it has nothing yet, decoded or encoded.
fn is_silence(read: &[u8]) -> bool {
    read.iter().all(|byte| *byte == 0) || read.get(2..) == Some(NOTHING)
}

const FRAME: Duration = Duration::from_millis(20);

/// One packet every 20 ms, as a connection sends what needs no mixing.
fn play_packets(mut parsed: Parsed, heard: &Mutex<Heard>, index: usize) {
    let mut due = Instant::now();
    let (mut heard_any, mut silent) = (false, 0);
    loop {
        let began = Instant::now();
        let Ok(Some(packet)) = parsed.format.next_packet() else {
            return;
        };
        let took = began.elapsed();
        let mut heard = heard.lock().unwrap();
        heard.inputs[index] += packet.data.len();
        heard.frames += 1;
        heard.late += u64::from(took > FRAME);
        if &*packet.data == NOTHING {
            silent += u64::from(heard_any);
        } else {
            heard_any = true;
            let gap = std::mem::take(&mut silent);
            if gap > 0 {
                heard.gaps.push((Instant::now(), gap));
            }
        }
        drop(heard);
        due += FRAME;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
    }
}

fn consume_as_a_connection_would(input: &mut impl Read, heard: &Mutex<Heard>, index: usize) {
    let mut buffer = [0u8; 7_680];
    // The first frame is the start-up delay, not a missed deadline.
    let mut due = None;
    while input.read_exact(&mut buffer).is_ok() {
        let now = Instant::now();
        let deadline = *due.get_or_insert(now);
        let mut heard = heard.lock().unwrap();
        heard.inputs[index] += buffer.len();
        heard.frames += 1;
        heard.late += u64::from(now > deadline + FRAME);
        drop(heard);
        due = Some(deadline + FRAME);
        std::thread::sleep((deadline + FRAME).saturating_duration_since(Instant::now()));
    }
}

/// The real services, limited to direct links and allowed to reach loopback.
pub(crate) async fn services() -> Arc<Services> {
    let mut config = ResonareConfig::default();
    config.providers = vec![ProviderId::Direct];
    config.search_order = Vec::new();
    config.audio_order = Vec::new();
    config.allow_private_networks = true;
    let resolver = Resonare::new(config).unwrap();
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
        streams: Arc::new(tokio::sync::Semaphore::new(4)),
        left: Default::default(),
        imports: tokio::sync::Semaphore::new(crate::player::MAX_IMPORTS),
        emojis: Default::default(),
        owned_emojis: Default::default(),
        dsp: true,
        history: true,
        segments: None,
        timings: Default::default(),
        playing_from: Default::default(),
        recovery: Default::default(),
        load: Default::default(),
        panels: Default::default(),
        told: Default::default(),
        hinted: Default::default(),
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
        Self::with(|_| ()).await
    }

    async fn with(change: impl FnOnce(&mut Services)) -> Self {
        let mut services = services().await;
        change(Arc::get_mut(&mut services).unwrap());
        let voice = FakeVoice::default();
        let heard = voice.0.clone();
        let notices = Arc::new(Mutex::new(Vec::new()));
        let sink = notices.clone();
        let player = Player::spawn(
            services.clone(),
            Arc::new(voice),
            1,
            0,
            Arc::new(move |card: crate::ui::reply::Reply| {
                let mut said = card.body;
                if let Some(footer) = card.footer {
                    said.push_str(&format!("\n{footer}"));
                }
                sink.lock().unwrap().push(said);
            }),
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

    /// A fresh player and session over other services.
    async fn replace(&mut self, services: Arc<Services>) {
        let voice = FakeVoice::default();
        self.heard = voice.0.clone();
        let player = Player::spawn(services.clone(), Arc::new(voice), 1, 0, Arc::new(|_| {}));
        let (session, _) = SessionHandle::spawn(SessionSettings::default(), player, |state| {
            state.on_connected(1);
            state.on_presence(Presence([USER].into()), Duration::ZERO);
        });
        self.session = session;
        self.services = services;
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
        let drained = tokio::time::timeout(Duration::from_secs(240), async {
            while self.session.run(|s, _| s.status()).await.unwrap() != Status::Idle {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        if drained.is_err() {
            // Tell a stuck player from a slow machine.
            let before = self.heard.lock().unwrap().inputs.clone();
            tokio::time::sleep(Duration::from_secs(1)).await;
            let after = self.heard.lock().unwrap().inputs.clone();
            let status = self.session.run(|s, _| s.status()).await.unwrap();
            let notices = self.notices.lock().unwrap().clone();
            panic!(
                "the queue should drain: {status:?}, bytes read {before:?} then {after:?}, {notices:?}"
            );
        }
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
async fn a_volume_is_heard_even_without_room_for_the_filters() {
    let mut services = services().await;
    Arc::get_mut(&mut services).unwrap().budget = Budget::new(0);
    services
        .store
        .update_user_settings(USER, |s| {
            s.filter_profile = Some(r#"["bassboost"]"#.into());
        })
        .await
        .unwrap();
    let url = format!("{}/long.wav", serve());
    let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "long");
    let request = start_request(track, MatchMode::Exact);
    for (volume, processed) in [(100, false), (50, true), (1000, true)] {
        let opened = super::open(
            &services,
            1,
            &request,
            &Default::default(),
            None,
            volume,
            None,
        )
        .await;
        let Ok(loaded) = opened else {
            panic!("the track should open");
        };
        assert_eq!(loaded.filters.is_some(), processed, "{volume}");
        assert_eq!(loaded.notices.len(), 1, "the filters are missed");
    }
}

/// Opus that is passed on as it is has to be decoded for that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_volume_set_while_a_song_plays_applies_to_it() {
    let rig = Rig::new().await;
    rig.heard.lock().unwrap().stalled = true;
    let url = format!("{}/long.opus", rig.base);
    let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "opus");
    let actor = Actor {
        user: USER,
        in_channel: true,
        ..Actor::default()
    };
    rig.session
        .run(move |state, _| state.play(actor, vec![NewEntry::by(USER, track, MatchMode::Exact)]))
        .await
        .unwrap()
        .unwrap();
    assert!(until_status(&rig, Status::Playing).await);
    let inputs = || rig.heard.lock().unwrap().inputs.len();
    let set = async |percent| {
        rig.session
            .run(move |state, _| state.set_volume(actor, percent))
            .await
            .unwrap()
            .unwrap();
    };
    set(100).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(inputs(), 1, "nothing changed");
    for percent in [1000, 30, 31, 32, 0, 100] {
        set(percent).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(inputs(), 1, "nobody waits until it is opened again");
    }
    assert!(until_status(&rig, Status::Playing).await);
}

/// The panel says that it is on, so somebody has to say that it is not heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filter_change_the_host_has_no_room_for_is_reported() {
    let rig = Rig::with(|services| services.budget = Budget::new(10)).await;
    let choose = async |filters: &'static str| {
        let settings = rig.services.store.update_user_settings(USER, move |s| {
            s.filter_profile = Some(filters.into());
        });
        settings.await.unwrap();
        rig.session
            .run(|state, _| state.filters_changed(USER))
            .await
            .unwrap();
    };
    choose(r#"["bassboost"]"#).await;
    rig.heard.lock().unwrap().stalled = true;
    rig.play(&["long"]).await;
    while rig.session.run(|s, _| s.status()).await.unwrap() != Status::Playing {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(rig.services.budget.used(), 2);
    let refused = || {
        let notices = rig.notices.lock().unwrap();
        let wanted = crate::tr!("notice.filters_failed");
        notices.iter().filter(|n| n.contains(&wanted)).count()
    };
    choose(r#"["trebleboost"]"#).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(refused(), 0, "there is room for that");
    rig.heard.lock().unwrap().stalled = false;
    choose(r#"["16d"]"#).await;
    // The listener reads on ten seconds after it began.
    let told = tokio::time::timeout(Duration::from_secs(30), async {
        while refused() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    assert!(told.await.is_ok(), "nobody was told");
    assert_eq!(refused(), 1);
    assert!(rig.services.budget.used() <= 10);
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
            .filter(|n| n.contains("Now playing") && n.contains("anthem"))
            .count();
        assert_eq!(announced, usize::from(announce), "{notices:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_third_song_comes_with_a_hint_unless_the_server_turned_them_off() {
    for hints in [true, false] {
        let rig = Rig::new().await;
        let settings = rig
            .services
            .store
            .update_guild_settings(1, move |s| s.hints = hints);
        settings.await.unwrap();
        let names = ["one", "two", "three", "four"];
        rig.play(&names).await;
        rig.history_once_idle().await;
        let notices = rig.notices.lock().unwrap().clone();
        let hinted: Vec<_> = notices.iter().filter(|n| n.contains("💡")).collect();
        assert_eq!(hinted.len(), usize::from(hints), "{notices:?}");
        assert!(hinted.iter().all(|n| n.contains("three")), "{notices:?}");
    }
}

/// It used to be announced once, however often it was played.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_song_that_repeats_is_announced_each_time_in_the_language_of_its_requester() {
    let rig = Rig::new().await;
    rig.services
        .store
        .update_user_settings(USER, |s| s.display_language = Some("vi".into()))
        .await
        .unwrap();
    rig.session
        .run(|state, _| state.queue.loop_mode = LoopMode::Track)
        .await
        .unwrap();
    rig.play(&["anthem"]).await;
    let post = crate::language::named("vi");
    let words = post.render("notice.now_playing", &[]);
    let words = words.split("{tag}").last().unwrap();
    let words = words.split("{track}").next().unwrap().trim();
    let announced = || {
        let notices = rig.notices.lock().unwrap();
        notices.iter().filter(|n| n.contains(words)).count()
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while announced() < 3 {
        assert!(Instant::now() < deadline, "{:?}", rig.notices.lock());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // One play is one post, however often it is opened.
    let plays = rig.session.run(|state, _| state.play_number()).await;
    assert!(announced() as u64 <= plays.unwrap());
}

/// What the session says by itself is for who was heard last.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_end_of_the_queue_is_told_in_the_language_of_the_last_requester() {
    let rig = Rig::new().await;
    rig.services
        .store
        .update_user_settings(USER, |s| s.display_language = Some("vi".into()))
        .await
        .unwrap();
    rig.play(&["anthem"]).await;
    rig.history_once_idle().await;
    let ended = crate::language::named("vi").render("notice.queue_ended", &[]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !rig.notices.lock().unwrap().contains(&ended) {
        assert!(Instant::now() < deadline, "{:?}", rig.notices.lock());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[test]
fn a_matched_recording_is_part_of_the_now_playing_post() {
    let track = TrackInfo::new(ProviderId::Deezer, "1", "anthem", "https://example.org/1");
    let matched = super::now_playing("tag", &track, Some("Deezer"));
    assert!(matched.starts_with("tag Now playing"), "{matched}");
    assert!(matched.contains("matched recording"), "{matched}");
    assert!(matched.contains("Deezer"), "{matched}");
    assert!(!super::now_playing("tag", &track, None).contains("matched"));
}

async fn crossfade_for(rig: &Rig, user: u64) {
    transition_for(rig, user, r#"["crossfade"]"#).await;
}

async fn transition_for(rig: &Rig, user: u64, profile: &'static str) {
    rig.services
        .store
        .update_user_settings(user, move |s| {
            s.filter_profile = Some(profile.into());
        })
        .await
        .unwrap();
}

/// Bytes of one second of what the voice connection reads.
const SECOND_BYTES: usize = 48_000 * 2 * 4;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shared_transition_blends_one_track_into_the_next() {
    let rig = Rig::new().await;
    crossfade_for(&rig, USER).await;
    // The next track is opened right away and the first one lasts 14 s: slow a
    // part of it down to give that time on a busy machine.
    rig.heard.lock().unwrap().unhurried = Some(SECOND_BYTES..5 * SECOND_BYTES);
    rig.play(&["long-one", "long-two"]).await;
    let mut played = rig.history_once_idle().await;
    played.sort();
    assert_eq!(played, ["long-one", "long-two"]);
    let heard = rig.heard.lock().unwrap().inputs.clone();
    // One voice input carried both, five seconds shorter than their sum.
    assert_eq!(heard.len(), 1, "{heard:?}");
    let seconds = heard[0] as f64 / SECOND_BYTES as f64;
    assert!((22.0..24.5).contains(&seconds), "{seconds}");
    let stats = rig.services.store.guild_stats(1).await.unwrap();
    assert_eq!(stats.songs_played, 2);
}

/// What plays without a transition is encoded ahead and cannot be blended, so
/// turning one on has to open the track again, where it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_transition_turned_on_mid_track_reopens_it_to_blend() {
    let rig = Rig::new().await;
    transition_for(&rig, USER, r#"["mono"]"#).await;
    rig.play(&["long-one", "long-two"]).await;
    let started = std::time::Instant::now();
    while rig
        .heard
        .lock()
        .unwrap()
        .inputs
        .first()
        .is_none_or(|read| *read == 0)
    {
        assert!(started.elapsed() < Duration::from_secs(20), "nothing plays");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    crossfade_for(&rig, USER).await;
    rig.session
        .run(|state, _| state.filters_changed(USER))
        .await
        .unwrap();
    let mut played = rig.history_once_idle().await;
    played.sort();
    assert_eq!(played, ["long-one", "long-two"]);
    // The first track encoded, then decoded and with the second one in it.
    let heard = rig.heard.lock().unwrap().inputs.clone();
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert!(heard[0] < SECOND_BYTES, "{heard:?}");
    // More than either of them alone.
    assert!(heard[1] > 18 * SECOND_BYTES, "{heard:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_transition_needs_both_owners_to_have_it() {
    const OTHER: u64 = 8;
    let rig = Rig::new().await;
    crossfade_for(&rig, USER).await;
    rig.play(&["long-one"]).await;
    let track = format!("{}/long-two.wav", rig.base);
    let track = TrackInfo::new(ProviderId::Direct, track.clone(), track, "long-two");
    let actor = Actor {
        user: USER,
        in_channel: true,
        ..Actor::default()
    };
    rig.session
        .run(move |state, _| state.play(actor, vec![NewEntry::by(OTHER, track, MatchMode::Exact)]))
        .await
        .unwrap()
        .unwrap();
    rig.history_once_idle().await;
    assert_eq!(rig.heard.lock().unwrap().inputs.len(), 2);
}

/// Two seventy second tracks at 120 BPM: the second comes in on a downbeat of
/// the first, sixteen beats before its end.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn smart_mix_overlaps_two_tracks_with_a_beat() {
    let rig = Rig::new().await;
    transition_for(&rig, USER, r#"["smart-mix"]"#).await;
    // The next track is opened and analysed from 8 s of the first one on, and
    // the mix lined up from 48 s: slow that stretch down to give both time.
    rig.heard.lock().unwrap().unhurried = Some(36 * SECOND_BYTES..52 * SECOND_BYTES);
    rig.heard.lock().unwrap().patient = true;
    rig.play(&["beats-one", "beats-two"]).await;
    let mut played = rig.history_once_idle().await;
    played.sort();
    assert_eq!(played, ["beats-one", "beats-two"]);
    let heard = rig.heard.lock().unwrap().inputs.clone();
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert_eq!(rig.services.budget.used(), 0);
}

/// Regression: the overlap was at the end of the file, where nothing was left
/// of a track that fades out for the next one to be mixed with.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn smart_mix_comes_before_a_fade_out() {
    let rig = Rig::new().await;
    transition_for(&rig, USER, r#"["smart-mix"]"#).await;
    // As above: opened from 8 s on, lined up from 32 s, mixed from 50 s. Both
    // need time, and opening waits a second for its source.
    rig.heard.lock().unwrap().unhurried = Some(20 * SECOND_BYTES..44 * SECOND_BYTES);
    rig.heard.lock().unwrap().patient = true;
    rig.play(&["beats-faded", "beats-two"]).await;
    let mut played = rig.history_once_idle().await;
    played.sort();
    assert_eq!(played, ["beats-faded", "beats-two"]);
    let heard = rig.heard.lock().unwrap().inputs.clone();
    assert_eq!(heard.len(), 1, "{heard:?}");
    // The music is over after about 55 s, in the middle of the overlap, and
    // the file after 70.
    let seconds = heard[0] as f64 / SECOND_BYTES as f64;
    assert!((110.0..121.0).contains(&seconds), "{seconds}");
}

/// When each beat of [`drums`] is heard, in seconds.
fn beats_in(sound: &[u8]) -> Vec<f64> {
    const WINDOW: usize = 240;
    let samples: Vec<f32> = sound
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let levels: Vec<f32> = samples
        .chunks(2 * WINDOW)
        .map(|w| w.iter().map(|s| s * s).sum::<f32>() / w.len() as f32)
        .collect();
    let mut beats: Vec<f64> = Vec::new();
    for n in 4..levels.len() {
        let before = levels[n - 4..n].iter().sum::<f32>() / 4.0;
        let at = (n * WINDOW) as f64 / 48_000.0;
        let new = beats.last().is_none_or(|last| at - last > 0.06);
        if levels[n] > 2.0e-4 && levels[n] > 6.0 * before && new {
            beats.push(at);
        }
    }
    beats
}

/// Smart Mix and a changed speed excluded each other. The beats are timed as
/// they are heard, and the overlap placed in a track that passes faster or
/// more slowly than that. `beats` are heard of both; `slow` are the seconds in
/// which the mix is prepared.
async fn mixes_in_time(profile: &'static str, speed: f64, beats: f64, slow: Range<usize>) {
    let rig = Rig::new().await;
    transition_for(&rig, USER, profile).await;
    {
        let mut heard = rig.heard.lock().unwrap();
        heard.unhurried = Some(slow.start * SECOND_BYTES..slow.end * SECOND_BYTES);
        heard.patient = true;
        heard.sound = Some(Vec::new());
    }
    rig.play(&["beats-long-one", "beats-long-two"]).await;
    let mut played = rig.history_once_idle().await;
    played.sort();
    assert_eq!(played, ["beats-long-one", "beats-long-two"]);
    let sound = rig.heard.lock().unwrap().sound.take().unwrap();
    let seconds = sound.len() as f64 / SECOND_BYTES as f64;
    // Up to a bar earlier, and a little less at both ends.
    let mixed = (200.0 - beats * 0.5) / speed;
    assert!(
        (mixed - 4.5..mixed + 1.0).contains(&seconds),
        "{seconds} s instead of {mixed}"
    );
    let heard = beats_in(&sound);
    assert!(heard.len() > 350, "{} beats", heard.len());
    for pair in heard.windows(2) {
        let apart = (pair[1] - pair[0]) * speed;
        assert!((apart - 0.5).abs() < 0.03, "{apart} s at {pair:?}");
    }
    assert_eq!(rig.services.budget.used(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn smart_mix_keeps_the_beat_of_faster_tracks() {
    mixes_in_time(r#"["nightcore","smart-mix"]"#, 1.25, 16.0, 12..62).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn smart_mix_keeps_the_beat_of_slower_tracks() {
    mixes_in_time(r#"["slowed","smart-mix"]"#, 0.85, 16.0, 50..100).await;
}

/// 180 beats a minute are taken for 90.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn smart_mix_keeps_the_beat_at_a_speed_of_ones_own() {
    mixes_in_time(r#"["tempo=150","smart-mix"]"#, 1.5, 32.0, 0..50).await;
}

/// Silence has no beat, so the smooth transition is used instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn smart_mix_without_a_beat_falls_back() {
    let rig = Rig::new().await;
    transition_for(&rig, USER, r#"["smart-mix"]"#).await;
    rig.play(&["beats-one", "long-two"]).await;
    let mut played = rig.history_once_idle().await;
    played.sort();
    assert_eq!(played, ["beats-one", "long-two"]);
}

/// Resident bytes and accumulated CPU milliseconds of this process.
#[cfg(feature = "measurements")]
pub(crate) fn process_cost(system: &mut sysinfo::System) -> (u64, u64) {
    let pid = sysinfo::Pid::from_u32(std::process::id());
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[pid]),
        false,
        sysinfo::ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory(),
    );
    let process = system.process(pid).unwrap();
    (process.memory(), process.accumulated_cpu_time())
}

/// Many guilds playing at once through the real sessions, players and engine.
/// Songbird's Opus encoding, encryption and network are not part of it.
///
/// `cargo test --release --features measurements --lib many_guilds -- --nocapture`, with
/// `SERENYA_GUILDS` and `SERENYA_EFFECT` to choose the load.
#[cfg(feature = "measurements")]
#[tokio::test(flavor = "multi_thread")]
async fn many_guilds_at_once() {
    const MEASURED: Duration = Duration::from_secs(30);
    let guilds: u64 = std::env::var("SERENYA_GUILDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let effect = std::env::var("SERENYA_EFFECT").ok();
    let mut services = services().await;
    // The host limits are not what is measured.
    let host = Arc::get_mut(&mut services).unwrap();
    host.budget = Budget::new(100_000);
    host.streams = Arc::new(tokio::sync::Semaphore::new(1_000));
    if let Some(effect) = effect.clone() {
        services
            .store
            .update_user_settings(USER, move |s| {
                s.filter_profile = Some(format!(r#"["{effect}"]"#));
            })
            .await
            .unwrap();
    }
    let base = serve();
    let mut system = sysinfo::System::new().unwrap();
    let (idle, _) = process_cost(&mut system);
    let voice = FakeVoice::default();
    voice.0.lock().unwrap().realtime = true;
    let heard = voice.0.clone();
    let mut sessions = Vec::new();
    for guild in 1..=guilds {
        let player = Player::spawn(
            services.clone(),
            Arc::new(FakeVoice(heard.clone())),
            guild,
            0,
            Arc::new(|_| {}),
        );
        let (session, _) = SessionHandle::spawn(SessionSettings::default(), player, |state| {
            state.on_connected(1);
            state.on_presence(Presence([USER].into()), Duration::ZERO);
        });
        let url = format!("{base}/beats-{guild}.wav");
        let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "beats");
        let actor = Actor {
            user: USER,
            in_channel: true,
            ..Actor::default()
        };
        session
            .run(move |state, _| {
                state.play(actor, vec![NewEntry::by(USER, track, MatchMode::Exact)])
            })
            .await
            .unwrap()
            .unwrap();
        sessions.push(session);
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    let (_, cpu_before) = process_cost(&mut system);
    let (frames_before, late_before) = {
        let heard = heard.lock().unwrap();
        (heard.frames, heard.late)
    };
    let mut memory = Vec::new();
    let began = Instant::now();
    while began.elapsed() < MEASURED {
        tokio::time::sleep(Duration::from_secs(1)).await;
        memory.push(process_cost(&mut system).0);
    }
    let (_, cpu_after) = process_cost(&mut system);
    let heard = heard.lock().unwrap();
    let average = memory.iter().sum::<u64>() / memory.len() as u64;
    let mib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    println!(
        "guilds {guilds} effect {} | idle {:.1} MiB, playing {:.1} MiB, {:.2} MiB per guild |          CPU {:.1}% of a core | frames {} late {}",
        effect.as_deref().unwrap_or("none"),
        mib(idle),
        mib(average),
        mib(average.saturating_sub(idle)) / guilds as f64,
        (cpu_after - cpu_before) as f64 / began.elapsed().as_millis() as f64 * 100.0,
        heard.frames - frames_before,
        heard.late - late_before,
    );
    assert!(heard.frames > frames_before, "nothing played");
    drop(sessions);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_opens_stay_within_the_stream_limit() {
    let mut services = services().await;
    Arc::get_mut(&mut services).unwrap().streams = Arc::new(tokio::sync::Semaphore::new(1));
    let base = serve();
    let mut opens = tokio::task::JoinSet::new();
    for guild in 0..8 {
        let services = services.clone();
        let url = format!("{base}/long-{guild}.wav");
        opens.spawn(async move {
            let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "long");
            let request = start_request(track, MatchMode::Exact);
            super::open(
                &services,
                guild,
                &request,
                &Default::default(),
                None,
                100,
                None,
            )
            .await
        });
    }
    // The pipelines stay alive until all of them have been decided.
    let results = opens.join_all().await;
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_forgets_where_the_audio_came_from() {
    let rig = Rig::new().await;
    rig.play(&["long"]).await;
    let url = format!("{}/long.wav", rig.base);
    let known = || rig.services.playing_from.of(0, 1, &url).is_some();
    let until = async |wanted: bool| {
        tokio::time::timeout(Duration::from_secs(20), async {
            while known() != wanted {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok()
    };
    assert!(until(true).await);
    let actor = Actor {
        user: USER,
        in_channel: true,
        ..Actor::default()
    };
    rig.session
        .run(move |state, _| state.leave(actor))
        .await
        .unwrap()
        .unwrap();
    assert!(until(false).await, "the source is still remembered");
}

/// SoundCloud finds the recording and hands out an address for it, which may
/// live for a while only; Spotify only describes it.
pub(crate) struct Stale(
    pub(crate) ProviderId,
    pub(crate) Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) String,
    pub(crate) Option<Duration>,
);

#[async_trait::async_trait]
impl resonare::Provider for Stale {
    fn id(&self) -> ProviderId {
        self.0
    }
    fn capabilities(&self) -> resonare::Capabilities {
        let delivers = self.0 == ProviderId::SoundCloud;
        let mut can = resonare::Capabilities::default();
        can.search = delivers;
        can.audio = delivers;
        can
    }
    fn parse_url(&self, _: &reqwest::Url) -> Option<resonare::provider::Link> {
        None
    }
    async fn search(
        &self,
        _: &resonare::provider::SearchRequest,
    ) -> resonare::Result<Vec<resonare::provider::SearchHit>> {
        Ok(vec![resonare::provider::SearchHit::track(recording(
            self.0, "found",
        ))])
    }
    async fn track(&self, id: &str) -> resonare::Result<TrackInfo> {
        Ok(recording(self.0, id))
    }
    async fn resolve_audio(&self, _: &TrackInfo) -> resonare::Result<resonare::MediaSource> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert!(!self.2.is_empty(), "the source is broken");
        let mut source = resonare::MediaSource::progressive(self.0, self.2.clone());
        source.expires_at = self.3.map(|left| std::time::SystemTime::now() + left);
        Ok(source)
    }
    async fn health(&self) -> resonare::Result<()> {
        Ok(())
    }
}

fn recording(provider: ProviderId, id: &str) -> TrackInfo {
    let mut track = TrackInfo::new(provider, id, "https://example.com/song", "Quiet Harbour");
    track.artists = vec!["The Lanterns".into()];
    track.duration = Some(Duration::from_secs(200));
    track
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dead_substitute_stream_is_not_served_again() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dead = format!("{}/missing.wav", serve());
    let providers = [ProviderId::SoundCloud, ProviderId::Spotify]
        .map(|id| {
            Arc::new(Stale(id, asked.clone(), dead.clone(), None)) as Arc<dyn resonare::Provider>
        })
        .to_vec();
    let mut services = services().await;
    let mut config = ResonareConfig::default();
    config.allow_private_networks = true;
    config.audio_order = vec![ProviderId::SoundCloud];
    Arc::get_mut(&mut services).unwrap().resolver =
        Resonare::with_providers(config, providers).unwrap();
    let request = start_request(recording(ProviderId::Spotify, "asked"), MatchMode::Best);
    for _ in 0..2 {
        assert!(
            super::open(&services, 1, &request, &Default::default(), None, 100, None)
                .await
                .is_err()
        );
    }
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// Spotify names the song; what SoundCloud has lasts a little longer.
struct Near;

#[async_trait::async_trait]
impl resonare::Provider for Near {
    fn id(&self) -> ProviderId {
        ProviderId::SoundCloud
    }
    fn capabilities(&self) -> resonare::Capabilities {
        let mut can = resonare::Capabilities::default();
        can.search = true;
        can.audio = true;
        can
    }
    fn parse_url(&self, _: &reqwest::Url) -> Option<resonare::provider::Link> {
        None
    }
    async fn search(
        &self,
        _: &resonare::provider::SearchRequest,
    ) -> resonare::Result<Vec<resonare::provider::SearchHit>> {
        let mut near = recording(self.id(), "near");
        near.duration = Some(Duration::from_secs(211));
        Ok(vec![resonare::provider::SearchHit::track(near)])
    }
    async fn track(&self, id: &str) -> resonare::Result<TrackInfo> {
        Ok(recording(self.id(), id))
    }
    async fn health(&self) -> resonare::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_song_without_its_recording_says_what_can_be_done() {
    use crate::ui::reply::Row;
    let spotify = Stale(ProviderId::Spotify, Arc::default(), String::new(), None);
    let providers: Vec<Arc<dyn resonare::Provider>> = vec![Arc::new(spotify), Arc::new(Near)];
    let mut config = ResonareConfig::default();
    config.audio_order = vec![ProviderId::SoundCloud];
    let mut services = services().await;
    Arc::get_mut(&mut services).unwrap().resolver =
        Resonare::with_providers(config, providers).unwrap();
    let refused = async |mode| {
        let request = start_request(recording(ProviderId::Spotify, "asked"), mode);
        let failure = super::open(&services, 1, &request, &Default::default(), None, 100, None)
            .await
            .err();
        failure.unwrap().why
    };
    // The nearest one is offered, never played unasked.
    let exact = refused(MatchMode::Exact).await;
    assert!(exact.text.starts_with(&crate::tr!("reason.only_similar")));
    assert!(exact.text.contains("Quiet Harbour") && exact.text.contains("3:31"));
    let [
        Row::Select {
            action, choices, ..
        },
    ] = exact.rows.as_slice()
    else {
        panic!("{exact:?}");
    };
    assert_eq!(action, "exact:similar");
    assert_eq!(choices[0].value, "soundcloud:near");
    // The mode is what stands in the way here.
    let strict = refused(MatchMode::Strict).await;
    assert_eq!(strict.text, crate::tr!("reason.strict"));
    let [Row::Buttons(buttons)] = strict.rows.as_slice() else {
        panic!("{strict:?}");
    };
    assert_eq!(buttons[0].action, "exact:spotify:asked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seek_past_the_life_of_the_address_gets_a_new_one_and_lands() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let life = Duration::from_secs(1);
    let mut rig = Rig::new().await;
    // Longer than what is read ahead, so that a seek has to ask again.
    let url = format!("{}/beats.wav", rig.base);
    let mut services = services().await;
    let mut config = ResonareConfig::default();
    config.allow_private_networks = true;
    Arc::get_mut(&mut services).unwrap().resolver = Resonare::with_providers(
        config,
        vec![Arc::new(Stale(
            ProviderId::SoundCloud,
            asked.clone(),
            url,
            Some(life),
        ))],
    )
    .unwrap();
    rig.replace(services).await;
    // The song must still be playing when its address has expired.
    rig.heard.lock().unwrap().stalled = true;
    let actor = Actor {
        user: USER,
        in_channel: true,
        ..Actor::default()
    };
    let song = recording(ProviderId::SoundCloud, "asked");
    let song = NewEntry::by(USER, song, MatchMode::Exact);
    rig.session
        .run(move |state, _| state.play(actor, vec![song]))
        .await
        .unwrap()
        .unwrap();
    // More often than an entry may fail before it is given up.
    let mut wanted = Duration::ZERO;
    for (seeks, next) in [60, 2, 50, 1, 40].into_iter().enumerate() {
        let settled = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let now = rig.session.run(|s, _| {
                    let playing = s.status() == Status::Playing && s.seeking().is_none();
                    playing.then(|| s.checkpoint())
                });
                let opened = asked.load(Ordering::SeqCst);
                if now.await.unwrap() == Some(wanted) && opened == seeks + 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        assert!(settled.await.is_ok(), "seek {seeks} to {wanted:?}");
        tokio::time::sleep(life + Duration::from_millis(200)).await;
        wanted = Duration::from_secs(next);
        rig.session
            .run(move |state, _| state.seek(actor, wanted))
            .await
            .unwrap()
            .unwrap();
    }
}

/// What a session asks the player to open for `track`.
fn start_request(track: TrackInfo, mode: MatchMode) -> crate::session::state::StartRequest {
    let mut state = crate::session::state::SessionState::new(SessionSettings::default());
    state.on_connected(1);
    state.on_presence(Presence([USER].into()), Duration::ZERO);
    let actor = Actor {
        user: USER,
        in_channel: true,
        ..Actor::default()
    };
    state
        .play(actor, vec![NewEntry::by(USER, track, mode)])
        .unwrap();
    state
        .take_effects()
        .into_iter()
        .find_map(|effect| match effect {
            crate::session::state::Effect::Start(request) => Some(*request),
            _ => None,
        })
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_voice_connection_does_not_leave_the_session_loading() {
    let rig = Rig::new().await;
    rig.heard.lock().unwrap().no_call = true;
    rig.play(&["long"]).await;
    let paused = tokio::time::timeout(Duration::from_secs(10), async {
        while rig.session.run(|s, _| s.status()).await.unwrap() != Status::Paused {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(paused.is_ok(), "still waiting for audio nobody plays");
}

/// Regression: nothing came back from a load that panicked, and the session
/// waited for it for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panic_while_opening_is_a_failure_like_any_other() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let broken = Stale(ProviderId::SoundCloud, asked.clone(), String::new(), None);
    let mut config = ResonareConfig::default();
    config.audio_order = vec![ProviderId::SoundCloud];
    let resolver = Resonare::with_providers(config, vec![Arc::new(broken)]).unwrap();
    let rig = Rig::with(|services| services.resolver = resolver).await;
    let actor = Actor {
        user: USER,
        in_channel: true,
        ..Actor::default()
    };
    let track = recording(ProviderId::SoundCloud, "asked");
    let entry = NewEntry::by(USER, track, MatchMode::Exact);
    rig.session
        .run(move |state, _| state.play(actor, vec![entry]))
        .await
        .unwrap()
        .unwrap();
    assert!(
        until_status(&rig, Status::Idle).await,
        "still waiting for it"
    );
    let notices = rig.notices.lock().unwrap().join(" ");
    assert!(notices.contains("Quiet Harbour"), "{notices}");
    assert!(asked.load(std::sync::atomic::Ordering::SeqCst) < 10);
}

/// Regression: a panic ended the task that owns the sound. The session went on
/// without it, and every later command was lost without a word.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_player_outlives_a_panic() {
    let rig = Rig::new().await;
    rig.heard.lock().unwrap().broken = true;
    rig.play(&["long"]).await;
    assert!(
        until_status(&rig, Status::Paused).await,
        "still waiting for audio nobody plays"
    );
    // The first says that the track starts, which is said before it is heard.
    let notices = rig.notices.lock().unwrap().clone();
    let failed = notices
        .iter()
        .filter(|n| n.contains("something went wrong"));
    assert_eq!(failed.count(), 1, "{notices:?}");
    let actor = Actor {
        user: USER,
        in_channel: true,
        ..Actor::default()
    };
    rig.session
        .run(move |state, _| state.resume(actor))
        .await
        .unwrap()
        .unwrap();
    assert!(until_status(&rig, Status::Playing).await, "it stays silent");
}

async fn until_status(rig: &Rig, wanted: Status) -> bool {
    tokio::time::timeout(Duration::from_secs(10), async {
        while rig.session.run(|s, _| s.status()).await.unwrap() != wanted {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filter_that_cannot_be_reopened_leaves_the_audio_playing() {
    let rig = filtered_while_playing("fleeting", true).await;
    let status = rig.session.run(|s, _| s.status()).await.unwrap();
    assert_eq!(status, Status::Playing, "the old audio still plays");
    assert_eq!(rig.heard.lock().unwrap().inputs.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filter_needs_no_second_stream_at_the_limit() {
    let rig = filtered_while_playing("long", false).await;
    let status = rig.session.run(|s, _| s.status()).await.unwrap();
    assert_eq!(status, Status::Playing);
    assert_eq!(rig.heard.lock().unwrap().inputs.len(), 2, "it was reopened");
    assert_eq!(rig.services.streams.available_permits(), 0);
    rig.session.close().await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while rig.services.streams.available_permits() != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the place is free again");
}

/// Turns a transition on, which needs decoded audio, while a passthrough track
/// plays on a host that allows one stream, and gives the player time to reopen
/// it.
async fn filtered_while_playing(name: &str, withdraw: bool) -> Rig {
    let mut rig = Rig::new().await;
    let mut services = services().await;
    Arc::get_mut(&mut services).unwrap().streams = Arc::new(tokio::sync::Semaphore::new(1));
    rig.replace(services).await;
    // Barely heard, so that the short track outlasts the test.
    rig.heard.lock().unwrap().stalled = true;
    let url = format!("{}/{name}.opus", rig.base);
    let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "opus");
    let actor = Actor {
        user: USER,
        in_channel: true,
        ..Actor::default()
    };
    rig.session
        .run(move |state, _| state.play(actor, vec![NewEntry::by(USER, track, MatchMode::Exact)]))
        .await
        .unwrap()
        .unwrap();
    let status = async || rig.session.run(|s, _| s.status()).await.unwrap();
    while status().await != Status::Playing {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    if withdraw {
        let address = rig.base.trim_start_matches("http://");
        let mut socket = std::net::TcpStream::connect(address).unwrap();
        socket.write_all(b"GET /withdraw HTTP/1.1\r\n\r\n").unwrap();
        socket.read_to_end(&mut Vec::new()).unwrap();
    }
    rig.services
        .store
        .update_user_settings(USER, |s| {
            s.filter_profile = Some(r#"["crossfade"]"#.into());
        })
        .await
        .unwrap();
    assert!(
        rig.session
            .run(|s, _| s.filters_changed(USER))
            .await
            .unwrap()
    );
    tokio::time::sleep(Duration::from_millis(4_000)).await;
    rig
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_burst_of_seeks_settles_and_leaves_nothing_behind() {
    let services = services().await;
    let url = format!("{}/long.wav", serve());
    let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "long");
    let request = start_request(track, MatchMode::Exact);
    let Ok(loaded) =
        super::open(&services, 1, &request, &Default::default(), None, 100, None).await
    else {
        panic!("the track should open");
    };
    let pipeline = loaded.pipeline.into_pipeline();
    let mut seeks = tokio::task::JoinSet::new();
    for n in 0..500u64 {
        let handle = pipeline.handle.clone();
        seeks.spawn(async move { handle.seek(Duration::from_millis(n % 100 * 100)).await });
    }
    let results = tokio::time::timeout(Duration::from_secs(30), seeks.join_all())
        .await
        .expect("every seek answers");
    assert!(results.iter().any(Result::is_ok));
    // A replaced seek says so, and nothing else goes wrong.
    assert!(
        results
            .iter()
            .all(|r| matches!(r, Ok(()) | Err(serenya_audio::AudioError::Superseded)))
    );
    pipeline.handle.stop();
    tokio::time::timeout(Duration::from_secs(10), async {
        while services.engine.active_pipelines() != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the decoder leaves");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_looped_track_without_audio_is_given_up() {
    let rig = Rig::new().await;
    rig.session
        .run(|state, _| state.queue.loop_mode = LoopMode::Track)
        .await
        .unwrap();
    rig.play(&["empty"]).await;
    tokio::time::timeout(Duration::from_secs(10), rig.history_once_idle())
        .await
        .expect("it is not tried for ever");
}

/// What a skip used to wait for was the whole search for the next song.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_skip_early_in_a_song_needs_no_new_search() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut rig = Rig::new().await;
    let url = format!("{}/beats.wav", rig.base);
    let providers: Vec<Arc<dyn resonare::Provider>> = vec![
        Arc::new(Stale(ProviderId::SoundCloud, asked.clone(), url, None)),
        Arc::new(Stale(
            ProviderId::Spotify,
            Arc::default(),
            String::new(),
            None,
        )),
    ];
    let mut config = ResonareConfig::default();
    config.allow_private_networks = true;
    config.audio_order = vec![ProviderId::SoundCloud];
    let mut services = services().await;
    Arc::get_mut(&mut services).unwrap().resolver =
        Resonare::with_providers(config, providers).unwrap();
    rig.replace(services).await;
    rig.heard.lock().unwrap().realtime = true;

    let mut nowhere = recording(ProviderId::Spotify, "nowhere");
    nowhere.title = "Something Else Entirely".into();
    let first = recording(ProviderId::SoundCloud, "a");
    let last = recording(ProviderId::SoundCloud, "b");
    let entries = [first, nowhere, last].map(|t| NewEntry::by(USER, t, MatchMode::Exact));
    let actor = Actor {
        user: USER,
        in_channel: true,
        ..Actor::default()
    };
    rig.session
        .run(move |state, _| state.play(actor, entries.into()))
        .await
        .unwrap()
        .unwrap();
    // The song after the one that is nowhere is known within seconds.
    let began = Instant::now();
    while asked.load(Ordering::SeqCst) < 2 && began.elapsed() < Duration::from_secs(8) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    tokio::time::sleep(Duration::from_millis(200)).await;
    // `/benchmark` tells how long the searches took, not how long the wait.
    let searched = rig.services.timings.summary(Stage::Resolve);
    assert_eq!(searched.unwrap().count, 2);
    // From here on nothing is found any more.
    rig.services
        .resolver
        .take_offline(ProviderId::SoundCloud, "test");
    rig.services.resolver.clear_caches();
    let skipped = Instant::now();
    rig.session
        .run(move |state, _| state.skip(actor, 1, false))
        .await
        .unwrap()
        .unwrap();
    let playing = || async {
        let now = rig.session.run(|s, _| {
            let id = s.queue.current().map(|e| e.track.id.clone());
            (s.status() == Status::Playing).then_some(id).flatten()
        });
        now.await.unwrap()
    };
    while playing().await.as_deref() != Some("b") && skipped.elapsed() < Duration::from_secs(8) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(playing().await.as_deref(), Some("b"));
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    let searched = rig.services.timings.summary(Stage::Resolve);
    assert_eq!(searched.unwrap().count, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_song_is_looked_up_before_this_one_ends() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut rig = Rig::new().await;
    for file in ["long.wav", "long.opus"] {
        asked.store(0, Ordering::SeqCst);
        let url = format!("{}/{file}", rig.base);
        let mut services = services().await;
        let mut config = ResonareConfig::default();
        config.allow_private_networks = true;
        let provider = Stale(ProviderId::SoundCloud, asked.clone(), url, None);
        Arc::get_mut(&mut services).unwrap().resolver =
            Resonare::with_providers(config, vec![Arc::new(provider)]).unwrap();
        rig.replace(services).await;
        let entries = ["a", "b"].map(|id| {
            NewEntry::by(
                USER,
                recording(ProviderId::SoundCloud, id),
                MatchMode::Exact,
            )
        });
        let actor = Actor {
            user: USER,
            in_channel: true,
            ..Actor::default()
        };
        rig.session
            .run(move |state, _| state.play(actor, entries.into()))
            .await
            .unwrap()
            .unwrap();
        let current = || async {
            let current = rig
                .session
                .run(|s, _| s.queue.current().map(|e| e.track.id.clone()));
            current.await.unwrap()
        };
        let began = Instant::now();
        while asked.load(Ordering::SeqCst) < 2 && began.elapsed() < Duration::from_secs(20) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(asked.load(Ordering::SeqCst), 2, "{file}");
        assert_eq!(current().await.as_deref(), Some("a"), "{file}");
    }
}

/// Regression: a song played from Spotify came back as its YouTube recording.
#[test]
fn autoplay_does_not_repeat_a_song_under_another_address() {
    let song = |provider, id: &str, title: &str| {
        let mut track = TrackInfo::new(provider, id, "https://example.com/", title);
        track.artists = vec!["Artist".into()];
        track.duration = Some(Duration::from_secs(200));
        track
    };
    let nobody = HashSet::new();
    let heard = [song(ProviderId::Spotify, "s", "Song")];
    let radio = || {
        vec![
            song(ProviderId::YouTubeMusic, "same", "Song"),
            song(ProviderId::YouTubeMusic, "new", "Next"),
        ]
    };
    assert_eq!(first_unheard(radio(), &heard, &nobody).unwrap().id, "new");
    let heard = [&heard[..], &radio()[1..]].concat();
    assert!(first_unheard(radio(), &heard, &nobody).is_none());

    // The music video, with a story around the song, was heard before.
    let mut video = song(ProviderId::YouTube, "video", "Song (Official Music Video)");
    video.duration = Some(Duration::from_secs(293));
    assert_eq!(first_unheard(radio(), &[video], &nobody).unwrap().id, "new");
    let live = song(ProviderId::YouTube, "live", "Song (Live at Wembley)");
    assert_eq!(first_unheard(radio(), &[live], &nobody).unwrap().id, "same");
}

/// Songs that lead nowhere were tried one after the other, for 15 s after the
/// music had ended.
#[tokio::test(start_paused = true)]
async fn autoplay_does_not_wait_for_songs_that_lead_nowhere() {
    let find = async |answers: &[(u64, Option<&'static str>)]| {
        let began = tokio::time::Instant::now();
        let lookups = answers.iter().map(|&(ms, found)| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                found
            }) as futures_util::future::BoxFuture<'_, _>
        });
        let found = first_found(lookups.collect()).await;
        (found, began.elapsed().as_millis())
    };
    // One that answers in time is the only one asked.
    assert_eq!(
        find(&[(900, Some("a")), (0, Some("b"))]).await,
        (Some("a"), 900)
    );
    assert_eq!(
        find(&[(500, None), (900, Some("b"))]).await,
        (Some("b"), 1400)
    );
    let slow = [(5000, None), (5000, None), (5000, None), (900, Some("d"))];
    assert_eq!(find(&slow).await, (Some("d"), 1200 * 3 + 900 + 1500));
    // The song that says best what is wanted has a little longer.
    assert_eq!(
        find(&[(2500, Some("a")), (300, Some("b"))]).await,
        (Some("a"), 2500)
    );
    assert_eq!(
        find(&[(9000, Some("a")), (300, Some("b"))]).await,
        (Some("b"), 1200 + 300 + 1500)
    );
    assert_eq!(find(&[(5000, None), (100, None)]).await, (None, 5000));
    assert_eq!(find(&[]).await, (None, 0));
}

/// Who listened to fast music all day and turned to calm music got fast music.
#[test]
fn autoplay_stays_with_the_mood_of_the_newest_song() {
    let song = |title: &str, artist: &str| {
        let mut track = TrackInfo::new(ProviderId::YouTubeMusic, title, "https://y/", title);
        track.artists = vec![artist.into()];
        track.duration = Some(Duration::from_secs(200));
        track
    };
    let own = [
        song("calm 2", "Quiet"),
        song("calm 1", "Soft"),
        song("fast 2", "Loud"),
        song("fast 1", "Racer"),
    ];
    let around = || ["Hush", "Still", "SOFT ", "Low", "Mild", "Loud Later"];
    let around: Vec<_> = around()
        .into_iter()
        .map(|a| song(&format!("by {a}"), a))
        .collect();
    let leads: Vec<_> = (0..4)
        .map(|turn| another_lead(&own, turn, &around).map(|song| song.title.as_str()))
        .collect();
    // None is the newest one itself.
    assert_eq!(leads, [None, Some("calm 1"), None, Some("calm 1")]);
    assert!(another_lead(&[], 1, &around).is_none());

    // A history only decides between those that fit about as well.
    let next = |liked: &[&str]| {
        let liked = liked.iter().map(|name| (*name).to_owned()).collect();
        first_unheard(around.clone(), &own, &liked).unwrap().title
    };
    assert_eq!(next(&[]), "by Hush");
    assert_eq!(next(&["racer", "loud"]), "by Hush");
    assert_eq!(next(&["low"]), "by Low");
    assert_eq!(next(&["loud later"]), "by Hush", "too far down");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_history_leads_autoplay_only_for_those_who_keep_one() {
    let rig = Rig::new().await;
    let services = &rig.services;
    let store = &services.store;
    let ids = |songs: Vec<TrackInfo>| songs.into_iter().map(|s| s.id).collect::<Vec<_>>();
    let seeds = async |user, turn, but: &[_]| {
        let known = services.listened(user).await;
        services.history_seeds(known, turn, but).await
    };
    assert!(seeds(USER, 0, &[]).await.is_empty());
    for id in ["a", "b", "c", "b"] {
        let song = TrackInfo::new(ProviderId::YouTube, id, format!("https://y/{id}"), id);
        store
            .add_history(
                USER,
                serenya_store::Entry::from_track(&song, MatchMode::Exact),
            )
            .await
            .unwrap();
    }
    // The newest first, each once, and another one each turn.
    assert_eq!(ids(seeds(USER, 0, &[]).await), ["b", "c"]);
    assert_eq!(ids(seeds(USER, 1, &[]).await), ["c", "a"]);
    let tired = [(ProviderId::YouTube, "b".to_owned())];
    assert_eq!(ids(seeds(USER, 0, &tired).await), ["c", "a"]);
    assert!(seeds(USER + 1, 0, &[]).await.is_empty());

    let off = |settings: &mut serenya_store::UserSettings| settings.history_enabled = false;
    store.update_user_settings(USER, off).await.unwrap();
    assert!(seeds(USER, 0, &[]).await.is_empty());
}

/// Many rooms play in real time while the server their music comes from falls
/// silent, stops halfway, hangs up and refuses, two times out of three.
///
/// `cargo test --release --features measurements --lib storm -- --nocapture --test-threads 1`,
/// with `SERENYA_GUILDS` to choose how many.
#[cfg(feature = "measurements")]
#[tokio::test(flavor = "multi_thread")]
async fn the_music_goes_on_through_a_storm() {
    use serenya_testkit::audio::{Reply, Request, Server};
    type Asked = Arc<Mutex<Vec<(Instant, Request, String)>>>;
    fn answer(music: &[u8], request: &Request) -> Reply {
        let whole = Reply::ranged(music, request);
        let mix = request.path.bytes().fold(request.hit * 7_919, |sum, b| {
            sum.wrapping_mul(31).wrapping_add(usize::from(b))
        });
        let cut_after = Some(100_000 + mix % 150_000);
        // The start is always there: a link that does not open is another matter.
        let starts = request.range.is_none_or(|(first, _)| first == 0);
        match mix % 4 {
            // Whoever asks a third time in a row is served, for a while.
            _ if starts || request.hit % 3 == 2 => Reply { cut_after, ..whole },
            0 => Reply {
                silent: true,
                ..Reply::default()
            },
            1 => Reply {
                stall: true,
                cut_after,
                ..whole
            },
            2 => Reply::status(503),
            _ => Reply { cut_after, ..whole },
        }
    }
    let guilds: u64 = std::env::var("SERENYA_GUILDS").map_or(4, |v| v.parse().unwrap());
    let music = drums(60);
    let asked = Asked::default();
    let log = asked.clone();
    let server = Server::start(move |request| {
        let reply = answer(&music, request);
        let (silent, stall, cut) = (reply.silent, reply.stall, reply.cut_after);
        let what = format!("{} silent {silent} stall {stall} cut {cut:?}", reply.status);
        log.lock()
            .unwrap()
            .push((Instant::now(), request.clone(), what));
        reply
    })
    .await;
    let mut services = services().await;
    let host = Arc::get_mut(&mut services).unwrap();
    host.budget = Budget::new(1_000_000);
    host.streams = Arc::new(tokio::sync::Semaphore::new(guilds as usize * 2));
    let mut sessions = Vec::new();
    let mut rooms = Vec::new();
    let from = Instant::now();
    for guild in 1..=guilds {
        let heard = Arc::new(Mutex::new(Heard {
            realtime: true,
            ..Heard::default()
        }));
        rooms.push((format!("/{guild}.wav"), heard.clone()));
        let voice = Arc::new(FakeVoice(heard.clone()));
        let player = Player::spawn(services.clone(), voice, guild, 0, Arc::new(|_| {}));
        let (session, _) = SessionHandle::spawn(SessionSettings::default(), player, |state| {
            state.on_connected(1);
            state.on_presence(Presence([USER].into()), Duration::ZERO);
        });
        let url = format!("{}/{guild}.wav", server.base);
        let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "drums");
        let actor = Actor {
            user: USER,
            in_channel: true,
            ..Actor::default()
        };
        session
            .run(move |state, _| {
                state.play(actor, vec![NewEntry::by(USER, track, MatchMode::Exact)])
            })
            .await
            .unwrap()
            .unwrap();
        sessions.push(session);
    }
    let until = Instant::now() + Duration::from_secs(150);
    for session in &sessions {
        while session.run(|s, _| s.status()).await.unwrap() != Status::Idle {
            assert!(Instant::now() < until, "a room is stuck");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let requests = asked.lock().unwrap();
    let (mut inputs, mut frames, mut late, mut broken) = (0, 0, 0, Vec::new());
    for (path, heard) in &rooms {
        let heard = heard.lock().unwrap();
        inputs += heard.inputs.len() as u64;
        frames += heard.frames;
        late += heard.late;
        if !heard.gaps.is_empty() {
            broken.push(path);
            for (at, gap) in &heard.gaps {
                println!(
                    "{path} gap of {gap} ended at {:.2}",
                    (*at - from).as_secs_f64()
                );
            }
            for (at, request, what) in requests.iter().filter(|r| &r.1.path == path) {
                let at = (*at - from).as_secs_f64();
                println!("{path}   {at:.2} {:?}: {what}", request.range);
            }
        }
    }
    println!(
        "{guilds} rooms, {} requests | inputs {inputs}, frames {frames} of {}, late {late}, broken {}",
        requests.len(),
        guilds * 3_000,
        broken.len(),
    );
    assert_eq!(inputs, guilds, "a song was opened again");
    assert!(broken.is_empty(), "the music stopped in {broken:?}");
    assert!(frames >= guilds * 2_990, "{frames} frames");
}
