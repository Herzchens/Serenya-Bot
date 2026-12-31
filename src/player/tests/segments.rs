//! Leaving out what is not music, told by a server of this test.

use std::sync::atomic::AtomicUsize;

use super::super::segments::Segments;
use super::*;

const VIDEO: &str = "Ys7-6_t7OEQ";
/// Of the 100 seconds of `beats-long.wav`, 60 are music.
const MARKED: &str = r#"[{"videoID":"another","segments":[{"category":"sponsor",
    "actionType":"skip","segment":[0,70],"videoDuration":100}]},
  {"videoID":"Ys7-6_t7OEQ","hash":"ab","segments":[
    {"category":"music_offtopic","actionType":"skip","segment":[50,60],"videoDuration":100},
    {"category":"sponsor","actionType":"skip","segment":[0,15],"videoDuration":100},
    {"category":"music_offtopic","actionType":"skip","segment":[10,20.0],"videoDuration":0},
    {"category":"intro","actionType":"skip","segment":[20,45],"videoDuration":100},
    {"category":"sponsor","actionType":"mute","segment":[62,64],"videoDuration":100},
    {"category":"selfpromo","actionType":"skip","segment":[90,99.8],"videoDuration":100}]}]"#;

/// YouTube, which has one file for every video.
struct Tube(String);

#[async_trait::async_trait]
impl resonare::Provider for Tube {
    fn id(&self) -> ProviderId {
        ProviderId::YouTube
    }
    fn capabilities(&self) -> resonare::Capabilities {
        let mut can = resonare::Capabilities::default();
        can.audio = true;
        can
    }
    fn parse_url(&self, _: &reqwest::Url) -> Option<resonare::provider::Link> {
        None
    }
    async fn track(&self, id: &str) -> resonare::Result<TrackInfo> {
        Ok(video(id))
    }
    async fn resolve_audio(&self, _: &TrackInfo) -> resonare::Result<resonare::MediaSource> {
        Ok(resonare::MediaSource::progressive(
            self.id(),
            self.0.clone(),
        ))
    }
    async fn health(&self) -> resonare::Result<()> {
        Ok(())
    }
}

fn video(id: &str) -> TrackInfo {
    let mut track = recording(ProviderId::YouTube, id);
    track.duration = Some(Duration::from_secs(100));
    track
}

/// A server that gives everyone the same answer after `delay`.
struct Board {
    address: String,
    asked: Arc<Mutex<Vec<String>>>,
    /// Nobody is answered while a test has this.
    held: Arc<tokio::sync::Mutex<()>>,
}

impl Board {
    fn new(status: &'static str, body: Vec<u8>, delay: Duration) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::<Mutex<Vec<String>>>::default();
        let log = asked.clone();
        let held = Arc::<tokio::sync::Mutex<()>>::default();
        let hold = held.clone();
        let body = Arc::new(body);
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let (log, body, hold) = (log.clone(), body.clone(), hold.clone());
                std::thread::spawn(move || {
                    let mut request = [0; 4096];
                    let read = socket.read(&mut request).unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..read]);
                    let path = request.split_whitespace().nth(1).unwrap_or_default();
                    log.lock().unwrap().push(path.to_owned());
                    std::thread::sleep(delay);
                    drop(hold.blocking_lock());
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes());
                    let _ = socket.write_all(&body);
                });
            }
        });
        Self {
            address,
            asked,
            held,
        }
    }

    fn says(body: &str) -> Self {
        Self::new("200 OK", body.into(), Duration::ZERO)
    }

    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

/// A rig that plays videos whose listener has `effect` on, so that what is heard
/// can be measured.
async fn rig(board: &Board, effect: &str) -> Rig {
    let base = serve();
    let rig = Rig::with(|services| {
        let mut config = ResonareConfig::default();
        config.allow_private_networks = true;
        let tube = Arc::new(Tube(format!("{base}/beats-long.wav")));
        services.resolver = Resonare::with_providers(config, vec![tube]).unwrap();
        let client = services.resolver.http().client().clone();
        services.segments = Some(Arc::new(Segments::new(client, &board.address)));
    })
    .await;
    let keys = format!("[\"{effect}\"]");
    let settings = rig.services.store.update_user_settings(USER, move |s| {
        s.filter_profile = Some(keys);
    });
    settings.await.unwrap();
    rig.heard.lock().unwrap().patient = true;
    rig
}

