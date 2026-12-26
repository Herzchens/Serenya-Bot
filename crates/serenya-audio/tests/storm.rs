//! Orders from everywhere at once, at the moments that hurt most: the seam
//! between two tracks, the last packets of one, the edge of a frame.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use resonare::Container;
use serenya_audio::{
    AudioError, Engine, Mixer, Mode, OpenOptions, PipelineEvent, PipelineHandle, Processor,
};
use serenya_testkit::audio::*;
use tokio::task::JoinSet;

/// How long anything may take before it counts as stuck.
const STUCK: Duration = Duration::from_secs(30);
/// The last position anybody asks for, past the end of the track.
const LAST: Duration = Duration::from_millis(3_200);

/// The same orders for the same seed.
struct Dice(u64);

impl Dice {
    fn below(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % sides
    }
}

/// Hands on what it gets after holding it back for a while.
struct Late {
    held: Vec<f32>,
    delay: usize,
    alive: Arc<AtomicUsize>,
}

impl Late {
    fn boxed(delay: usize, alive: &Arc<AtomicUsize>) -> Option<Box<dyn Processor>> {
        alive.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(Self {
            held: Vec::new(),
            delay: delay * 2,
            alive: alive.clone(),
        }))
    }
}

impl Drop for Late {
    fn drop(&mut self) {
        self.alive.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Processor for Late {
    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        self.held.extend_from_slice(input);
        let ready = self.held.len().saturating_sub(self.delay);
        output.extend(self.held.drain(..ready));
    }

    fn flush(&mut self, output: &mut Vec<f32>) {
        output.append(&mut self.held);
    }

    fn latency_frames(&self) -> u64 {
        self.delay as u64 / 2
    }

    fn source_frame(&self, output_frame: u64) -> u64 {
        output_frame
    }
}

struct Fade {
    left: usize,
}

impl Mixer for Fade {
    fn mix(&mut self, outgoing: &[f32], incoming: &[f32], out: &mut Vec<f32>) {
        assert_eq!(outgoing.len(), incoming.len());
        out.extend(outgoing.iter().zip(incoming).map(|(a, b)| 0.5 * (a + b)));
        self.left = self.left.saturating_sub(outgoing.len() / 2);
    }

