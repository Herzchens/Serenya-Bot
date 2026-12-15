//! Decode threads are only held while there is something to decode.

use std::future::Future;
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use resonare::Container;
use serenya_audio::{Engine, Mode, OpenOptions};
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