impl Rig {
    async fn watch(&self, videos: &[&str]) {
        let entries = videos
            .iter()
            .map(|id| NewEntry::by(USER, video(id), MatchMode::Exact))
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

    /// Seconds heard of each input, which has so many bytes in one.
    fn seconds_of(&self, second: f64) -> Vec<f64> {
        let heard = self.heard.lock().unwrap();
        let inputs = heard.inputs.iter();
        inputs.map(|bytes| *bytes as f64 / second).collect()
    }

    fn seconds(&self) -> Vec<f64> {
        self.seconds_of(OPUS_SECOND)
    }

    async fn left_out(&self) -> Duration {
        self.session.run(|state, _| state.left_out()).await.unwrap()
    }

    async fn once(&self, what: &str, is: impl AsyncFn() -> bool) {
        let waited = tokio::time::timeout(Duration::from_secs(20), async {
            while !is().await {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        assert!(waited.await.is_ok(), "{what}");
    }
}

/// Bytes in a second of what is encoded for the call, at a constant bitrate.
const OPUS_SECOND: f64 = 20_170.0;

/// `EQ` changes neither the length nor what is audible at all.
const PLAIN: &str = "bassboost";

fn assert_heard(rig: &Rig, expected: f64, within: f64) {
    let seconds = rig.seconds();
    assert_eq!(seconds.len(), 1, "{seconds:?}");
    assert!((seconds[0] - expected).abs() < within, "{seconds:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_music_is_heard_and_the_answer_is_remembered() {
    let board = Board::says(MARKED);
    let rig = rig(&board, PLAIN).await;
    // As when the track before it plays.
    rig.services.foresee_segments(1, &video(VIDEO)).await;
    assert_eq!(board.asked(), 1);
    let asked = board.asked.lock().unwrap()[0].clone();
    let hash: String = <sha2::Sha256 as sha2::Digest>::digest(VIDEO)[..2]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert!(
        asked.starts_with(&format!("/api/skipSegments/{hash}?categories=")),
        "{asked}"
    );
    assert!(!asked.contains(VIDEO), "the server need not know the video");

    rig.watch(&[VIDEO]).await;
    rig.once("the panel knows", async || {
        rig.left_out().await.as_secs_f64().round() as u64 == 40
    })
    .await;
    rig.history_once_idle().await;
    assert_heard(&rig, 60.0, 0.5);
    assert_eq!(board.asked(), 1);
    // The song after it has nothing of that.
    assert_eq!(rig.left_out().await.as_secs(), 40);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_wants_all_of_a_video_gets_it() {
    let board = Board::says(MARKED);
    let rig = rig(&board, PLAIN).await;
    let settings = rig.services.store.update_guild_settings(1, |s| {
        s.skip_segments = false;
    });
    settings.await.unwrap();
    rig.watch(&[VIDEO]).await;
    rig.history_once_idle().await;
    assert_heard(&rig, 100.0, 0.5);
    assert_eq!(board.asked(), 0);
    assert_eq!(rig.left_out().await, Duration::ZERO);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_track_never_waits_for_the_answer() {
    let board = Board::says(MARKED);
    let rig = rig(&board, PLAIN).await;
    // Fast until it has to wait for the answer, then slowly enough for that to
    // find something left to leave out.
    rig.heard.lock().unwrap().unhurried = Some(3 * OPUS_SECOND as usize..usize::MAX);
    let held = board.held.lock().await;
    rig.watch(&[VIDEO]).await;
    // By then the first part stays, and the others are left out.
    rig.once("it plays", async || {
        rig.seconds().first().is_some_and(|heard| *heard > 3.0)
    })
    .await;
    drop(held);
    rig.once("the answer", async || !rig.left_out().await.is_zero())
        .await;
    rig.heard.lock().unwrap().unhurried = None;
    rig.history_once_idle().await;
    assert_heard(&rig, 80.0, 0.5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_that_comes_soon_ends_the_beginning() {
    let board = Board::new("200 OK", MARKED.into(), Duration::from_millis(300));
    let rig = rig(&board, PLAIN).await;
    rig.heard.lock().unwrap().stalled = true;
    rig.watch(&[VIDEO]).await;
    rig.once("the jump", async || {
        rig.session.run(|_, at| at).await.unwrap() >= Duration::from_secs(20)
    })
    .await;
    rig.history_once_idle().await;
    assert_heard(&rig, 60.0, 1.5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whatever_the_server_does_the_video_plays() {
    let usual = {
        let rig = rig(&Board::says(MARKED), PLAIN).await;
        let off = |s: &mut serenya_store::GuildSettings| s.skip_segments = false;
        let settings = rig.services.store.update_guild_settings(1, off);
        settings.await.unwrap();
        rig.watch(&[VIDEO]).await;
        rig.history_once_idle().await;
        rig.notices.lock().unwrap().clone()
    };
    let huge = format!("[{}]", " ".repeat(2 * 1024 * 1024));
    let answers = [
        ("404 Not Found", String::new()),
        ("500 Internal Server Error", "oops".into()),
        ("200 OK", "<html>".into()),
        ("200 OK", r#"[{"videoID":"Ys7-6_t7OEQ"}]"#.into()),
        ("200 OK", huge),
    ];
    let watched = answers.map(async |(status, body)| {
        let board = Board::new(status, body.into(), Duration::ZERO);
        let rig = rig(&board, PLAIN).await;
        rig.watch(&[VIDEO]).await;
        rig.history_once_idle().await;
        assert_heard(&rig, 100.0, 0.5);
        // Only a video that has nothing is remembered as one.
        let known = rig.services.store.segments(VIDEO.into()).await.unwrap();
        assert_eq!(known.is_some(), status == "404 Not Found", "{status}");
        assert_eq!(*rig.notices.lock().unwrap(), usual, "{status}");
    });
    futures_util::future::join_all(watched).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_in_trouble_is_left_alone_for_a_while() {
    let board = Board::new("503 Service Unavailable", Vec::new(), Duration::ZERO);
    let rig = rig(&board, PLAIN).await;
    for n in 0..8 {
        let track = video(&format!("video-{n}"));
        rig.services.foresee_segments(1, &track).await;
    }
    assert_eq!(board.asked(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_skipped_track_is_not_asked_about_any_more() {
    let board = Board::new("200 OK", MARKED.into(), Duration::from_secs(2));
    let rig = rig(&board, PLAIN).await;
    let gone = AtomicUsize::new(0);
    for n in 0..20 {
        let track = video(&format!("video-{n}"));
        if let Some(asked) = rig.services.ask_segments(1, &track).await {
            drop(asked);
            gone.fetch_add(1, Ordering::Relaxed);
        }
    }
    assert_eq!(gone.into_inner(), 20);
    // Their places are free again at once.
    let began = Instant::now();
    rig.services.foresee_segments(1, &video(VIDEO)).await;
    assert!(began.elapsed() < Duration::from_secs(4));
    let known = rig.services.store.segments(VIDEO.into()).await.unwrap();
    assert!(known.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeated_track_is_cut_each_time() {
    let board = Board::says(MARKED);
    let rig = rig(&board, PLAIN).await;
    rig.services.foresee_segments(1, &video(VIDEO)).await;
    rig.watch(&[VIDEO, VIDEO]).await;
    rig.history_once_idle().await;
    let seconds = rig.seconds();
    assert_eq!(seconds.len(), 2, "{seconds:?}");
    assert!(
        seconds.iter().all(|s| (s - 60.0).abs() < 0.5),
        "{seconds:?}"
    );
}

/// The next track comes where the music ends, not where the video does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transitions_count_from_the_end_of_the_music() {
    let effects = [("crossfade", 6.0, 6.5), ("smart-mix", 8.0, 14.0)];
    let mixed = effects.map(async |(effect, overlap, within): (_, f64, f64)| {
        let board = Board::says(MARKED);
        let rig = rig(&board, effect).await;
        rig.services.foresee_segments(1, &video(VIDEO)).await;
        // The end of each takes its usual time.
        rig.heard.lock().unwrap().unhurried = Some(15_000_000..23_000_000);
        rig.watch(&[VIDEO, VIDEO]).await;
        rig.history_once_idle().await;
        let seconds = rig.seconds_of(SECOND_BYTES as f64);
        // One input: the second track was blended into the first.
        assert_eq!(seconds.len(), 1, "{effect}: {seconds:?}");
        assert!(
            (seconds[0] - (120.0 - overlap)).abs() < within && seconds[0] < 119.5,
            "{effect}: {seconds:?}"
        );
    });
    futures_util::future::join_all(mixed).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_faster_track_is_cut_at_the_same_places() {
    let board = Board::says(MARKED);
    let rig = rig(&board, "nightcore").await;
    rig.services.foresee_segments(1, &video(VIDEO)).await;
    rig.watch(&[VIDEO]).await;
    rig.history_once_idle().await;
    let speed = crate::player::stored_profile(Some("[\"nightcore\"]")).speed();
    assert!(speed > 1.05, "{speed}");
    assert_heard(&rig, 60.0 / speed, 0.6);
}

/// Whoever goes to a part that is left out wants to hear it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seek_into_a_part_plays_it() {
    let board = Board::says(MARKED);
    let rig = rig(&board, PLAIN).await;
    rig.services.foresee_segments(1, &video(VIDEO)).await;
    rig.heard.lock().unwrap().stalled = true;
    rig.watch(&[VIDEO]).await;
    let playing = async || rig.session.run(|s, _| s.status()).await.unwrap() == Status::Playing;
    rig.once("it plays", playing).await;
    let actor = Actor {
        user: USER,
        in_channel: true,
        ..Actor::default()
    };
    rig.session
        .run(move |state, _| state.seek(actor, Duration::from_secs(52)))
        .await
        .unwrap()
        .unwrap();
    rig.history_once_idle().await;
    // From 52 to 90 s.
    assert_heard(&rig, 38.0, 1.5);
}
