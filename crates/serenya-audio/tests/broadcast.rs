//! Broadcasts have no end: they go on after a break, without a thread waiting.

use std::time::{Duration, Instant};

use resonare::{Container, Delivery, MediaSource};
use serenya_audio::{AudioError, Mode, OpenOptions, PipelineEvent};
use serenya_testkit::audio::*;

/// Sends the fixture once per connection and then leaves, `times` times over.
async fn station(name: &'static str, times: usize) -> Server {
    let mut audio = fixture(name);
    if name.ends_with(".aac") {
        name_mpeg_2(&mut audio);
    }
    Server::start(move |request| {
        assert_eq!(request.range, None, "a broadcast has no offsets");
        if request.hit >= times {
            return Reply::status(404);
        }
        let mut reply = Reply::ok(with_title(&audio, &format!("Song {}", request.hit / 2)));
        reply.headers = vec![("icy-metaint".into(), ICY_INTERVAL.to_string())];
        reply
    })
    .await
}

/// Many stations give their ADTS frames the MPEG-2 form of the header.
fn name_mpeg_2(adts: &mut [u8]) {
    let mut at = 0;
    while at < adts.len() {
        assert_eq!(adts[at..at + 2], [0xff, 0xf1]);
        adts[at + 1] = 0xf9;
        let length = [adts[at + 3] & 3, adts[at + 4], adts[at + 5]];
        at += usize::from(length[0]) << 11
            | usize::from(length[1]) << 3
            | usize::from(length[2] >> 5);
    }
}

fn broadcast(server: &Server, container: Container) -> MediaSource {
    let mut source = server.source("live", container);
    source.delivery = Delivery::Broadcast;
    source.seekable = false;
    source
}

async fn goes_on(name: &'static str, container: Container, mode: Mode) {
    let (engine, server) = (engine(), station(name, 4).await);
    let options = OpenOptions {
        mode,
        encode: Some(96_000),
        ..OpenOptions::default()
    };
    let mut pipeline = engine
        .open(broadcast(&server, container), options)
        .await
        .unwrap();
    let info = pipeline.handle.info();
    assert!(info.live && !info.seekable && info.duration.is_none());
    assert_eq!(info.mode == Mode::Passthrough, mode == Mode::Passthrough);
    let seek = pipeline.handle.seek(Duration::from_secs(1)).await;
    assert_eq!(seek, Err(AudioError::NotSeekable));
    let audio = Consumer::new(pipeline.input, pipeline.handle.clone())
        .await
        .rest()
        .await;
    // Four connections of three seconds, with little lost where they meet.
    let played = seconds(&audio);
    assert!((11.5..12.5).contains(&played), "{name}: {played}");
    // The fixture rises after each second.
    for (at, tone) in [(0.3, 440.0), (4.3, 880.0), (8.3, 1320.0), (9.4, 440.0)] {
        assert_tone(&audio, at, tone);
    }
    let events = drain_events(&mut pipeline.events);
    let titles: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            PipelineEvent::Title(title) => Some(title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(titles, ["Song 0", "Song 1"], "{name}");
    // It is given up in the end, and as a failure: nothing here has finished.
    assert!(
        matches!(
            events.last(),
            Some(PipelineEvent::Failed {
                error: AudioError::HttpStatus(404),
                ..
            })
        ),
        "{events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mp3_broadcast_goes_on_after_a_break() {
    goes_on("tone.mp3", Container::Mp3, Mode::Transcode).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_aac_broadcast_goes_on_after_a_break() {
    goes_on("tone.aac", Container::Aac, Mode::Transcode).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_opus_broadcast_is_passed_on_after_a_break() {
    goes_on("tone.opus", Container::Ogg, Mode::Passthrough).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_thread_waits_for_a_silent_broadcaster() {
    let audio = fixture("tone.mp3");
    let server = Server::start(move |request| match request.hit {
        0 => Reply::ok(audio.clone()),
        _ => Reply {
            silent: true,
            ..Reply::default()
        },
    })
    .await;
    let engine = engine();
    let pipeline = engine
        .open(broadcast(&server, Container::Mp3), OpenOptions::default())
        .await
        .unwrap();
    let mut consumer = Consumer::new(pipeline.input, pipeline.handle.clone()).await;
    consumer.take(2.5).await;
    let started = Instant::now();
    while engine.decode_threads() > 0 || server.log.lock().unwrap().len() < 2 {
        assert!(started.elapsed() < Duration::from_secs(8), "a thread waits");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(engine.active_pipelines(), 1);
    drop(consumer);
    pipeline.handle.stop();
    while engine.active_pipelines() > 0 {
        assert!(started.elapsed() < Duration::from_secs(8), "still open");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
