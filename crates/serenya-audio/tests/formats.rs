//! Decoding, passthrough, seeking and position accounting per format.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use futures_util::poll;
use resonare::Container;
use serenya_audio::{Mode, OpenOptions, PipelineEvent};
use serenya_testkit::audio::*;

const FILES: [(&str, Container); 26] = [
    ("tone.webm", Container::WebM),
    ("tone_40ms.webm", Container::WebM),
    ("tone_vorbis.webm", Container::WebM),
    ("tone.opus", Container::Ogg),
    ("tone_vorbis.ogg", Container::Ogg),
    ("tone_flac.ogg", Container::Ogg),
    ("tone.m4a", Container::Mp4),
    ("tone_moov_end.m4a", Container::Mp4),
    ("tone_frag.m4a", Container::Mp4),
    ("tone_he.m4a", Container::Mp4),
    ("tone_he_v2.m4a", Container::Mp4),
    ("tone_he_frag.m4a", Container::Mp4),
    ("tone.mp3", Container::Mp3),
    ("tone.aac", Container::Aac),
    ("tone.flac", Container::Flac),
    ("tone.wav", Container::Wav),
    ("tone.mka", Container::WebM),
    ("tone_alac.m4a", Container::Mp4),
    ("tone.mp2", Container::Mp3),
    ("tone.aiff", Container::Aiff),
    ("tone.caf", Container::Caf),
    ("tone_adpcm.wav", Container::Wav),
    ("hls_ts/index.m3u8", Container::MpegTs),
    ("hls_fmp4/index.m3u8", Container::Mp4),
    ("hls_aac/index.m3u8", Container::Aac),
    ("hls_mp3/index.m3u8", Container::Mp3),
];

fn at(start: f64) -> OpenOptions {
    OpenOptions {
        start: Duration::from_secs_f64(start),
        ..OpenOptions::default()
    }
}

/// Decoded audio, and the same encoded again before it is queued.
const HANDED_OVER: [(Option<u32>, Mode); 2] =
    [(None, Mode::Transcode), (Some(128_000), Mode::Encode)];