    fn is_done(&self) -> bool {
        self.left == 0
    }
}

fn from(start: Duration) -> OpenOptions {
    OpenOptions {
        start,
        mode: Mode::Transcode,
        ..OpenOptions::default()
    }
}

async fn all_gone(engine: &Engine, what: &str) {
    let since = Instant::now();
    while engine.active_pipelines() != 0 {
        assert!(since.elapsed() < STUCK, "{what}: a worker never ended");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Reads as a mixer would, whatever there is, until the input ends.
async fn listen(input: songbird::input::Input) -> Result<usize, &'static str> {
    use songbird::input::codecs::{get_codec_registry, get_probe};
    use songbird::input::{Input, LiveInput};
    let playable = input.make_playable_async(get_codec_registry(), get_probe());
    let Ok(Input::Live(LiveInput::Parsed(mut parsed), _)) = playable.await else {
        // Stopped before anything was read.
        return Ok(0);
    };
    let (since, mut packets) = (Instant::now(), 0);
    while let Ok(Some(_)) = parsed.format.next_packet() {
        packets += 1;
        if since.elapsed() > STUCK {
            return Err("the input never ended");
        }
        // Fast enough to be at the end soon, slow enough not to find silence.
        tokio::time::sleep(Duration::from_micros(300)).await;
    }
    Ok(packets)
}

/// The end of one kind that each track has to report, and nothing after it.
fn check_events(events: &[PipelineEvent], what: &str) {
    let ends = |e: &&PipelineEvent| {
        matches!(
            e,
            PipelineEvent::Finished { .. } | PipelineEvent::Failed { .. }
        )
    };
    let ended = events.iter().filter(ends).count();
    assert!(ended <= 1, "{what}: {events:?}");
    if ended == 1 {
        assert!(ends(&events.last().unwrap()), "{what}: {events:?}");
    }
    assert!(
        events
            .iter()
            .filter(|e| **e == PipelineEvent::Started)
            .count()
            <= 1,
        "{what}: {events:?}"
    );
}

/// Several people press everything there is while a track runs into its end.
async fn riot(engine: Arc<Engine>, server: Arc<Server>, seed: u64) {
    let what = format!("seed {seed}");
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let alive = Arc::<AtomicUsize>::default();
    let source = || server.source("tone.wav", Container::Wav);
    // Three seconds long, so between one and twenty packets are left.
    let start = Duration::from_millis(3_000 - 20 * (1 + dice.below(20)));
    let mut options = from(start);
    if dice.below(2) == 0 {
        options.processor = Late::boxed(dice.below(3_000) as usize, &alive);
    }
    let mut first = engine.open(source(), options).await.expect(&what);
    let next = engine.prepare(source(), from(Duration::ZERO)).await;
    let mut next = Some(next.expect(&what));
    let mut spliced = None;

    let reader = tokio::spawn(listen(first.input));
    let mut people = JoinSet::new();
    let handle = first.handle.clone();
    for person in 0..4 {
        let (handle, alive, next) = (handle.clone(), alive.clone(), next.take());
        let mut dice = Dice(dice.0 ^ (person + 1) << 17 | 1);
        people.spawn(async move {
            let mut spliced = None;
            if let Some(next) = next {
                tokio::time::sleep(Duration::from_micros(dice.below(12_000))).await;
                let fade = Box::new(Fade {
                    left: dice.below(9_600) as usize,
                });
                let at = Duration::from_millis(dice.below(3_100));
                spliced = handle.splice_at(next, fade, at).ok();
            }
            let mut seeks = Vec::new();
            for _ in 0..12 {
                tokio::time::sleep(Duration::from_micros(dice.below(3_000))).await;
                press(&handle, &mut dice, &alive, &mut seeks).await;
            }
            // Each one is told how it went, in whatever way that was.
            for seek in seeks {
                let told = tokio::time::timeout(STUCK, seek).await;
                told.expect("a seek was never answered").unwrap();
            }
            spliced
        });
    }
    for spliced_by in people.join_all().await {
        spliced = spliced_by.or(spliced);
    }
    // Whoever goes back to the beginning again and again would go on for ever.
    let packets = reader.await.unwrap();
    let packets = packets.unwrap_or_else(|why| panic!("{what}: {why}"));
    assert!(packets < 60_000, "{what}: {packets} packets");
    handle.stop();
    check_events(&drain_events(&mut first.events), &what);
    if let Some((second, mut events)) = spliced {
        second.stop();
        check_events(&drain_events(&mut events), &what);
        assert!(second.position() <= LAST, "{what}");
    }
    assert!(handle.position() <= LAST, "{what}: {:?}", handle.position());
    let since = Instant::now();
    while alive.load(Ordering::SeqCst) > 0 {
        assert!(since.elapsed() < STUCK, "{what}: a filter stayed");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

type Seek = tokio::task::JoinHandle<()>;

async fn press(
    handle: &PipelineHandle,
    dice: &mut Dice,
    alive: &Arc<AtomicUsize>,
    seeks: &mut Vec<Seek>,
) {
    match dice.below(16) {
        0..=5 => {
            // Around the end, and past it.
            let to = Duration::from_millis(2_800 + dice.below(400));
            let handle = handle.clone();
            seeks.push(tokio::spawn(async move {
                match handle.seek(to).await {
                    Ok(()) | Err(AudioError::Superseded | AudioError::Stopped) => {}
                    Err(error) => panic!("{error}"),
                }
            }));
        }
        6..=11 => {
            let processor = match dice.below(4) {
                0 => None,
                _ => Late::boxed(dice.below(3_000) as usize, alive),
            };
            match handle.set_processor(processor) {
                Ok(()) | Err(AudioError::Stopped) => {}
                Err(error) => panic!("{error}"),
            }
        }
        12 => handle.set_cue(Some(Duration::from_millis(2_800 + dice.below(300)))),
        13 => handle.set_cue(None),
        14 => tokio::task::yield_now().await,
        _ => {
            if dice.below(4) == 0 {
                handle.stop();
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn everything_is_pressed_at_the_end_of_a_track() {
    let server = Arc::new(Server::fixtures().await);
    let engine = Arc::new(engine());
    let rounds = std::env::var("STORM_ROUNDS").map_or(8, |n| n.parse().unwrap());
    for round in 0..rounds {
        let mut tracks = JoinSet::new();
        for track in 0..16 {
            let seed = round * 16 + track + 1;
            tracks.spawn(riot(engine.clone(), server.clone(), seed));
        }
        let ended = tokio::time::timeout(STUCK * 2, tracks.join_all()).await;
        assert!(ended.is_ok(), "round {round} never ended");
    }
    all_gone(&engine, "after everything").await;
}

/// Neither a packet too early nor one too late, up to the last one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_splice_at_every_packet_of_the_end_plays_the_next_track_whole() {
    let server = Server::fixtures().await;
    let engine = engine();
    let source = || server.source("tone.wav", Container::Wav);
    for packet in 130..=151_u64 {
        for wait in [0, 20] {
            let what = format!("at packet {packet}, asked {wait} before");
            let first = engine.open(source(), from(Duration::ZERO)).await.unwrap();
            let handle = first.handle.clone();
            let mut consumer = Consumer::new(first.input, handle.clone()).await;
            let mut heard = 0;
            while heard < packet - wait && consumer.packet().await.is_some() {
                heard += 1;
            }
            let next = engine
                .prepare(source(), from(Duration::ZERO))
                .await
                .unwrap();
            let at = Duration::from_millis(packet * 20);
            let fade = Box::new(Fade { left: 4_800 });
            let Ok((second, mut events)) = handle.splice_at(next, fade, at) else {
                // Only a track that is over refuses.
                assert!(packet - wait >= 150, "{what}");
                continue;
            };
            while handle.position() < at.min(Duration::from_millis(2_980)) {
                consumer.packet().await.expect(&what);
            }
            // Until the end of the first track is queued, reading faster than
            // it plays would hear silence in its place.
            let deadline = Instant::now() + STUCK;
            while packet >= 150 && !handle.is_decode_complete() {
                assert!(Instant::now() < deadline, "{what}: never decoded");
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            consumer.follow(second.clone());
            let rest = consumer.rest().await;
            assert!(seconds(&rest) < 3.2, "{what}: {}", seconds(&rest));
            let end = second.position().as_secs_f64();
            assert!((end - 3.0).abs() < 0.03, "{what}: ended at {end}");
            let events = drain_events(&mut events);
            assert!(
                matches!(
                    events[..],
                    [PipelineEvent::Started, PipelineEvent::Finished { .. }]
                ),
                "{what}: {events:?}"
            );
        }
    }
    all_gone(&engine, "after the splices").await;
}

fn playlist(head: &str, segments: &[(&str, &str)]) -> Vec<u8> {
    let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:2\n{head}");
    for (tags, uri) in segments {
        text.push_str(&format!("{tags}{uri}\n"));
    }
    text.push_str("#EXT-X-ENDLIST\n");
    text.into_bytes()
}

async fn hls(text: Vec<u8>) -> Server {
    Server::start(move |request| match request.path.as_str() {
        "/list.m3u8" => Reply::ok(text.clone()),
        "/empty" => Reply::ok(Vec::new()),
        path => Reply::ranged(&fixture(&path[1..]), request),
    })
    .await
}

async fn play(server: &Server, start: Duration) -> (Vec<f32>, PipelineEvent) {
    let engine = engine();
    let list = server.source("list.m3u8", Container::Unknown);
    let mut pipeline = engine.open(list, from(start)).await.unwrap();
    let mut consumer = Consumer::new(pipeline.input, pipeline.handle.clone()).await;
    let audio = tokio::time::timeout(STUCK * 2, consumer.rest()).await;
    let last = drain_events(&mut pipeline.events).pop().unwrap();
    (audio.expect("it never ended"), last)
}

/// A programme put together from recordings that were made differently, which
/// `EXT-X-DISCONTINUITY` allows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recordings_of_another_kind_follow_each_other() {
    const NEXT: &str = "#EXTINF:1,\n";
    const CUT: &str = "#EXT-X-DISCONTINUITY\n#EXTINF:1,\n";
    let mapped = |init: &str| {
        format!("#EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI=\"{init}/init.mp4\"\n#EXTINF:1,\n")
    };
    let (here, there) = (mapped("hls_fmp4"), mapped("hls_other"));
    let programmes: [(&str, Vec<(&str, &str)>); 4] = [
        (
            "ts",
            vec![
                (NEXT, "hls_ts/seg0.ts"),
                (CUT, "hls_other/seg.ts"),
                (CUT, "hls_ts/seg0.ts"),
            ],
        ),
        (
            "aac",
            vec![
                (NEXT, "hls_aac/seg0.aac"),
                (CUT, "hls_other/seg.aac"),
                (CUT, "hls_aac/seg0.aac"),
            ],
        ),
        (
            "mp3",
            vec![
                (NEXT, "hls_mp3/seg0.mp3"),
                (CUT, "hls_other/seg.mp3"),
                (CUT, "hls_mp3/seg0.mp3"),
            ],
        ),
        (
            "mp4",
            vec![
                (&here, "hls_fmp4/seg0.m4s"),
                (&there, "hls_other/seg0.m4s"),
                (&here, "hls_fmp4/seg0.m4s"),
            ],
        ),
    ];
    let mut wrong = Vec::new();
    for (kind, segments) in programmes {
        let server = hls(playlist("", &segments)).await;
        let (audio, last) = play(&server, Duration::ZERO).await;
        let tones = [0.3, 1.35, 2.4].map(|at| {
            let enough = seconds(&audio) > at + 0.5;
            let from = (at * 96_000.0) as usize;
            let loud = |s: &f32| s.abs() > 0.05;
            if enough && audio[from..from + 38_400].iter().any(loud) {
                frequency(&audio, at).round()
            } else {
                0.0
            }
        });
        let near = |hz: f64, wanted: f64| (hz - wanted).abs() < 25.0;
        if !matches!(last, PipelineEvent::Finished { .. })
            || !near(tones[0], 440.0)
            || !near(tones[1], 660.0)
            || !near(tones[2], 440.0)
        {
            wrong.push(format!(
                "{kind}: {:.2} s, {tones:?}, {last:?}",
                seconds(&audio)
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strange_but_valid_playlists_play() {
    // Nothing in between, no time at all, and all the time in the world.
    let server = hls(playlist(
        "",
        &[
            ("#EXTINF:0,\n", "hls_ts/seg0.ts"),
            ("#EXTINF:0.000001,\n", "empty"),
            ("#EXT-X-DISCONTINUITY\n#EXTINF:1e300,\n", "hls_ts/seg1.ts"),
            ("#EXTINF:1e308,\n", "empty"),
            ("#EXTINF:1e308,\n", "hls_ts/seg2.ts"),
        ],
    ))
    .await;
    let (audio, last) = play(&server, Duration::ZERO).await;
    assert!(
        (seconds(&audio) - 3.0).abs() < 0.15,
        "{} {last:?}",
        seconds(&audio)
    );
    assert!(matches!(last, PipelineEvent::Finished { .. }), "{last:?}");

    // A single segment cut into ranges of one packet each.
    let size = fixture("hls_ts/seg0.ts").len();
    let mut text = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n".to_owned();
    for at in 0..size / 188 {
        text.push_str(&format!(
            "#EXTINF:0.03,\n#EXT-X-BYTERANGE:188@{}\nhls_ts/seg0.ts\n",
            at * 188
        ));
    }
    text.push_str("#EXT-X-ENDLIST\n");
    let server = hls(text.into_bytes()).await;
    let (audio, last) = play(&server, Duration::ZERO).await;
    assert!((seconds(&audio) - 1.0).abs() < 0.1, "{}", seconds(&audio));
    assert!(matches!(last, PipelineEvent::Finished { .. }), "{last:?}");
}

/// As many segments as are taken at all, and a jump to the last of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_end_of_an_endless_list_is_near() {
    let mut text = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n".to_owned();
    for _ in 0..49_999 {
        text.push_str("#EXTINF:1,\nhls_ts/seg0.ts\n");
    }
    text.push_str("#EXTINF:1,\nhls_ts/seg2.ts\n#EXT-X-ENDLIST\n");
    let server = hls(text.into_bytes()).await;
    let began = Instant::now();
    let (audio, last) = play(&server, Duration::from_millis(49_998_500)).await;
    assert!((1.2..1.7).contains(&seconds(&audio)), "{}", seconds(&audio));
    assert!(matches!(last, PipelineEvent::Finished { .. }), "{last:?}");
    let asked = server.log.lock().unwrap().len();
    assert!(asked < 10, "{asked} requests");
    assert!(began.elapsed() < Duration::from_secs(10));
}
