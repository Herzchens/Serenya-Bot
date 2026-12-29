//! Changing the sound while a track plays. The fixture is three tones of a
//! second each.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use resonare::{Codec, Container, MediaSource};
use serenya_audio::{
    AudioError, Engine, EngineConfig, Mode, OpenOptions, PipelineHandle, Processor,
};
use serenya_testkit::audio::*;

/// A volume in percent, changed when the pipeline says so.
struct Volume {
    wanted: Arc<AtomicU32>,
    now: f32,
    fed: u64,
}

impl Volume {
    fn new(wanted: &Arc<AtomicU32>) -> Box<Self> {
        Box::new(Self {
            wanted: wanted.clone(),
            now: 1.0,
            fed: 0,
        })
    }
}

impl Processor for Volume {
    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        output.extend(input.iter().map(|v| v * self.now));
        self.fed += input.len() as u64 / 2;
    }

    fn release(&mut self) {
        self.now = self.wanted.load(Ordering::Relaxed) as f32 / 100.0;
    }

    fn flush(&mut self, _: &mut Vec<f32>) {}

    fn latency_frames(&self) -> u64 {
        0
    }

    fn source_frame(&self, output_frame: u64) -> u64 {
        output_frame.min(self.fed)
    }
}

const FILES: [(&str, Container); 6] = [
    ("tone.wav", Container::Wav),
    ("tone.flac", Container::Flac),
    ("tone.mp3", Container::Mp3),
    ("tone.m4a", Container::Mp4),
    ("tone_cues_front.webm", Container::WebM),
    ("hls_ts/index.m3u8", Container::MpegTs),
];

fn source(server: &Server, (path, container): (&str, Container)) -> MediaSource {
    let mut source = server.source(path, container);
    if path.starts_with("hls") {
        source.delivery = resonare::Delivery::Hls;
    }
    if container == Container::WebM {
        source.codec = Codec::Opus;
    }
    source
}

fn level(audio: &[f32]) -> f32 {
    audio.iter().fold(0.0, |peak, v| peak.max(v.abs()))
}

/// Between two moments, in seconds.
fn part(audio: &[f32], from: f64, to: f64) -> &[f32] {
    let at = |s: f64| (s * 48_000.0) as usize * 2;
    &audio[at(from)..at(to).min(audio.len())]
}

/// Plays half a second, has `change` made and plays the rest.
async fn play(
    source: MediaSource,
    options: OpenOptions,
    change: impl AsyncFnOnce(&PipelineHandle),
) -> Vec<f32> {
    let usual = EngineConfig::default();
    let config = EngineConfig {
        buffer: usual.buffer,
        passthrough_buffer: usual.passthrough_buffer,
        ..config()
    };
    let engine = Engine::new(config).unwrap();
    let pipeline = engine.open(source, options).await.unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    let mut audio = consumer.take(0.5).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while handle.buffered() < Duration::from_millis(700) {
        assert!(Instant::now() < deadline, "{:?}", handle.buffered());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    change(&handle).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    audio.extend(consumer.rest().await);
    assert_eq!(handle.underruns(), 0);
    let end = handle.position().as_secs_f64();
    assert!((end - 3.0).abs() < 0.12, "{end}");
    audio
}

fn processing(wanted: &Arc<AtomicU32>, encode: Option<u32>) -> OpenOptions {
    OpenOptions {
        processor: Some(Volume::new(wanted)),
        encode,
        ..OpenOptions::default()
    }
}

/// Plays at another speed, and says with every sample which one of the track it
/// is.
struct Numbered {
    step: f64,
    next: f64,
    began: u64,
    fed: u64,
}

const LARGEST: f32 = 200_000.0;

impl Numbered {
    fn new(step: f64) -> Self {
        Self {
            step,
            next: 0.0,
            began: 0,
            fed: 0,
        }
    }
}

/// Every sample follows the one before it.
#[track_caller]
fn assert_counts(audio: &[f32], step: f64, what: &str) {
    let numbers: Vec<f64> = (audio.as_chunks::<2>().0.iter())
        .map(|frame| f64::from(frame[0] * LARGEST))
        .collect();
    for (at, pair) in numbers.windows(2).enumerate() {
        let off = pair[1] - pair[0] - step;
        assert!(off.abs() < 3.0, "{what}: {pair:?} at {at}");
    }
}

/// Says so before each of the next `left` blocks, and waits to be let go on.
struct Slow {
    numbers: Numbered,
    left: Arc<AtomicU32>,
    waits: tokio::sync::mpsc::UnboundedSender<()>,
    go_on: std::sync::mpsc::Receiver<()>,
}

impl Processor for Slow {
    fn begin(&mut self, source_frame: u64) {
        self.numbers.begin(source_frame);
    }

    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        let order = Ordering::Relaxed;
        let slow = self
            .left
            .try_update(order, order, |left| left.checked_sub(1));
        if slow.is_ok() && self.waits.send(()).is_ok() {
            self.go_on.recv().expect("somebody plays");
        }
        self.numbers.process(input, output);
    }

    fn flush(&mut self, output: &mut Vec<f32>) {
        self.numbers.flush(output);
    }

    fn latency_frames(&self) -> u64 {
        0
    }

    fn source_frame(&self, output_frame: u64) -> u64 {
        self.numbers.source_frame(output_frame)
    }
}