/// Codec priming and padding that the container does not describe.
fn assert_near(actual: f64, expected: f64, what: &str) {
    // The frames of HE-AAC are twice as long.
    let slack = if what.contains("_he") { 0.18 } else { 0.12 };
    assert!(
        (actual - expected).abs() < slack,
        "{what}: {actual:.3}s, expected {expected:.3}s"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_format_decodes_completely() {
    let server = Server::fixtures().await;
    let engine = engine();
    for ((file, container), (encode, mode)) in FILES
        .into_iter()
        .flat_map(|file| HANDED_OVER.map(|how| (file, how)))
    {
        println!("{file} {mode:?}");
        let options = OpenOptions { encode, ..at(0.0) };
        let mut pipeline = engine
            .open(server.source(file, container), options)
            .await
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        let handle = pipeline.handle.clone();
        assert_eq!(handle.mode(), mode, "{file}");
        let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
        let audio = consumer.rest().await;
        assert_near(seconds(&audio), 3.0, file);
        assert_tone(&audio, 0.3, 440.0);
        assert_tone(&audio, 1.3, 880.0);
        assert_tone(&audio, 2.3, 1320.0);
        assert_near(handle.position().as_secs_f64(), 3.0, file);
        assert_eq!(handle.underruns(), 0, "{file}");
        let events = drain_events(&mut pipeline.events);
        assert_eq!(events[0], PipelineEvent::Started, "{file}");
        assert!(
            matches!(events[1], PipelineEvent::Finished { .. }),
            "{file}: {events:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn seek_at_open_lands_on_the_target() {
    let server = Server::fixtures().await;
    let engine = engine();
    for (file, container) in FILES {
        println!("{file}");
        let pipeline = engine
            .open(server.source(file, container), at(2.2))
            .await
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        let handle = pipeline.handle.clone();
        assert_near(handle.position().as_secs_f64(), 2.2, file);
        let audio = Consumer::new(pipeline.input, handle.clone())
            .await
            .rest()
            .await;
        assert_near(seconds(&audio), 0.8, file);
        assert_tone(&audio, 0.2, 1320.0);
        assert_near(handle.position().as_secs_f64(), 3.0, file);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_seek_moves_both_ways() {
    let server = Server::fixtures().await;
    let engine = engine();
    for ((file, container), (encode, mode)) in FILES
        .into_iter()
        .flat_map(|file| HANDED_OVER.map(|how| (file, how)))
    {
        println!("{file} {mode:?}");
        let options = OpenOptions { encode, ..at(0.0) };
        let pipeline = engine
            .open(server.source(file, container), options)
            .await
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        let handle = pipeline.handle.clone();
        let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
        consumer.take(0.2).await;
        for (target, tone) in [(2.0, 1320.0), (0.0, 440.0), (1.0, 880.0)] {
            handle
                .seek(Duration::from_secs_f64(target))
                .await
                .unwrap_or_else(|e| panic!("{file} seek {target}: {e}"));
            assert_near(handle.position().as_secs_f64(), target, file);
            // songbird may hold part of one old packet.
            let audio = consumer.take(0.7).await;
            assert_tone(&audio, 0.1, tone);
            assert_near(handle.position().as_secs_f64(), target + 0.7, file);
        }
        let rest = consumer.rest().await;
        assert_near(seconds(&rest), 1.3, file);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opus_passes_through_in_20ms_packets() {
    let server = Server::fixtures().await;
    let engine = engine();
    for (file, container) in [
        ("tone.webm", Container::WebM),
        ("tone.opus", Container::Ogg),
    ] {
        let options = OpenOptions {
            mode: Mode::Passthrough,
            ..OpenOptions::default()
        };
        let mut pipeline = engine
            .open(server.source(file, container), options)
            .await
            .unwrap();
        let handle = pipeline.handle.clone();
        assert_eq!(handle.mode(), Mode::Passthrough, "{file}");
        assert!(matches!(
            handle.set_processor(Some(Box::new(Identity))),
            Err(serenya_audio::AudioError::NeedsRestart)
        ));
        let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
        let mut audio = Vec::new();
        while let Some((packet, samples)) = consumer.packet().await {
            assert_eq!(opus2::packet::get_nb_samples(&packet, 48_000).unwrap(), 960);
            audio.extend(samples);
        }
        assert_near(seconds(&audio), 3.0, file);
        assert_tone(&audio, 0.3, 440.0);
        assert_tone(&audio, 2.3, 1320.0);
        assert_near(handle.position().as_secs_f64(), 3.0, file);
        assert!(matches!(
            drain_events(&mut pipeline.events).last(),
            Some(PipelineEvent::Finished { .. })
        ));

        // Seeking stays in passthrough.
        let options = OpenOptions {
            mode: Mode::Passthrough,
            ..at(2.0)
        };
        let pipeline = engine
            .open(server.source(file, container), options)
            .await
            .unwrap();
        let handle = pipeline.handle.clone();
        let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
        let audio = consumer.take(0.5).await;
        assert_tone(&audio, 0.05, 1320.0);
        handle.seek(Duration::from_secs(1)).await.unwrap();
        let audio = consumer.take(0.6).await;
        assert_tone(&audio, 0.1, 880.0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incompatible_streams_fall_back_to_transcoding() {
    let server = Server::fixtures().await;
    let engine = engine();
    for (file, container) in [
        ("tone_40ms.webm", Container::WebM),
        ("tone_vorbis.ogg", Container::Ogg),
    ] {
        let options = OpenOptions {
            mode: Mode::Passthrough,
            ..OpenOptions::default()
        };
        let pipeline = engine
            .open(server.source(file, container), options)
            .await
            .unwrap();
        assert_eq!(pipeline.handle.mode(), Mode::Transcode, "{file}");
        let audio = Consumer::new(pipeline.input, pipeline.handle)
            .await
            .rest()
            .await;
        assert_near(seconds(&audio), 3.0, file);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_container_is_probed() {
    let server = Server::fixtures().await;
    let engine = engine();
    for file in ["tone.webm", "tone.m4a", "tone.mp3", "tone.aac", "tone.flac"] {
        let pipeline = engine
            .open(server.source(file, Container::Unknown), at(0.0))
            .await
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        let audio = Consumer::new(pipeline.input, pipeline.handle)
            .await
            .rest()
            .await;
        assert_near(seconds(&audio), 3.0, file);
    }
}

#[derive(Default)]
struct Identity;

impl serenya_audio::Processor for Identity {
    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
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

/// Drops every other frame: twice as fast, one octave up.
#[derive(Default)]
struct Double {
    odd: bool,
}

impl serenya_audio::Processor for Double {
    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        for frame in input.as_chunks::<2>().0 {
            if !self.odd {
                output.extend_from_slice(frame);
            }
            self.odd = !self.odd;
        }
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
async fn processor_maps_positions_and_can_be_swapped() {
    let server = Server::fixtures().await;
    let engine = engine();
    let source = server.source("tone.flac", Container::Flac);
    let options = OpenOptions {
        mode: Mode::Passthrough,
        processor: Some(Box::new(Double::default())),
        ..OpenOptions::default()
    };
    let pipeline = engine.open(source.clone(), options).await.unwrap();
    let handle = pipeline.handle.clone();
    assert_eq!(handle.mode(), Mode::Transcode);
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    let first = consumer.take(0.5).await;
    assert_tone(&first, 0.05, 880.0);
    assert_near(handle.position().as_secs_f64(), 1.0, "double speed");
    // A seek keeps the mapping.
    handle.seek(Duration::from_secs(2)).await.unwrap();
    let after = consumer.take(0.25).await;
    assert!((frequency(&after, 0.05) - 2640.0).abs() < 100.0);
    assert_near(handle.position().as_secs_f64(), 2.5, "after seek");
    let rest = consumer.rest().await;
    assert_near(seconds(&rest), 0.25, "remaining at double speed");
    assert_near(handle.position().as_secs_f64(), 3.0, "end");

    // Removing it on a running pipeline returns to normal speed.
    let options = OpenOptions {
        processor: Some(Box::new(Double::default())),
        ..OpenOptions::default()
    };
    let pipeline = engine.open(source, options).await.unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    consumer.take(0.1).await;
    handle.set_processor(None).unwrap();
    let audio = consumer.rest().await;
    // Normal speed once the buffered double-speed audio has played.
    let tail = seconds(&audio);
    assert_tone(&audio, tail - 0.5, 1320.0);
    assert!(tail > 2.0, "{tail}");
    assert_near(handle.position().as_secs_f64(), 3.0, "end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_releases_and_reopens() {
    let server = Server::fixtures().await;
    let engine = engine();
    let source = server.source("tone.webm", Container::WebM);
    let pipeline = engine.open(source.clone(), at(0.0)).await.unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    consumer.take(1.2).await;
    let checkpoint = handle.stop();
    assert_near(checkpoint.as_secs_f64(), 1.2, "checkpoint");
    handle.closed().await;
    assert_eq!(engine.active_pipelines(), 0);
    assert!(matches!(
        handle.seek(Duration::ZERO).await,
        Err(serenya_audio::AudioError::Stopped)
    ));
    drop(consumer);

    let options = OpenOptions {
        start: checkpoint,
        ..OpenOptions::default()
    };
    let pipeline = engine.open(source, options).await.unwrap();
    let audio = Consumer::new(pipeline.input, pipeline.handle)
        .await
        .rest()
        .await;
    assert_near(seconds(&audio), 1.8, "resumed");
}

/// Identity that records where in the track it was told it is.
struct Positions(std::sync::Arc<std::sync::Mutex<Vec<u64>>>);

impl serenya_audio::Processor for Positions {
    fn begin(&mut self, source_frame: u64) {
        self.0.lock().unwrap().push(source_frame);
    }
    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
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
async fn processor_is_told_the_track_position_at_the_start_and_after_seeks() {
    let server = Server::fixtures().await;
    let engine = engine();
    let source = server.source("tone.flac", Container::Flac);
    let begun = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let options = OpenOptions {
        start: Duration::from_secs(1),
        processor: Some(Box::new(Positions(begun.clone()))),
        ..OpenOptions::default()
    };
    let pipeline = engine.open(source, options).await.unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    consumer.take(0.1).await;
    handle.seek(Duration::from_secs(2)).await.unwrap();
    consumer.take(0.1).await;
    assert_eq!(*begun.lock().unwrap(), [48_000, 96_000]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_webm_without_cues_seeks_back_to_the_target() {
    // Without Cues symphonia can only read forward; a backward seek must not
    // carry on from where playback already is.
    const CUES: [u8; 4] = [0x1C, 0x53, 0xBB, 0x6B];
    let mut data = fixture("tone.webm");
    let mut renamed = 0;
    for at in 0..data.len() - CUES.len() {
        if data[at..at + CUES.len()] == CUES {
            data[at + 3] = 0x6A;
            renamed += 1;
        }
    }
    assert!(renamed > 0, "the fixture has no Cues to remove");
    let server = Server::start(move |request| Reply::ranged(&data, request)).await;
    let pipeline = engine()
        .open(server.source("a.webm", Container::WebM), at(0.0))
        .await
        .unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    consumer.take(2.2).await;
    for (target, tone) in [(0.0, 440.0), (1.0, 880.0), (2.0, 1320.0), (1.0, 880.0)] {
        handle.seek(Duration::from_secs_f64(target)).await.unwrap();
        assert_near(
            handle.position().as_secs_f64(),
            target,
            "position after seek",
        );
        let audio = consumer.take(0.7).await;
        assert_tone(&audio, 0.1, tone);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seek_between_frames_jumps_without_reading_from_the_start() {
    // Without a default frame duration symphonia lands on the frame after the
    // pre-rolled request; that is still before the target and must count as a
    // jump, not as a demuxer that cannot go back.
    const DEFAULT_DURATION: [u8; 3] = [0x23, 0xE3, 0x83];
    let mut data = fixture("tone.webm");
    let mut renamed = 0;
    for at in 0..data.len() - DEFAULT_DURATION.len() {
        if data[at..at + DEFAULT_DURATION.len()] == DEFAULT_DURATION {
            data[at + 2] = 0x84;
            renamed += 1;
        }
    }
    assert!(renamed > 0, "the fixture has no DefaultDuration to remove");
    let server = Server::start(move |request| Reply::ranged(&data, request)).await;
    let pipeline = engine()
        .open(server.source("a.webm", Container::WebM), at(0.0))
        .await
        .unwrap();
    let handle = pipeline.handle.clone();
    let mut consumer = Consumer::new(pipeline.input, handle.clone()).await;
    consumer.take(0.3).await;
    let before = server.log.lock().unwrap().len();
    handle.seek(Duration::from_secs_f64(2.37)).await.unwrap();
    assert_near(handle.position().as_secs_f64(), 2.37, "position after seek");
    let audio = consumer.take(0.4).await;
    assert_tone(&audio, 0.1, 1320.0);
    let from_start = server.log.lock().unwrap()[before..]
        .iter()
        .filter(|request| matches!(request.range, None | Some((0, _))))
        .count();
    assert_eq!(from_start, 0, "the seek reopened the stream from the start");
}

/// A mono 8 kHz WAV whose data chunk holds `bytes` bytes.
fn wav(bytes: u32) -> Vec<u8> {
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend([1, 0, 1, 0]);
    wav.extend(8_000u32.to_le_bytes());
    wav.extend(16_000u32.to_le_bytes());
    wav.extend([2, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    wav.resize(wav.len() + bytes as usize, 0);
    wav
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_without_any_audio_does_not_open() {
    let server = Server::start(|request| match request.path.as_str() {
        "/empty.wav" => Reply::ranged(&wav(0), request),
        // The two header pages, and no packet after them.
        _ => Reply::ranged(&headers_of(&fixture("tone.opus")), request),
    })
    .await;
    let engine = engine();
    for (path, container) in [
        ("empty.wav", Container::Wav),
        ("empty.opus", Container::Ogg),
    ] {
        let opened = engine
            .open(server.source(path, container), OpenOptions::default())
            .await;
        let error = opened.err().unwrap_or_else(|| panic!("{path} opened"));
        assert!(
            matches!(error, serenya_audio::AudioError::Decode(_)),
            "{path}: {error}"
        );
    }
    // Nothing left to hear after a late start is an ordinary end.
    let server = Server::fixtures().await;
    let late = engine
        .open(server.source("tone.wav", Container::Wav), at(30.0))
        .await;
    assert!(late.is_ok(), "{:?}", late.err());
}

/// The first two Ogg pages of `file`.
fn headers_of(file: &[u8]) -> Vec<u8> {
    let pages: Vec<usize> = file
        .windows(4)
        .enumerate()
        .filter(|(_, bytes)| bytes == b"OggS")
        .map(|(at, _)| at)
        .collect();
    file[..pages[2]].to_vec()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_last_of_several_seeks_succeeds() {
    // The first jump needs a request, which is held until all have been asked for.
    let step = Arc::new(Barrier::new(2));
    let (held, waiting) = (Arc::clone(&step), AtomicBool::new(true));
    let file = wav(16_000 * 600);
    let server = Server::start(move |request| {
        if request.range.is_some_and(|(from, _)| from > 1_000_000)
            && waiting.swap(false, Ordering::Relaxed)
        {
            held.wait();
            held.wait();
        }
        Reply::ranged(&file, request)
    })
    .await;
    let pipeline = engine()
        .open(
            server.source("long.wav", Container::Wav),
            OpenOptions::default(),
        )
        .await
        .unwrap();
    let seek = |to| Box::pin(pipeline.handle.seek(Duration::from_secs(to)));
    let (mut first, mut second, mut third) = (seek(200), seek(300), seek(400));
    // A seek is on its way once it has been polled.
    assert!(poll!(&mut first).is_pending());
    step.wait();
    assert!(poll!(&mut second).is_pending());
    assert!(poll!(&mut third).is_pending());
    step.wait();
    let replaced = Err(serenya_audio::AudioError::Superseded);
    assert_eq!(first.await, replaced);
    assert_eq!(second.await, replaced);
    assert_eq!(third.await, Ok(()));
}
