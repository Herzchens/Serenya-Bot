//! Leaving parts of a track out. The fixture is three tones of a second each.

use std::ops::Range;
use std::time::Duration;

use resonare::{Codec, Container, MediaSource};
use serenya_audio::{Cuts, Mode, OpenOptions, PipelineEvent, Processor};
use serenya_testkit::audio::*;

fn cuts(parts: &[Range<f64>]) -> Cuts {
    let time = |s: f64| Duration::try_from_secs_f64(s).unwrap_or(Duration::MAX);
    Cuts::new(parts.iter().map(|part| time(part.start)..time(part.end)))
}

fn webm(server: &Server) -> MediaSource {
    let mut source = server.source("tone.webm", Container::WebM);
    source.codec = Codec::Opus;
    source
}

/// Plays all of `source` without `parts`.
async fn play(source: MediaSource, parts: &[Range<f64>], options: OpenOptions) -> (Vec<f32>, f64) {
    let options = OpenOptions {
        cuts: cuts(parts),
        ..options
    };
    let mut pipeline = engine().open(source, options).await.unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    let audio = consumer.rest().await;
    let events = drain_events(&mut pipeline.events);
    assert!(
        matches!(events.last(), Some(PipelineEvent::Finished { .. })),
        "{events:?}"
    );
    assert_eq!(handle.underruns(), 0);
    (audio, handle.position().as_secs_f64())
}

fn encoded() -> OpenOptions {
    OpenOptions {
        encode: Some(128_000),
        ..OpenOptions::default()
    }
}

