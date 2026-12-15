//! Splicing a prepared pipeline onto a playing one.

use std::time::Duration;

use resonare::Container;
use serenya_audio::{Mixer, Mode, OpenOptions, PipelineEvent};
use serenya_testkit::audio::*;

/// Averages both sides for a fixed number of frames.
struct Average {
    left: usize,
}

impl Mixer for Average {
    fn mix(&mut self, outgoing: &[f32], incoming: &[f32], out: &mut Vec<f32>) {
        assert_eq!(outgoing.len(), incoming.len());
        let done = self.left == 0;
        out.extend(outgoing.iter().zip(incoming).map(
            |(a, b)| {
                if done { *b } else { 0.5 * (a + b) }
            },
        ));
        self.left = self.left.saturating_sub(outgoing.len() / 2);
    }

    fn is_done(&self) -> bool {
        self.left == 0
    }
}

fn transcode() -> OpenOptions {
    OpenOptions {
        mode: Mode::Transcode,
        ..OpenOptions::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_reader_continues_with_the_spliced_pipeline() {
    let server = Server::fixtures().await;
    let engine = engine();
    let source = || server.source("tone.wav", Container::Wav);
    let mut first = engine.open(source(), transcode()).await.unwrap();
    let handle = first.handle.clone();
    let mut consumer = Consumer::new(first.input, handle.clone()).await;
    // Hand over when one second of the first track is left.
    let mut audio = consumer.take(2.0).await;

    let next = engine.prepare(source(), transcode()).await.unwrap();
    let Ok((second, mut events)) = handle.splice(next, Box::new(Average { left: 48_000 })) else {
        panic!("both sides decode, so they can be blended");
    };
    consumer.follow(second.clone());
    audio.extend(consumer.rest().await);

    // Two three second tracks overlapping by one second.
    let length = seconds(&audio);
    assert!((length - 5.0).abs() < 0.15, "{length}");
    assert_tone(&audio, 0.3, 440.0);
    assert_tone(&audio, 4.3, 1320.0);
    assert!((second.position().as_secs_f64() - 3.0).abs() < 0.12);

    let old = drain_events(&mut first.events);
    assert!(
        old.iter()
            .any(|e| matches!(e, PipelineEvent::Finished { .. })),
        "{old:?}"
    );
    let new = drain_events(&mut events);
    assert_eq!(new[0], PipelineEvent::Started, "{new:?}");
    assert!(matches!(new[1], PipelineEvent::Finished { .. }), "{new:?}");

    handle.closed().await;
    second.closed().await;
    assert_eq!(engine.active_pipelines(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cue_is_reported_once_and_unused_pipelines_are_released() {
    let server = Server::fixtures().await;
    let engine = engine();
    let source = || server.source("tone.wav", Container::Wav);
    let mut pipeline = engine.open(source(), transcode()).await.unwrap();
    let handle = pipeline.handle.clone();
    handle.set_cue(Some(Duration::from_secs(1)));
    let unused = engine.prepare(source(), transcode()).await.unwrap();
    drop(unused);

    let audio = Consumer::new(pipeline.input, handle.clone())
        .await
        .rest()
        .await;
    assert!((seconds(&audio) - 3.0).abs() < 0.12);
    let events = drain_events(&mut pipeline.events);
    let reached = events
        .iter()
        .filter(|e| **e == PipelineEvent::Reached)
        .count();
    assert_eq!(reached, 1, "{events:?}");

    // An ended pipeline hands the next one back instead of swallowing it.
    let late = engine.prepare(source(), transcode()).await.unwrap();
    assert!(handle.splice(late, Box::new(Average { left: 0 })).is_err());
    handle.closed().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while engine.active_pipelines() != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("every decode thread exits");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_splice_can_wait_for_a_position() {
    let server = Server::fixtures().await;
    let engine = engine();
    let source = || server.source("tone.wav", Container::Wav);
    let first = engine.open(source(), transcode()).await.unwrap();
    let handle = first.handle.clone();
    let mut consumer = Consumer::new(first.input, handle.clone()).await;
    let mut audio = consumer.take(0.5).await;

    let next = engine.prepare(source(), transcode()).await.unwrap();
    let mixer = Box::new(Average { left: 48_000 });
    let Ok((second, _events)) = handle.splice_at(next, mixer, Duration::from_secs(2)) else {
        panic!("both sides decode, so they can be blended");
    };
    // Still paced by the first pipeline until the splice is due.
    audio.extend(consumer.take(1.5).await);
    consumer.follow(second.clone());
    audio.extend(consumer.rest().await);

    // Spliced at two seconds although asked for much earlier.
    let length = seconds(&audio);
    assert!((length - 5.0).abs() < 0.15, "{length}");
    assert_tone(&audio, 1.5, 880.0);
    assert!((second.position().as_secs_f64() - 3.0).abs() < 0.12);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prepared_pipeline_can_be_read_ahead_and_rewound() {
    let server = Server::fixtures().await;
    let engine = engine();
    let source = server.source("tone.wav", Container::Wav);
    let prepared = engine.prepare(source, transcode()).await.unwrap();

    // More than is ever buffered, and more than the track holds.
    let mut ahead = Vec::new();
    prepared
        .read_ahead(10 * 48_000, |samples| ahead.extend_from_slice(samples))
        .await;
    let frames = ahead.len() / 2;
    assert!((3 * 48_000..3 * 48_000 + 960).contains(&frames), "{frames}");

    prepared.seek(Duration::from_secs(1)).await.unwrap();
    let pipeline = prepared.into_pipeline();
    let audio = Consumer::new(pipeline.input, pipeline.handle.clone())
        .await
        .rest()
        .await;
    assert!((seconds(&audio) - 2.0).abs() < 0.12, "{}", seconds(&audio));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encoded_audio_is_never_blended() {
    let server = Server::fixtures().await;
    let engine = engine();
    let source = || server.source("tone.wav", Container::Wav);
    let encoded = || OpenOptions {
        encode: Some(128_000),
        ..transcode()
    };
    for (first, next) in [(encoded(), transcode()), (transcode(), encoded())] {
        let first = engine.open(source(), first).await.unwrap();
        let next = engine.prepare(source(), next).await.unwrap();
        let mixer = Box::new(Average { left: 48_000 });
        assert!(first.handle.splice(next, mixer).is_err());
    }
}
