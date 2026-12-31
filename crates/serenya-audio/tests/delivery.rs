//! Transport failures, safety limits, HLS and lifecycle.

use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeEncrypt, KeyIvInit};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use flate2::Compression;
use flate2::write::GzEncoder;
use resonare::{Container, MediaSource, ProviderId};
use serenya_audio::{AudioError, Engine, EngineConfig, OpenOptions, PipelineEvent};
use serenya_testkit::audio::*;
use songbird::input::{Input, LiveInput};

fn plain() -> OpenOptions {
    OpenOptions::default()
}

async fn webm_server(shape: impl Fn(&Request, Reply) -> Reply + Send + Sync + 'static) -> Server {
    // Cues at the front, as streaming services serve them, so opening reads
    // front to back and injected faults hit the transfer under test.
    let data = fixture("tone_cues_front.webm");
    Server::start(move |request| shape(request, Reply::ranged(&data, request))).await
}

async fn open_error(engine: &Engine, server: &Server) -> AudioError {
    let source = server.source("a.webm", Container::WebM);
    match engine.open(source, plain()).await {
        Ok(_) => panic!("open unexpectedly succeeded"),
        Err(e) => e,
    }
}

/// Consumes everything and returns the audio with the final event.
async fn play(engine: &Engine, server: &Server) -> (f64, PipelineEvent, u64) {
    let source = server.source("a.webm", Container::WebM);
    let mut pipeline = engine.open(source, plain()).await.unwrap();
    let handle = pipeline.handle.clone();
    let audio = Consumer::new(pipeline.input, handle.clone())
        .await
        .rest()
        .await;
    let last = drain_events(&mut pipeline.events).pop().unwrap();
    (seconds(&audio), last, handle.reconnects())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumes_from_the_current_offset_after_disconnects() {
    // Regression: a premature connection end must not look like end-of-track.
    let server = webm_server(|request, mut reply| {
        if request.hit < 4 {
            reply.cut_after = Some(5_000);
        }
        reply
    })
    .await;
    let (length, last, reconnects) = play(&engine(), &server).await;
    assert!((length - 3.0).abs() < 0.1, "{length}");
    assert!(matches!(last, PipelineEvent::Finished { .. }), "{last:?}");
    assert_eq!(reconnects, 4);
    let offsets: Vec<u64> = server
        .log
        .lock()
        .unwrap()
        .iter()
        .filter_map(|r| r.range.map(|r| r.0))
        .collect();
    assert_eq!(offsets[..5], [0, 5_000, 10_000, 15_000, 20_000]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_that_never_completes_fails_instead_of_ending() {
    // Everything past 12000 bytes comes back as zero bytes.
    let server = webm_server(|request, mut reply| {
        let first = request.range.map_or(0, |r| r.0) as usize;
        reply.cut_after = Some(12_000usize.saturating_sub(first));
        reply
    })
    .await;
    let (length, last, _) = play(&engine(), &server).await;
    assert!(length < 2.5, "{length}");
    let PipelineEvent::Failed { error, position } = last else {
        panic!("{last:?}");
    };
    assert!(
        matches!(
            error,
            AudioError::Truncated {
                received: 12_000,
                ..
            }
        ),
        "{error:?}"
    );
    assert!(position < Duration::from_millis(2_500));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forbidden_and_gone_are_typed() {
    let engine = engine();
    for (status, expected) in [
        (403, AudioError::Forbidden),
        (410, AudioError::Gone),
        (404, AudioError::HttpStatus(404)),
    ] {
        let server = Server::start(move |_| Reply::status(status)).await;
        let error = open_error(&engine, &server).await;
        assert_eq!(error, expected);
        // Not retried.
        assert_eq!(server.log.lock().unwrap().len(), 1);
    }
    assert_eq!(engine.active_pipelines(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forbidden_mid_stream_fails_at_the_position_reached() {
    let server = webm_server(|request, mut reply| {
        if request.hit > 0 {
            return Reply::status(403);
        }
        reply.cut_after = Some(14_000);
        reply
    })
    .await;
    let (length, last, _) = play(&engine(), &server).await;
    let PipelineEvent::Failed { error, position } = last else {
        panic!("{last:?}");
    };
    assert_eq!(error, AudioError::Forbidden);
    assert!(length > 1.0 && length < 2.7, "{length}");
    assert!((position.as_secs_f64() - length).abs() < 0.1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_server_errors_are_retried() {
    let server = webm_server(|request, reply| {
        if request.hit < 2 {
            Reply::status(503)
        } else {
            reply
        }
    })
    .await;
    let (length, last, reconnects) = play(&engine(), &server).await;
    assert!((length - 3.0).abs() < 0.1);
    assert!(matches!(last, PipelineEvent::Finished { .. }));
    assert_eq!(reconnects, 2);
}

/// The first retry once waited 200 ms, all of it heard as silence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_server_error_is_overcome_at_once() {
    let engine = Engine::new(EngineConfig {
        allow_private_network: true,
        ..EngineConfig::default()
    })
    .unwrap();
    let mut opened = Vec::new();
    for _ in 0..5 {
        let server = webm_server(|request, reply| match request.hit {
            0 => Reply::status(503),
            _ => reply,
        })
        .await;
        let source = server.source("a.webm", Container::WebM);
        let asked = Instant::now();
        let pipeline = engine.open(source, plain()).await.unwrap();
        opened.push(asked.elapsed());
        assert_eq!(pipeline.handle.reconnects(), 1);
    }
    opened.sort();
    assert!(opened[2] < Duration::from_millis(150), "{opened:?}");
}

/// YouTube sends what is asked for in larger pieces at about twice the speed it
/// plays at, so that a video of a day took 14 s to open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_youtube_stream_is_asked_for_in_pieces() {
    const PIECE: u64 = 10 << 20;
    // A minute of silence, 11.5 MB.
    let frames = 60 * 48_000u32;
    let mut data = Vec::new();
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(36 + frames * 4).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    data.extend_from_slice(&48_000u32.to_le_bytes());
    data.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
    data.extend_from_slice(b"\x04\0\x10\0data");
    data.extend_from_slice(&(frames * 4).to_le_bytes());
    data.resize(data.len() + frames as usize * 4, 0);
    let server = Server::start(move |request| Reply::ranged(&data, request)).await;
    let engine = engine();
    for (provider, in_pieces) in [(ProviderId::YouTube, true), (ProviderId::Direct, false)] {
        server.log.lock().unwrap().clear();
        let mut source = server.source("a.wav", Container::Wav);
        source.provider = provider;
        let mut pipeline = engine.open(source, plain()).await.unwrap();
        let handle = pipeline.handle.clone();
        let audio = Consumer::new(pipeline.input, handle.clone())
            .await
            .rest()
            .await;
        let last = drain_events(&mut pipeline.events).pop().unwrap();
        assert!(matches!(last, PipelineEvent::Finished { .. }), "{last:?}");
        assert!((seconds(&audio) - 60.0).abs() < 0.1, "{}", seconds(&audio));
        assert_eq!(handle.reconnects(), 0, "a further piece is no fault");
        let log = server.log.lock().unwrap();
        let small = |r: &Request| {
            r.range
                .is_some_and(|(first, last)| last.is_some_and(|last| last - first < PIECE))
        };
        assert_eq!(log.iter().all(small), in_pieces, "{log:?}");
        assert!(
            log.iter()
                .any(|r| r.range.is_some_and(|(at, _)| at == PIECE))
                || !in_pieces
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn works_without_range_support() {
    let data = fixture("tone.webm");
    let server = Server::start(move |_| Reply::ok(data.clone())).await;
    let engine = engine();
    let options = OpenOptions {
        start: Duration::from_secs(2),
        ..plain()
    };
    let pipeline = engine
        .open(server.source("a.webm", Container::WebM), options)
        .await
        .unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    assert_tone(&consumer.take(0.5).await, 0.05, 1320.0);
    handle.seek(Duration::ZERO).await.unwrap();
    assert_tone(&consumer.take(0.5).await, 0.05, 440.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_destinations_are_blocked_by_default() {
    let server = Server::fixtures().await;
    let engine = Engine::new(EngineConfig::default()).unwrap();
    for url in [
        format!("{}/tone.webm", server.base),
        "http://localhost/a.webm".to_owned(),
        "file:///etc/passwd".to_owned(),
    ] {
        let mut source = server.source("tone.webm", Container::WebM);
        source.url = url;
        assert!(matches!(
            engine.open(source.clone(), plain()).await,
            Err(AudioError::Blocked(_))
        ));
        assert!(matches!(
            engine.verify_delivery(&source).await,
            Err(AudioError::Blocked(_))
        ));
    }
    assert!(server.log.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hls_segment_urls_are_guarded_too() {
    let server = Server::start(|_| {
        Reply::ok(b"#EXTM3U\n#EXTINF:1,\nfile:///etc/passwd\n#EXT-X-ENDLIST\n".to_vec())
    })
    .await;
    let source = server.source("a.m3u8", Container::Unknown);
    assert!(matches!(
        engine().open(source, plain()).await,
        Err(AudioError::Blocked(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_sources_are_not_fetched() {
    let server = Server::fixtures().await;
    let mut source = server.source("tone.webm", Container::WebM);
    source.expires_at = Some(SystemTime::now() - Duration::from_secs(1));
    assert!(matches!(
        engine().open(source, plain()).await,
        Err(AudioError::Expired)
    ));
    assert!(server.log.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_stream_yields_silence_without_blocking() {
    let server = webm_server(|_, mut reply| {
        reply.cut_after = Some(9_000);
        reply.stall = true;
        reply
    })
    .await;
    let engine = engine();
    let pipeline = engine
        .open(server.source("a.webm", Container::WebM), plain())
        .await
        .unwrap();
    let handle = pipeline.handle.clone();
    let Input::Live(LiveInput::Raw(mut stream), _) = pipeline.input else {
        panic!("raw input expected");
    };
    let slowest = tokio::task::spawn_blocking(move || {
        let mut buffer = [0u8; 7_680];
        let mut slowest = Duration::ZERO;
        // Five seconds of audio requested from under three seconds delivered.
        for _ in 0..300 {
            let started = Instant::now();
            let read = stream.input.read(&mut buffer).unwrap();
            slowest = slowest.max(started.elapsed());
            assert!(read > 0, "silence expected, not end of stream");
        }
        slowest
    })
    .await
    .unwrap();
    assert!(slowest < Duration::from_millis(100), "{slowest:?}");
    assert!(handle.underruns() > 100);
    assert!(handle.position() < Duration::from_millis(1_500));
    // The input was dropped with the closure: the pipeline must wind down.
    tokio::time::timeout(Duration::from_secs(5), handle.closed())
        .await
        .expect("decode thread must exit");
    assert_eq!(engine.active_pipelines(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_and_cancelled_open_release_threads() {
    let engine = engine();
    let silent = Server::start(|_| Reply {
        silent: true,
        ..Reply::status(200)
    })
    .await;
    let source = silent.source("a.webm", Container::WebM);
    let attempt = engine.open(source, plain());
    assert!(
        tokio::time::timeout(Duration::from_millis(200), attempt)
            .await
            .is_err()
    );
    // A transfer stalled mid-body is interrupted by `stop` as well.
    let stalled = webm_server(|_, mut reply| {
        reply.cut_after = Some(9_000);
        reply.stall = true;
        reply
    })
    .await;
    let pipeline = engine
        .open(stalled.source("a.webm", Container::WebM), plain())
        .await
        .unwrap();
    pipeline.handle.stop();
    tokio::time::timeout(Duration::from_secs(5), pipeline.handle.closed())
        .await
        .expect("stop must interrupt network waits");
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.active_pipelines() != 0 {
        assert!(Instant::now() < deadline, "leaked decode thread");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delivery_and_decoding_are_checked_separately() {
    let report = serenya_audio::self_test().unwrap();
    assert!(report.encoded_packets >= 15);
    assert!(report.decoded_frames >= 18_000);

    let server = Server::fixtures().await;
    let engine = engine();
    let report = engine
        .verify_delivery(&server.source("tone.m4a", Container::Mp4))
        .await
        .unwrap();
    assert!(report.seekable && report.decoded_frames > 0 && report.bytes_received > 0);
    assert_eq!(report.codec, resonare::Codec::Aac);
    assert_eq!(report.sample_rate, 44_100);

    let refused = Server::start(|_| Reply::status(403)).await;
    let error = engine
        .verify_delivery(&refused.source("a.webm", Container::WebM))
        .await
        .unwrap_err();
    assert!(error.is_delivery());

    let garbage = Server::start(|r| Reply::ranged(&[7u8; 4_000], r)).await;
    let error = engine
        .verify_delivery(&garbage.source("a.webm", Container::WebM))
        .await
        .unwrap_err();
    assert!(!error.is_delivery(), "{error:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hls_master_playlist_and_encryption() {
    let server = Server::start(|request| match request.path.as_str() {
        "/master.m3u8" => Reply::ok(
            b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=40000,CODECS=\"mp4a.40.2\"\nhls_ts/index.m3u8\n"
                .to_vec(),
        ),
        "/secret.m3u8" => Reply::ok(
            b"#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"k\"\n#EXTINF:1,\na.ts\n#EXT-X-ENDLIST\n"
                .to_vec(),
        ),
        path => Reply::ranged(&fixture(&path[1..]), request),
    })
    .await;
    let engine = engine();
    let pipeline = engine
        .open(server.source("master.m3u8", Container::Unknown), plain())
        .await
        .unwrap();
    let duration = pipeline.handle.duration().unwrap().as_secs_f64();
    assert!((duration - 3.04).abs() < 0.05, "{duration}");
    let audio = Consumer::new(pipeline.input, pipeline.handle)
        .await
        .rest()
        .await;
    assert_tone(&audio, 2.3, 1320.0);

    let error = engine
        .open(server.source("secret.m3u8", Container::Unknown), plain())
        .await
        .err()
        .unwrap();
    assert!(matches!(error, AudioError::Unsupported(_)), "{error:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hls_refuses_another_range_than_it_asked_for() {
    let server = Server::start(|request| match request.path.as_str() {
        "/a.m3u8" => Reply::ok(
            b"#EXTM3U\n#EXTINF:1,\n#EXT-X-BYTERANGE:1880@188\nall.ts\n#EXT-X-ENDLIST\n".to_vec(),
        ),
        _ => {
            let mut reply = Reply::ok(fixture("hls_ts/seg0.ts")[..1880].to_vec());
            reply.status = 206;
            reply
                .headers
                .push(("Content-Range".into(), "bytes 0-1879/99999".into()));
            reply
        }
    })
    .await;
    let source = server.source("a.m3u8", Container::Unknown);
    let error = engine().open(source, plain()).await.err().unwrap();
    assert!(error.to_string().contains("another range"), "{error}");
}

/// `AES-128` segments, as niconico delivers them: the vector is the media
/// sequence number when the playlist names none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aes_128_hls_plays() {
    const KEY: [u8; 16] = [5; 16];
    let server = Server::start(|request| match request.path.as_str() {
        "/enc.m3u8" => {
            let mut playlist = String::from("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n");
            for i in 0..3 {
                playlist.push_str(&format!("#EXTINF:1,\nenc/{i}\n"));
            }
            playlist.push_str("#EXT-X-ENDLIST\n");
            Reply::ok(playlist.into_bytes())
        }
        "/key" => Reply::ok(KEY.to_vec()),
        path => {
            let index: u128 = path.trim_start_matches("/enc/").parse().unwrap();
            let clear = fixture(&format!("hls_ts/seg{index}.ts"));
            let mut data = clear.clone();
            data.resize(clear.len() / 16 * 16 + 16, 0);
            cbc::Encryptor::<aes::Aes128>::new(&KEY.into(), &index.to_be_bytes().into())
                .encrypt_padded::<Pkcs7>(&mut data, clear.len())
                .unwrap();
            Reply::ok(data)
        }
    })
    .await;
    let pipeline = engine()
        .open(server.source("enc.m3u8", Container::Unknown), plain())
        .await
        .unwrap();
    let audio = Consumer::new(pipeline.input, pipeline.handle)
        .await
        .rest()
        .await;
    assert_tone(&audio, 2.3, 1320.0);
}

/// Sound and picture alternate in the file, and only the sound is wanted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sound_of_a_video_is_read_over_one_connection() {
    let data = fixture("tone_video.mp4");
    let server = Server::start(move |request| Reply::ranged(&data, request)).await;
    let pipeline = engine()
        .open(server.source("a.mp4", Container::Mp4), plain())
        .await
        .unwrap();
    let audio = Consumer::new(pipeline.input, pipeline.handle.clone())
        .await
        .rest()
        .await;
    assert!((seconds(&audio) - 3.0).abs() < 0.12, "{}", seconds(&audio));
    assert_tone(&audio, 2.3, 1320.0);
    // One for the head, one that is there to stay, and not one per chunk.
    let requests = server.log.lock().unwrap().len();
    assert!(requests <= 3, "{requests} requests");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_hls_is_refreshed_until_it_ends() {
    let server = Server::start(|request| {
        if request.path != "/live.m3u8" {
            return Reply::ranged(&fixture(&request.path[1..]), request);
        }
        // One more segment on each reload.
        let count = (request.hit + 2).min(4);
        let mut playlist = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:1\n");
        for i in 0..count {
            playlist.push_str(&format!("#EXTINF:1,\nhls_ts/seg{i}.ts\n"));
        }
        if count == 4 {
            playlist.push_str("#EXT-X-ENDLIST\n");
        }
        Reply::ok(playlist.into_bytes())
    })
    .await;
    let mut pipeline = engine()
        .open(server.source("live.m3u8", Container::Unknown), plain())
        .await
        .unwrap();
    let handle = pipeline.handle.clone();
    assert!(handle.info().live);
    assert_eq!(handle.duration(), None);
    assert!(matches!(
        handle.seek(Duration::from_secs(1)).await,
        Err(AudioError::NotSeekable)
    ));
    let audio = Consumer::new(pipeline.input, handle).await.rest().await;
    assert!((seconds(&audio) - 3.0).abs() < 0.12, "{}", seconds(&audio));
    assert_tone(&audio, 2.3, 1320.0);
    assert!(matches!(
        drain_events(&mut pipeline.events).last(),
        Some(PipelineEvent::Finished { .. })
    ));
}

/// Before the programme and in the middle of it. The advertisements are
/// segments that the server refuses.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_advertisement_that_fails_does_not_end_live_hls() {
    let server = Server::start(|request| {
        if request.path == "/nowhere.ts" {
            return Reply::status(403);
        }
        if request.path != "/live.m3u8" {
            return Reply::ranged(&fixture(&request.path[1..]), request);
        }
        let mut playlist = String::from(
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n\
             #EXT-X-DATERANGE:ID=\"stitched-ad-1\",CLASS=\"twitch-stitched-ad\",DURATION=2.0\n",
        );
        let programme = ["ad", "ad", "0", "1", "ad", "2"];
        for name in &programme[..(2 + request.hit).min(programme.len())] {
            playlist.push_str(&match *name {
                "ad" => "#EXTINF:1,Amazon|12\nnowhere.ts\n".to_owned(),
                index => format!("#EXTINF:1,live\nhls_ts/seg{index}.ts\n"),
            });
        }
        if request.hit >= programme.len() {
            playlist.push_str("#EXT-X-ENDLIST\n");
        }
        Reply::ok(playlist.into_bytes())
    })
    .await;
    let engine = engine();
    let mut pipeline = engine
        .open(server.source("live.m3u8", Container::Unknown), plain())
        .await
        .unwrap();
    let audio = Consumer::new(pipeline.input, pipeline.handle.clone())
        .await
        .rest()
        .await;
    let events = drain_events(&mut pipeline.events);
    assert!(
        matches!(events.last(), Some(PipelineEvent::Finished { .. })),
        "{events:?}"
    );
    let played = seconds(&audio);
    assert!((2.8..3.3).contains(&played), "{played}");
}

/// A live playlist as Twitch has it: segments much shorter than the target it
/// names, each listed once it is over, for as long as `WINDOW` says.
/// `adverts` is when a break begins and ends, in segments. None of them is there.
async fn broadcast(adverts: &'static [(u64, u64)]) -> Server {
    broadcast_with("nowhere.ts", adverts).await
}

async fn broadcast_with(file: &'static str, adverts: &'static [(u64, u64)]) -> Server {
    const WINDOW: u64 = 15;
    let began = Instant::now();
    Server::start(move |request| {
        if request.path == "/nowhere.ts" {
            return Reply::status(403);
        }
        if request.path != "/live.m3u8" {
            let name = request.path.split('?').next().unwrap_or_default();
            return Reply::ranged(&fixture(&name[1..]), request);
        }
        // Some were there before anybody listened.
        let newest = began.elapsed().as_secs() + WINDOW;
        let first = newest - WINDOW;
        let mut playlist =
            format!("#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:{first}\n");
        let advert = |n: u64| adverts.iter().any(|(from, to)| (from..to).contains(&&n));
        if (first..newest).any(advert) {
            playlist.push_str("#EXT-X-DATERANGE:ID=\"a\",CLASS=\"twitch-stitched-ad\"\n");
        }
        for n in first..newest {
            playlist.push_str(&match advert(n) {
                true => format!("#EXTINF:1,Amazon|1\n{file}\n"),
                false => format!("#EXTINF:1,live\nhls_ts/seg{}.ts?{n}\n", n % 3),
            });
        }
        Reply::ok(playlist.into_bytes())
    })
    .await
}

/// More than a busy machine is late.
const STALL: Duration = Duration::from_millis(200);

/// Listens as the mixer does, one packet every 20 ms, and returns in which
/// seconds there was nothing to hear.
async fn gaps(server: &Server, listen: u64) -> (Vec<u64>, Vec<bool>) {
    gaps_of(server.source("live.m3u8", Container::Unknown), listen).await
}

async fn gaps_of(source: MediaSource, listen: u64) -> (Vec<u64>, Vec<bool>) {
    // With the buffers of the bot.
    let engine = Engine::new(EngineConfig {
        allow_private_network: true,
        ..EngineConfig::default()
    })
    .unwrap();
    let (tell, mut adverts) = tokio::sync::watch::channel(false);
    let told = tokio::spawn(async move {
        let mut told = Vec::new();
        while adverts.changed().await.is_ok() {
            told.push(*adverts.borrow());
        }
        told
    });
    let engine = engine.telling(tell);
    let options = OpenOptions {
        encode: Some(128_000),
        ..plain()
    };
    let pipeline = engine.open(source, options).await.unwrap();
    let handle = pipeline.handle.clone();
    let mut heard = Consumer::new(pipeline.input, handle.clone()).await;
    let mut due = Instant::now();
    let mut missed = Vec::new();
    let mut before = 0;
    for step in 0..listen * 50 {
        tokio::time::sleep_until(due.into()).await;
        // The machine stood still, and the server with it. What a broadcast had
        // in that time cannot have been fetched, so it is not asked for at once.
        let late = due.elapsed();
        if late > STALL {
            due += late;
        }
        due += Duration::from_millis(20);
        heard.due().await.expect("it goes on");
        let now = handle.underruns();
        if now > before && missed.last() != Some(&(step / 50)) {
            missed.push(step / 50);
        }
        before = now;
    }
    handle.stop();
    drop((heard, engine));
    (missed, told.await.unwrap())
}

/// Regression: at the end of what was listed it waited for half the target,
/// longer than a segment and than what was queued.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_hls_with_short_segments_has_no_gaps() {
    let server = broadcast(&[]).await;
    assert_eq!(gaps(&server, 20).await, (vec![], vec![]));
}

/// Regression: what lets a stream be opened ends after twenty minutes at Twitch,
/// and the stream was opened again then, with an advertisement.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_hls_goes_on_after_the_right_to_open_it_ends() {
    let server = broadcast(&[]).await;
    let mut source = server.source("live.m3u8", Container::Unknown);
    source.expires_at = Some(SystemTime::now() + Duration::from_secs(4));
    assert_eq!(gaps_of(source, 15).await, (vec![], vec![]));
}

/// A broadcast that is being recorded: all of it is listed, for `OLD` segments
/// already, and one more every second until `over` have come.
async fn recorded(over: u64) -> (Server, Arc<AtomicU64>) {
    const OLD: u64 = 9000;
    let oldest = Arc::new(AtomicU64::new(u64::MAX));
    let asked = oldest.clone();
    let began = Instant::now();
    let server = Server::start(move |request| {
        if request.path != "/live.m3u8" {
            let (name, n) = request.path.split_once('?').unwrap();
            asked.fetch_min(n.parse().unwrap(), Ordering::Relaxed);
            return Reply::ranged(&fixture(&name[1..]), request);
        }
        let more = began.elapsed().as_secs().min(over);
        let mut playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n\
                            #EXT-X-PLAYLIST-TYPE:EVENT\n#EXT-X-MEDIA-SEQUENCE:0\n"
            .to_owned();
        for n in 0..OLD + more {
            playlist.push_str(&format!("#EXTINF:1,\nhls_ts/seg{}.ts?{n}\n", n % 3));
        }
        if more == over {
            playlist.push_str("#EXT-X-ENDLIST\n");
        }
        let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
        packed.write_all(playlist.as_bytes()).unwrap();
        let mut reply = Reply::ok(packed.finish().unwrap());
        let encoding = ("Content-Encoding".to_owned(), "gzip".to_owned());
        reply.headers.push(encoding);
        reply
    })
    .await;
    (server, oldest)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_recording_of_a_broadcast_is_heard_from_its_end_on() {
    let (server, oldest) = recorded(1000).await;
    assert_eq!(gaps(&server, 12).await, (vec![], vec![]));
    let oldest = oldest.load(Ordering::Relaxed);
    assert!((8996..9000).contains(&oldest), "{oldest}");
}

/// Regression: what a new list named was fetched when it was to be heard, which
/// a server that takes longer than what is queued lasts made a gap.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_segment_of_live_hls_is_there_before_it_is_needed() {
    let began = Instant::now();
    let server = Server::start(move |request| {
        if request.path != "/live.m3u8" {
            let whole: Vec<u8> = (0..3)
                .flat_map(|n| fixture(&format!("hls_ts/seg{n}.ts")))
                .collect();
            let trickle = Some((whole.len().div_ceil(4), Duration::from_millis(400)));
            return Reply {
                trickle,
                ..Reply::ok(whole)
            };
        }
        let first = began.elapsed().as_secs() / 3;
        let mut playlist =
            format!("#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-MEDIA-SEQUENCE:{first}\n");
        for n in first..first + 4 {
            playlist.push_str(&format!("#EXTINF:3,\n{n}.ts\n"));
        }
        Reply::ok(playlist.into_bytes())
    })
    .await;
    assert_eq!(gaps(&server, 25).await, (vec![], vec![]));
}

/// Its address was found while it went on, and is used once it is over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broadcast_that_is_over_is_not_heard_from_its_beginning() {
    let (server, oldest) = recorded(0).await;
    let source = server.source("live.m3u8", Container::Unknown);
    let options = OpenOptions {
        live: true,
        ..plain()
    };
    let pipeline = engine().open(source, options).await.unwrap();
    let audio = Consumer::new(pipeline.input, pipeline.handle)
        .await
        .rest()
        .await;
    assert!((2.5..3.5).contains(&seconds(&audio)), "{}", seconds(&audio));
    assert_eq!(oldest.load(Ordering::Relaxed), 8997);
}

/// Regression: after an advertisement every segment was heard as soon as it was
/// listed, so that the next one was always late.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_hls_goes_on_without_gaps_after_an_advertisement() {
    // Only advertisements at first, and the programme three seconds later.
    let server = broadcast(&[(0, 18)]).await;
    assert_eq!(gaps(&server, 15).await, (vec![], vec![true, false]));
}

/// It is of another kind than the programme, and heard at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_advertisement_that_cannot_be_avoided_is_heard() {
    let server = broadcast_with("hls_other/seg.ts", &[(0, 20)]).await;
    let began = Instant::now();
    let (missed, told) = gaps(&server, 20).await;
    assert!(began.elapsed() < Duration::from_secs(23), "it began late");
    // The programme may begin after a single silence.
    let whole = missed.windows(2).all(|pair| pair[0] + 1 == pair[1]);
    assert!(whole && missed.len() <= 3, "{missed:?}");
    assert_eq!(told, [true, false]);
}

/// One in the middle is over before what was fetched is, or a single silence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_advertisement_in_the_middle_of_live_hls_is_one_silence_at_most() {
    let (short, long) = (broadcast(&[(15, 20)]).await, broadcast(&[(15, 33)]).await);
    let (short, (missed, told)) = tokio::join!(gaps(&short, 20), gaps(&long, 35));
    assert_eq!(short, (vec![], vec![true, false]));
    let whole = missed.windows(2).all(|pair| pair[0] + 1 == pair[1]);
    assert!(whole && (2..12).contains(&missed.len()), "{missed:?}");
    assert_eq!(told, [true, false]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hls_segment_refusal_is_typed() {
    let server = Server::start(|request| {
        if request.path.ends_with("seg2.ts") {
            return Reply::status(403);
        }
        Reply::ranged(&fixture(&request.path[1..]), request)
    })
    .await;
    let mut pipeline = engine()
        .open(
            server.source("hls_ts/index.m3u8", Container::Unknown),
            plain(),
        )
        .await
        .unwrap();
    let audio = Consumer::new(pipeline.input, pipeline.handle)
        .await
        .rest()
        .await;
    assert!(seconds(&audio) > 1.5 && seconds(&audio) < 2.2);
    assert!(matches!(
        drain_events(&mut pipeline.events).last(),
        Some(PipelineEvent::Failed {
            error: AudioError::Forbidden,
            ..
        })
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hls_without_audio_is_given_up_early() {
    // Regression: segments that held no audio were fetched one after the
    // other to the end of the playlist, or for ever when live.
    let server = Server::start(|request| {
        if request.path.ends_with(".m3u8") {
            let mut playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n".to_owned();
            for index in 0..200 {
                playlist.push_str(&format!("#EXTINF:1,\nnull{index}.ts\n"));
            }
            playlist.push_str("#EXT-X-ENDLIST\n");
            return Reply::ok(playlist.into_bytes());
        }
        // Transport stream packets that carry nothing.
        let mut packet = [0xff; 188];
        packet[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
        Reply::ok(packet.repeat(10))
    })
    .await;
    let opened = engine()
        .open(server.source("a.m3u8", Container::Unknown), plain())
        .await;
    let error = opened.err().expect("there is nothing to play");
    assert!(matches!(error, AudioError::Unsupported(_)), "{error:?}");
    let requests = server.log.lock().unwrap().len();
    assert!(requests < 20, "{requests} requests for nothing");
}