impl Processor for Numbered {
    fn begin(&mut self, source_frame: u64) {
        (self.began, self.fed, self.next) = (source_frame, 0, 0.0);
    }

    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        self.fed += input.len() as u64 / 2;
        while self.next < self.fed as f64 {
            let number = (self.began as f64 + self.next) as f32 / LARGEST;
            output.extend([number; 2]);
            self.next += self.step;
        }
    }

    fn flush(&mut self, _: &mut Vec<f32>) {}

    fn latency_frames(&self) -> u64 {
        0
    }

    fn source_frame(&self, output_frame: u64) -> u64 {
        (output_frame as f64 * self.step).min(self.fed as f64) as u64
    }
}

/// Regression: as much was made anew as is heard at the usual speed, so that a
/// faster song skipped something and a slower one repeated it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_skipped_or_repeated_at_another_speed() {
    let server = Server::fixtures().await;
    for step in [0.8, 1.0, 1.25, 2.0] {
        let options = OpenOptions {
            processor: Some(Box::new(Numbered::new(step))),
            ..OpenOptions::default()
        };
        let engine = Engine::new(EngineConfig {
            buffer: EngineConfig::default().buffer,
            ..config()
        })
        .unwrap();
        let source = source(&server, FILES[0]);
        let pipeline = engine.open(source, options).await.unwrap();
        let handle = pipeline.handle.clone();
        let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
        let mut audio = consumer.take(0.3).await;
        while handle.buffered() < Duration::from_millis(700) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        handle.renew().unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        audio.extend(consumer.take(0.6).await);
        assert_counts(&audio, step, &step.to_string());
    }
}

/// Regression: so much of the queue was kept for the time that making the rest
/// anew may take that a filter was heard a sixth of a second later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_is_heard_in_the_next_moment() {
    let server = Server::fixtures().await;
    let quiet = |what: &str, audio: &[f32]| {
        let (before, after) = (level(part(audio, 0.3, 0.5)), level(part(audio, 0.58, 0.7)));
        assert!(after < before * 0.4, "{what}: {before} {after}");
    };
    for file in FILES {
        for encode in [None, Some(128_000)] {
            let wanted = Arc::new(AtomicU32::new(100));
            let options = processing(&wanted, encode);
            let audio = play(source(&server, file), options, async |handle| {
                wanted.store(30, Ordering::Relaxed);
                handle.renew().unwrap();
            });
            quiet(&format!("{} {encode:?}", file.0), &audio.await);
        }
    }
    let file = ("tone_cues_front.webm", Container::WebM);
    let wanted = Arc::new(AtomicU32::new(30));
    let options = OpenOptions {
        mode: Mode::Passthrough,
        ..OpenOptions::default()
    };
    let audio = play(source(&server, file), options, async |handle| {
        handle.convert(Volume::new(&wanted), 128_000).await.unwrap();
    });
    quiet("passed on", &audio.await);
}

/// The queue plays on while a slow machine makes it anew: so many chunks are
/// heard for each block that is made, however fast this machine is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_that_takes_long_leaves_nothing_out() {
    const CHUNK: f64 = 0.02;
    const BLOCKS: u32 = 8;
    let server = Server::fixtures().await;
    for heard in [0, 1, 3] {
        let slow = Arc::new(AtomicU32::new(0));
        let (waits, mut waiting) = tokio::sync::mpsc::unbounded_channel();
        let (let_go, go_on) = std::sync::mpsc::channel();
        let options = OpenOptions {
            processor: Some(Box::new(Slow {
                numbers: Numbered::new(1.0),
                left: slow.clone(),
                waits,
                go_on,
            })),
            ..OpenOptions::default()
        };
        let engine = Engine::new(EngineConfig {
            buffer: EngineConfig::default().buffer,
            ..config()
        })
        .unwrap();
        let pipeline = engine
            .open(source(&server, FILES[0]), options)
            .await
            .unwrap();
        let handle = pipeline.handle.clone();
        let holds = async |wanted: u64| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while handle.buffered() < Duration::from_millis(wanted) {
                assert!(Instant::now() < deadline, "{:?}", handle.buffered());
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
        let mut audio = consumer.take(0.3).await;
        // It may rest with three quarters of a second.
        holds(700).await;
        slow.store(BLOCKS, Ordering::Relaxed);
        handle.renew().unwrap();
        for _ in 0..BLOCKS {
            let asked = tokio::time::timeout(Duration::from_secs(20), waiting.recv());
            asked.await.unwrap().unwrap();
            for _ in 0..heard {
                audio.extend(consumer.take(CHUNK).await);
            }
            let_go.send(()).unwrap();
        }
        for _ in 0..30 {
            holds(100).await;
            audio.extend(consumer.take(CHUNK).await);
        }
        assert_eq!(handle.underruns(), 0, "{heard}");
        assert_counts(&audio, 1.0, &heard.to_string());
    }
}

