//! Decode threads are only held while there is something to decode.

use std::future::Future;
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use resonare::Container;
use serenya_audio::{Engine, EngineConfig, Mode, OpenOptions, Processor};
use serenya_testkit::audio::*;

async fn server() -> Server {
    let data = fixture("tone_cues_front.webm");
    Server::start(move |request| Reply::ranged(&data, request)).await
}

async fn until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    while !done() {
        if started.elapsed() > limit {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}

async fn streams_wait_without_a_thread(mode: Mode) {
    const STREAMS: usize = 8;
    let (engine, server) = (engine(), server().await);
    let mut pipelines = Vec::new();
    for _ in 0..STREAMS {
        let source = server.source("a.webm", Container::WebM);
        let options = OpenOptions {
            mode,
            ..OpenOptions::default()
        };
        pipelines.push(engine.open(source, options).await.unwrap());
    }
    let released = until(Duration::from_secs(20), || engine.decode_threads() == 0).await;
    assert!(released, "{} threads held", engine.decode_threads());
    // Waiting is not ending: each stream still counts and still plays whole.
    assert_eq!(engine.active_pipelines(), STREAMS);
    for pipeline in pipelines {
        assert_eq!(pipeline.handle.info().mode, mode);
        let audio = Consumer::new(pipeline.input, pipeline.handle.clone())
            .await
            .rest()
            .await;
        assert!((seconds(&audio) - 3.0).abs() < 0.1, "{}", seconds(&audio));
    }
    assert!(until(Duration::from_secs(5), || engine.active_pipelines() == 0).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn buffered_transcodes_wait_without_a_thread() {
    streams_wait_without_a_thread(Mode::Transcode).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn buffered_passthrough_waits_without_a_thread() {
    streams_wait_without_a_thread(Mode::Passthrough).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_abandoned_once_ready_leaves_nothing_behind() {
    // Regression: the caller gave up after the worker had reported success and
    // gone to wait for a reader, which then never came.
    let (engine, server): (Engine, _) = (engine(), server().await);
    let source = server.source("a.webm", Container::WebM);
    let mut opening = Box::pin(engine.open(source, OpenOptions::default()));
    let mut context = Context::from_waker(Waker::noop());
    assert!(opening.as_mut().poll(&mut context).is_pending());
    // Long enough to fill the queue; nobody polls in the meantime.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(engine.active_pipelines(), 1);
    drop(opening);
    assert!(
        until(Duration::from_secs(5), || engine.active_pipelines() == 0).await,
        "the abandoned pipeline is still alive"
    );
}

async fn streams_starve_without_a_thread(mode: Mode) {
    const STREAMS: usize = 8;
    let data = fixture("tone_cues_front.webm");
    // Buffers that the half which arrives cannot fill.
    let engine = Engine::new(EngineConfig {
        buffer: Duration::from_secs(5),
        passthrough_buffer: Duration::from_secs(5),
        ..config()
    })
    .unwrap();
    // Half of the file, then nothing more on a connection that stays open.
    let server = Server::start(move |request| Reply {
        cut_after: Some(data.len() / 2),
        stall: true,
        ..Reply::ranged(&data, request)
    })
    .await;
    let mut pipelines = Vec::new();
    for _ in 0..STREAMS {
        let source = server.source("a.webm", Container::WebM);
        let options = OpenOptions {
            mode,
            ..OpenOptions::default()
        };
        pipelines.push(engine.open(source, options).await.unwrap());
    }
    let released = until(Duration::from_secs(10), || engine.decode_threads() == 0).await;
    assert!(released, "{} threads held", engine.decode_threads());
    assert_eq!(engine.active_pipelines(), STREAMS);
    drop(pipelines);
    assert!(until(Duration::from_secs(5), || engine.active_pipelines() == 0).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starved_transcodes_wait_without_a_thread() {
    streams_starve_without_a_thread(Mode::Transcode).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starved_passthrough_waits_without_a_thread() {
    streams_starve_without_a_thread(Mode::Passthrough).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn audio_that_arrives_in_small_pieces_is_played_whole() {
    let data = fixture("tone_cues_front.webm");
    let engine = engine();
    for mode in [Mode::Transcode, Mode::Passthrough] {
        for piece in [100, 1000, 5000] {
            let data = data.clone();
            let server = Server::start(move |request| Reply {
                trickle: Some((piece, Duration::from_millis(5))),
                ..Reply::ranged(&data, request)
            })
            .await;
            let options = OpenOptions {
                mode,
                ..OpenOptions::default()
            };
            let source = server.source("a.webm", Container::WebM);
            let pipeline = engine.open(source, options).await.unwrap();
            let rest = Consumer::new(pipeline.input, pipeline.handle.clone());
            let played = async { seconds(&rest.await.rest().await) };
            let seconds = tokio::time::timeout(Duration::from_secs(20), played)
                .await
                .unwrap_or_else(|_| panic!("{mode:?} in pieces of {piece} never ended"));
            assert!((seconds - 3.0).abs() < 0.1, "{mode:?} {piece}: {seconds}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seek_on_a_slow_network_does_not_wait_for_the_old_audio() {
    let data = fixture("tone_cues_front.webm");
    let engine = engine();
    let server = Server::start(move |request| Reply {
        trickle: (request.hit > 0).then_some((60, Duration::from_millis(2))),
        ..Reply::ranged(&data, request)
    })
    .await;
    let options = OpenOptions {
        mode: Mode::Passthrough,
        ..OpenOptions::default()
    };
    let source = server.source("a.webm", Container::WebM);
    let pipeline = engine.open(source, options).await.unwrap();
    // The queue is full and nobody reads it.
    assert!(until(Duration::from_secs(5), || engine.decode_threads() == 0).await);
    for to in [2000, 500] {
        let seek = pipeline.handle.seek(Duration::from_millis(to));
        tokio::time::timeout(Duration::from_secs(10), seek)
            .await
            .unwrap_or_else(|_| panic!("the seek to {to} ms never ended"))
            .unwrap();
    }
}

/// Takes its time, as many effects together do.
struct Slow(Duration);

impl Processor for Slow {
    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        std::thread::sleep(self.0);
        output.extend_from_slice(input);
    }

    fn flush(&mut self, _: &mut Vec<f32>) {}

    fn latency_frames(&self) -> u64 {
        0
    }

    fn source_frame(&self, output_frame: u64) -> u64 {
        output_frame
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracks_start_before_others_fill_their_buffers() {
    let streams = 4 * std::thread::available_parallelism().unwrap().get();
    // Room for the whole file, which takes far longer than a start.
    let engine = Engine::new(EngineConfig {
        buffer: Duration::from_secs(5),
        ..config()
    })
    .unwrap();
    let server = server().await;
    let opening = (0..streams).map(|_| {
        let options = OpenOptions {
            processor: Some(Box::new(Slow(Duration::from_millis(3)))),
            ..OpenOptions::default()
        };
        engine.open(server.source("a.webm", Container::WebM), options)
    });
    let pipelines = futures_util::future::join_all(opening).await;
    let filled = pipelines
        .iter()
        .filter(|pipeline| pipeline.as_ref().unwrap().handle.is_decode_complete())
        .count();
    assert!(filled < streams / 4, "{filled} of {streams} went first");
}

/// Threads lend their buffers to whichever track they work on, so none may hear
/// what another left there, not even where its own audio is damaged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracks_that_share_threads_do_not_hear_each_other() {
    const FILES: [(&str, Container); 6] = [
        ("tone.flac", Container::Flac),
        ("tone.mp3", Container::Mp3),
        ("tone.webm", Container::WebM),
        ("tone_vorbis.ogg", Container::Ogg),
        ("tone.m4a", Container::Mp4),
        ("tone_adpcm.wav", Container::Wav),
    ];
    let server = Server::start(|request| {
        let mut data = fixture(request.path.trim_start_matches('/'));
        // A damaged page of Ogg ends the track.
        if !request.path.ends_with(".ogg") {
            let middle = data.len() / 2;
            data[middle..middle + 600].fill(0x55);
        }
        Reply::ranged(&data, request)
    })
    .await;
    let engine = engine();
    let listen = async |(file, container): (&str, Container)| {
        let options = OpenOptions {
            mode: Mode::Transcode,
            ..OpenOptions::default()
        };
        let source = server.source(file, container);
        let pipeline = engine.open(source, options).await.unwrap();
        let mut consumer = Consumer::new(pipeline.input, pipeline.handle).await;
        consumer.rest().await
    };
    let mut alone = Vec::new();
    for file in FILES {
        alone.push(listen(file).await);
    }
    for _ in 0..3 {
        let [a, b, c, d, e, f] = FILES.map(&listen);
        let (a, b, c, d, e, f) = tokio::join!(a, b, c, d, e, f);
        for ((file, _), (alone, together)) in FILES.iter().zip(alone.iter().zip([a, b, c, d, e, f]))
        {
            assert!(
                alone.iter().any(|sample| sample.abs() > 0.01),
                "{file} is silent"
            );
            assert!(*alone == together, "{file} sounds different among others");
        }
    }
}