fn passed_on() -> OpenOptions {
    OpenOptions {
        mode: Mode::Passthrough,
        ..OpenOptions::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_part_in_the_middle_is_left_out_in_every_mode() {
    let server = Server::fixtures().await;
    let files = [
        ("tone.wav", Container::Wav),
        ("tone.flac", Container::Flac),
        ("tone.mp3", Container::Mp3),
        ("tone.m4a", Container::Mp4),
        ("tone_cues_front.webm", Container::WebM),
        ("hls_ts/index.m3u8", Container::MpegTs),
    ];
    let mut played = Vec::new();
    for (path, container) in files {
        let mut source = server.source(path, container);
        if path.starts_with("hls") {
            source.delivery = resonare::Delivery::Hls;
        }
        let part = [0.9..2.1];
        played.push((path, play(source, &part, OpenOptions::default()).await));
    }
    let part = [0.9..2.1];
    played.push(("encoded", play(webm(&server), &part, encoded()).await));
    played.push(("passed on", play(webm(&server), &part, passed_on()).await));
    for (what, (audio, position)) in played {
        let length = seconds(&audio);
        assert!((length - 1.8).abs() < 0.12, "{what}: {length}");
        assert_tone(&audio, 0.3, 440.0);
        assert_tone(&audio, 1.1, 1320.0);
        assert!((position - 3.0).abs() < 0.12, "{what}: {position}");
    }
}

/// The largest step between two samples, from 0.8 to 1.0 seconds.
fn step(audio: &[f32]) -> f32 {
    let near = &audio[76_800..96_000];
    let steps = near.windows(3).step_by(2).map(|w| (w[2] - w[0]).abs());
    steps.fold(0.0, f32::max)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cut_does_not_click() {
    let server = Server::fixtures().await;
    let source = || server.source("tone.wav", Container::Wav);
    let (whole, _) = play(source(), &[], OpenOptions::default()).await;
    // The tone after the cut is three times as high, and so are its steps.
    let highest = step(&whole) * 3.3;
    for at in 0..8 {
        let start = 0.9 + f64::from(at) * 0.000_37;
        let part = [start..2.1];
        let (audio, _) = play(source(), &part, OpenOptions::default()).await;
        assert!(step(&audio) < highest, "{} at {start}", step(&audio));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_beginning_and_the_end_are_left_out() {
    let server = Server::fixtures().await;
    let parts = [0.0..1.0, 2.0..f64::INFINITY];
    for (source, options) in [
        (
            server.source("tone.wav", Container::Wav),
            OpenOptions::default(),
        ),
        (webm(&server), encoded()),
        (webm(&server), passed_on()),
    ] {
        let mode = options.mode;
        let (audio, position) = play(source, &parts, options).await;
        let length = seconds(&audio);
        assert!((length - 1.0).abs() < 0.05, "{mode:?}: {length}");
        assert_tone(&audio, 0.3, 880.0);
        assert!((position - 2.0).abs() < 0.05, "{mode:?}: {position}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seek_into_a_cut_is_heard_and_later_cuts_still_count() {
    let server = Server::fixtures().await;
    for options in [OpenOptions::default(), passed_on()] {
        let options = OpenOptions {
            cuts: cuts(&[0.4..1.4, 2.0..2.5]),
            ..options
        };
        let pipeline = engine().open(webm(&server), options).await.unwrap();
        let handle = pipeline.handle.clone();
        let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
        consumer.take(0.1).await;
        handle.seek(Duration::from_millis(1100)).await.unwrap();
        let audio = consumer.rest().await;
        // 0.9 s of the second tone and half a second of the third.
        let length = seconds(&audio);
        assert!((length - 1.4).abs() < 0.12, "{length}");
        assert_tone(&audio, 0.2, 880.0);
        assert_tone(&audio, 0.95, 1320.0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cuts_can_come_while_the_track_plays() {
    let server = Server::fixtures().await;
    let source = server.source("tone.wav", Container::Wav);
    let pipeline = engine().open(source, OpenOptions::default()).await.unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    let mut audio = consumer.take(0.3).await;
    // The first has begun: it stays.
    handle.set_cuts(cuts(&[0.0..0.8, 1.0..2.0])).unwrap();
    audio.extend(consumer.rest().await);
    let length = seconds(&audio);
    assert!((length - 2.0).abs() < 0.05, "{length}");
    assert_tone(&audio, 0.4, 440.0);
    assert_tone(&audio, 1.3, 1320.0);
}

/// Twice as fast, and notes what it is told.
struct Fast(std::sync::Arc<std::sync::Mutex<Vec<(&'static str, u64)>>>);

impl Processor for Fast {
    fn begin(&mut self, source_frame: u64) {
        self.0.lock().unwrap().push(("begin", source_frame));
    }
    fn skipped(&mut self, frames: u64) {
        self.0.lock().unwrap().push(("skipped", frames));
    }
    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        output.extend(input.as_chunks::<4>().0.iter().flat_map(|f| [f[0], f[1]]));
    }
    fn flush(&mut self, _: &mut Vec<f32>) {}
    fn latency_frames(&self) -> u64 {
        0
    }
    fn source_frame(&self, output_frame: u64) -> u64 {
        output_frame * 2
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filter_goes_on_across_a_cut_and_the_position_is_right() {
    let server = Server::fixtures().await;
    let told = std::sync::Arc::default();
    let options = OpenOptions {
        processor: Some(Box::new(Fast(std::sync::Arc::clone(&told)))),
        cuts: cuts(&[1.0..2.0]),
        ..OpenOptions::default()
    };
    let source = server.source("tone.wav", Container::Wav);
    let pipeline = engine().open(source, options).await.unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    consumer.take(0.4).await;
    let before = handle.position().as_secs_f64();
    assert!((before - 0.8).abs() < 0.06, "{before}");
    let rest = consumer.take(0.3).await;
    assert!(seconds(&rest) >= 0.3);
    let after = handle.position().as_secs_f64();
    assert!((after - 2.4).abs() < 0.08, "{after}");
    assert_eq!(*told.lock().unwrap(), [("begin", 0), ("skipped", 48_000)]);
}

/// A server that takes a second for each answer, and a listener who does not
/// wait: nothing is missing where the cut is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_server_is_not_heard_at_a_cut() {
    const RATE: usize = 48_000;
    let mut wav = b"RIFF".to_vec();
    let data = 30 * RATE * 2;
    wav.extend((36 + data as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend([1, 0, 1, 0]);
    wav.extend((RATE as u32).to_le_bytes());
    wav.extend((RATE as u32 * 2).to_le_bytes());
    wav.extend([2, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend((data as u32).to_le_bytes());
    wav.extend((0..data / 2).flat_map(|n| (((n % 100) * 100) as i16 + 1).to_le_bytes()));
    let server = Server::start(move |request| {
        std::thread::sleep(Duration::from_secs(1));
        Reply::ranged(&wav, request)
    })
    .await;
    let engine = serenya_audio::Engine::new(serenya_audio::EngineConfig {
        allow_private_network: true,
        ..serenya_audio::EngineConfig::default()
    })
    .unwrap();
    let options = OpenOptions {
        cuts: cuts(&[8.0..24.0]),
        ..OpenOptions::default()
    };
    let source = server.source("long.wav", Container::Wav);
    let pipeline = engine.open(source, options).await.unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    let began = std::time::Instant::now();
    for packet in 0..14 * 50 {
        let due = began + Duration::from_millis(20) * packet;
        tokio::time::sleep_until(due.into()).await;
        assert!(consumer.due().await.is_some());
        assert_eq!(handle.underruns(), 0, "after {} ms", packet * 20);
    }
    let position = handle.position().as_secs_f64();
    assert!((position - 30.0).abs() < 0.3, "{position}");
}

/// Twelve seconds in which each frame says where it is.
const FRAMES: u64 = 12 * 48_000;

fn numbered() -> Vec<u8> {
    let data = FRAMES as u32 * 4;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + data).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend([1, 0, 2, 0]);
    wav.extend(48_000u32.to_le_bytes());
    wav.extend((48_000u32 * 4).to_le_bytes());
    wav.extend([4, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend(data.to_le_bytes());
    wav.extend((0..FRAMES).flat_map(|n| {
        let [a, b] = ((n % 1_000) as i16 + 1).to_le_bytes();
        let [c, d] = ((n / 1_000) as i16 + 1).to_le_bytes();
        [a, b, c, d]
    }));
    wav
}

/// What is to be heard from `start` on: the frames and how loud they are.
fn heard(parts: &[Range<u64>], start: u64) -> Vec<(u64, f32)> {
    let mut whole: Vec<Range<u64>> = Vec::new();
    let mut parts: Vec<_> = parts.iter().filter(|p| p.start < p.end).cloned().collect();
    parts.sort_by_key(|part| part.start);
    for part in parts {
        match whole.last_mut() {
            Some(last) if part.start <= last.end => last.end = last.end.max(part.end),
            _ => whole.push(part),
        }
    }
    let (mut at, mut since, mut out) = (start, None, Vec::new());
    let ahead = whole.iter().filter(|part| part.start >= start);
    for part in ahead.cloned().chain(std::iter::once(u64::MAX..u64::MAX)) {
        for n in at..part.start.min(FRAMES) {
            let after = since.map_or(480, |from| n - from);
            let gain = after.min(part.start - n).min(480) as f32 / 480.0;
            out.push((n, gain));
        }
        at = part.end;
        since = Some(at);
    }
    out
}

#[track_caller]
fn assert_heard(audio: &[f32], expected: &[(u64, f32)], what: &str) {
    for (nth, (frame, (n, gain))) in audio.as_chunks::<2>().0.iter().zip(expected).enumerate() {
        let value = |v: u64| (v + 1) as f32 / 32_768.0 * gain;
        let (left, right) = (value(n % 1_000), value(n / 1_000));
        assert!(
            (frame[0] - left).abs() < 1e-5 && (frame[1] - right).abs() < 1e-5,
            "{what}: frame {nth} is {frame:?} and not {n} ({left}, {right})"
        );
    }
}

/// The same numbers each time.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    /// Some touch, some are inside others, some are as short as a frame, and
    /// some go beyond the end.
    fn parts(&mut self) -> Vec<Range<u64>> {
        let mut parts: Vec<Range<u64>> = Vec::new();
        for _ in 0..self.below(7) {
            let start = match (parts.last(), self.below(4)) {
                (Some(last), 0) if last.end < FRAMES => last.end + self.below(3),
                (_, 1) => self.below(2_000),
                _ => self.below(FRAMES + 48_000),
            };
            let length = [2, 700, 5_000, 200_000][self.below(4) as usize];
            parts.push(start..start + self.below(length));
        }
        parts
    }
}

/// Exact to the frame.
fn exactly(parts: &[Range<u64>]) -> Cuts {
    let time = |frames: u64| Duration::from_nanos((frames * 1_000_000_000).div_ceil(48_000));
    Cuts::new(parts.iter().map(|part| time(part.start)..time(part.end)))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn any_cuts_leave_exactly_the_rest() {
    let wav = numbered();
    let server = Server::start(move |request| Reply::ranged(&wav, request)).await;
    let mut dice = Dice(0x5e7e_17a0);
    for round in 0..60 {
        let parts = dice.parts();
        let what = format!("round {round}, {parts:?}");
        let options = OpenOptions {
            cuts: exactly(&parts),
            ..OpenOptions::default()
        };
        let source = server.source("numbered.wav", Container::Wav);
        let mut pipeline = engine().open(source, options).await.unwrap();
        let handle = pipeline.handle.clone();
        let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
        let audio = consumer.rest().await;
        let events = drain_events(&mut pipeline.events);
        let finished = matches!(events.last(), Some(PipelineEvent::Finished { .. }));
        assert!(finished, "{what}: {events:?}");
        let expected = heard(&parts, 0);
        assert_heard(&audio, &expected, &what);
        // The last packet is filled up with silence.
        let missing = expected.len() as i64 - audio.len() as i64 / 2;
        assert!((-960..=0).contains(&missing), "{what}: {missing} missing");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn seeks_among_cuts_land_on_the_frame() {
    let wav = numbered();
    let server = Server::start(move |request| Reply::ranged(&wav, request)).await;
    let mut dice = Dice(0x0dd_ba11);
    for round in 0..40 {
        let parts = dice.parts();
        let options = OpenOptions {
            cuts: exactly(&parts),
            ..OpenOptions::default()
        };
        let source = server.source("numbered.wav", Container::Wav);
        let pipeline = engine().open(source, options).await.unwrap();
        let handle = pipeline.handle.clone();
        let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
        for _ in 0..8 {
            let to = dice.below(FRAMES - 48_000);
            let what = format!("round {round}, to {to}, {parts:?}");
            let time = Duration::from_nanos((to * 1_000_000_000).div_ceil(48_000));
            handle.seek(time).await.expect(&what);
            let length = dice.below(3_000) as f64 / 1_000.0;
            let audio = consumer.take(length).await;
            assert_heard(&audio, &heard(&parts, to), &what);
            if seconds(&audio) < length {
                assert!(handle.is_decode_complete(), "{what}");
                break;
            }
        }
    }
}

/// The stretches that are played as they are, by the frames they consist of.
fn stretches(audio: &[f32]) -> Vec<Range<u64>> {
    let number = |frame: &[f32; 2]| {
        let [low, high] = frame.map(|v| v * 32_768.0);
        let whole = low.fract() == 0.0 && high.fract() == 0.0 && low >= 1.0 && high >= 1.0;
        whole.then(|| (high as u64 - 1) * 1_000 + low as u64 - 1)
    };
    let mut found: Vec<Range<u64>> = Vec::new();
    for n in audio.as_chunks::<2>().0.iter().filter_map(number) {
        match found.last_mut() {
            Some(last) if last.end == n => last.end += 1,
            _ => found.push(n..n + 1),
        }
    }
    // Shorter ones are what a fade happens to look like.
    found.retain(|part| part.end - part.start > 100);
    found
}

/// Cuts that arrive in the middle of a track, some for what is queued already:
/// nothing is heard twice, and nothing is missing that no cut has named.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cuts_that_change_while_the_track_plays_lose_nothing_else() {
    let wav = numbered();
    let server = Server::start(move |request| Reply::ranged(&wav, request)).await;
    let mut dice = Dice(0xca11_ab1e);
    for round in 0..60 {
        let mut named = dice.parts();
        let options = OpenOptions {
            cuts: exactly(&named),
            ..OpenOptions::default()
        };
        let source = server.source("numbered.wav", Container::Wav);
        let pipeline = engine().open(source, options).await.unwrap();
        let handle = pipeline.handle.clone();
        let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
        let mut audio = Vec::new();
        for _ in 0..dice.below(6) {
            audio.extend(consumer.take(dice.below(1_500) as f64 / 1_000.0).await);
            if handle.is_decode_complete() {
                break;
            }
            let parts = dice.parts();
            // The track may end in between.
            if handle.set_cuts(exactly(&parts)).is_ok() {
                named.extend(parts);
            }
        }
        audio.extend(consumer.rest().await);
        let heard = stretches(&audio);
        let what = format!("round {round}, {named:?}, {heard:?}");
        let ends = heard.iter().map(|part| part.end).chain([FRAMES]);
        let starts = std::iter::once(0).chain(ends);
        for (from, to) in starts.zip(heard.iter().map(|part| part.start).chain([FRAMES])) {
            assert!(from <= to, "{what}: {to} after {from}");
            // Fades of 480 frames, and what is too short to be told from one.
            let mut at = from;
            while at < to {
                let near = |part: &&Range<u64>| part.start <= at + 1_100 && part.end + 1_100 > at;
                let next = named.iter().filter(near).map(|part| part.end + 1_100).max();
                assert!(
                    next.is_some_and(|next| next > at),
                    "{what}: {at} is missing"
                );
                at = next.unwrap();
            }
        }
    }
}