/// The change was heard after everything that was queued, a second later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_is_heard_almost_at_once() {
    let server = Server::fixtures().await;
    for file in FILES {
        for encode in [None, Some(128_000)] {
            let wanted = Arc::new(AtomicU32::new(100));
            let options = processing(&wanted, encode);
            let audio = play(source(&server, file), options, async |handle| {
                wanted.store(30, Ordering::Relaxed);
                handle.renew().unwrap();
            })
            .await;
            let what = format!("{} {encode:?}", file.0);
            let length = seconds(&audio);
            assert!((length - 3.0).abs() < 0.12, "{what}: {length}");
            let before = level(part(&audio, 0.3, 0.6));
            let after = level(part(&audio, 0.75, 2.8));
            assert!(after < before * 0.36, "{what}: {before} {after}");
            assert!(level(part(&audio, 0.75, 0.9)) > before * 0.24, "{what}");
            assert_tone(&audio, 0.55, 440.0);
            assert_tone(&audio, 1.3, 880.0);
            assert_tone(&audio, 2.3, 1320.0);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_passed_on_is_processed_without_asking_again() {
    let server = Server::fixtures().await;
    let file = ("tone_cues_front.webm", Container::WebM);
    let wanted = Arc::new(AtomicU32::new(30));
    let options = OpenOptions {
        mode: Mode::Passthrough,
        ..OpenOptions::default()
    };
    let audio = play(source(&server, file), options, async |handle| {
        assert_eq!(handle.mode(), Mode::Passthrough);
        handle.convert(Volume::new(&wanted), 128_000).await.unwrap();
        assert_eq!(handle.mode(), Mode::Encode);
        let again = handle.convert(Volume::new(&wanted), 128_000).await;
        assert!(matches!(again, Err(AudioError::NeedsRestart)));
        // Everything that works for what was encoded from the start.
        handle.renew().unwrap();
    })
    .await;
    let before = level(part(&audio, 0.3, 0.6));
    let after = level(part(&audio, 0.75, 2.8));
    assert!(after < before * 0.36, "{before} {after}");
    assert_tone(&audio, 0.55, 440.0);
    assert_tone(&audio, 1.3, 880.0);
    assert_tone(&audio, 2.3, 1320.0);
}

/// The largest step between two samples around the change.
fn step(audio: &[f32]) -> f32 {
    let near = part(audio, 0.55, 0.95).windows(3).step_by(2);
    near.map(|w| (w[2] - w[0]).abs()).fold(0.0, f32::max)
}

#[track_caller]
fn assert_seamless(what: &str, whole: &[f32], made: &[f32]) {
    assert!(whole.len().abs_diff(made.len()) <= 2 * 960, "{what}");
    // Another start of the resampler may be one sample off.
    let (as_ever, now) = (step(whole), step(made));
    assert!(now < as_ever * 1.5, "{what}: {now} {as_ever}");
}

fn assert_same(what: &str, whole: &[f32], made: &[f32]) {
    assert_seamless(what, whole, made);
    let worst = part(whole, 0.5, 0.95)
        .iter()
        .zip(part(made, 0.5, 0.95))
        .fold(0.0_f32, |most, (a, b)| most.max((a - b).abs()));
    assert!(worst < level(whole) * 0.1, "{what}: {worst}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_hears_where_it_was_made_anew() {
    let server = Server::fixtures().await;
    let wanted = Arc::new(AtomicU32::new(100));
    for file in FILES {
        for encode in [None, Some(128_000)] {
            let options = || processing(&wanted, encode);
            let whole = play(source(&server, file), options(), async |_| {}).await;
            let made = play(source(&server, file), options(), async |handle| {
                handle.renew().unwrap();
            })
            .await;
            assert_same(&format!("{} {encode:?}", file.0), &whole, &made);
        }
    }
    let file = ("tone_cues_front.webm", Container::WebM);
    let options = || OpenOptions {
        mode: Mode::Passthrough,
        ..OpenOptions::default()
    };
    let whole = play(source(&server, file), options(), async |_| {}).await;
    let made = play(source(&server, file), options(), async |handle| {
        handle.convert(Volume::new(&wanted), 128_000).await.unwrap();
    })
    .await;
    // Two encoders never give the same samples.
    assert_seamless("passed on", &whole, &made);
}

/// Every press of a button on the panel is a change of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_changes_in_a_row_leave_the_music_whole() {
    let server = Server::fixtures().await;
    for file in FILES {
        let wanted = Arc::new(AtomicU32::new(100));
        let options = processing(&wanted, Some(128_000));
        let audio = play(source(&server, file), options, async |handle| {
            for percent in (30..100).rev() {
                wanted.store(percent, Ordering::Relaxed);
                handle.renew().unwrap();
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
        })
        .await;
        let length = seconds(&audio);
        assert!((length - 3.0).abs() < 0.12, "{}: {length}", file.0);
        assert!(level(part(&audio, 1.0, 2.8)) < 0.2, "{}", file.0);
        assert_tone(&audio, 0.55, 440.0);
        assert_tone(&audio, 2.3, 1320.0);
    }
}
