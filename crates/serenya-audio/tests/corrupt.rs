//! Damaged media must end in an error or in audio, never in a hang, and must
//! release its decode thread. symphonia 0.5 (pinned by songbird) panics on some
//! damaged WebM and MP4 files; the engine contains that to the one pipeline, so
//! only panics from anywhere else fail here.
//! Mutations come from a fixed seed, so a failure reproduces.

use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use resonare::{Container, MediaSource};
use serenya_audio::{Engine, Mode, OpenOptions};
use serenya_testkit::audio::*;
use songbird::input::{Input, LiveInput};
use tokio::task::JoinSet;

const VARIANTS: usize = 60;

const FILES: [(&str, Container); 14] = [
    ("tone.webm", Container::WebM),
    ("tone_vorbis.webm", Container::WebM),
    ("tone.opus", Container::Ogg),
    ("tone_flac.ogg", Container::Ogg),
    ("tone.m4a", Container::Mp4),
    ("tone_frag.m4a", Container::Mp4),
    ("tone.mp3", Container::Mp3),
    ("tone.aac", Container::Aac),
    ("tone.flac", Container::Flac),
    ("tone_adpcm.wav", Container::Wav),
    ("tone.aiff", Container::Aiff),
    ("tone.caf", Container::Caf),
    // For these only the playlist is damaged.
    ("hls_ts/index.m3u8", Container::MpegTs),
    ("hls_fmp4/index.m3u8", Container::Mp4),
];

/// HLS streams whose segments are damaged behind an intact playlist.
const SEGMENTED: [(&str, Container); 2] = [
    ("hls_ts/index.m3u8", Container::MpegTs),
    ("hls_fmp4/index.m3u8", Container::Mp4),
];

fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// Flips bytes (mostly near the headers), splices a region, or truncates.
fn damage(original: &[u8], seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut data = original.to_vec();
    let mut below = |n: usize| (next(&mut state) % n.max(1) as u64) as usize;
    match below(4) {
        0 | 1 => {
            let reach = if below(2) == 0 {
                data.len().min(512)
            } else {
                data.len()
            };
            for _ in 0..1 + below(24) {
                let at = below(reach);
                data[at] = [0x00, 0xff, 0x7f, below(256) as u8][below(4)];
            }
        }
        2 => {
            let from = below(data.len());
            let to = below(data.len());
            let length = 1 + below(4096).min(data.len() - from.max(to) - 1);
            data.copy_within(from..from + length, to);
        }
        _ => data.truncate(1 + below(data.len())),
    }
    data
}

/// Reads a damaged file to its end. Returns what went wrong, if anything.
async fn check(
    engine: &Engine,
    source: MediaSource,
    panics: &Mutex<Vec<String>>,
    case: &str,
) -> bool {
    let options = OpenOptions {
        mode: Mode::Transcode,
        ..OpenOptions::default()
    };
    // A playlist without its end marker is given up on after fifteen seconds.
    let opened = tokio::time::timeout(Duration::from_secs(30), engine.open(source, options)).await;
    let opened = opened.unwrap_or_else(|_| panic_free(panics, case, "open hung"));
    let Ok(pipeline) = opened else {
        return true;
    };
    let Input::Live(LiveInput::Raw(mut stream), _) = pipeline.input else {
        unreachable!("transcoding yields raw input");
    };
    let handle = pipeline.handle;
    // A playlist that lost its end marker is a live stream.
    let live = handle.info().live;
    let ended = tokio::task::block_in_place(|| {
        let mut buffer = [0u8; 7_680];
        let deadline = Instant::now() + Duration::from_millis(if live { 100 } else { 20_000 });
        let mut total = 0usize;
        while let Ok(read @ 1..) = stream.input.read(&mut buffer) {
            total += read;
            if live && Instant::now() > deadline {
                break;
            }
            // A minute of audio from a three second file is a loop.
            if !live && (total > 48_000 * 8 * 60 || Instant::now() > deadline) {
                return false;
            }
            // Silence read while waiting is not audio.
            if handle.buffered().is_zero() && !handle.is_decode_complete() {
                total -= read;
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        true
    });
    drop(stream);
    handle.closed().await;
    ended
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn damaged_media_never_panics_or_hangs() {
    let panics: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = panics.clone();
    std::panic::set_hook(Box::new(move |info| {
        let contained = std::thread::current().name() == Some("serenya-decode")
            && info
                .location()
                .is_some_and(|at| at.file().contains("symphonia-"));
        if !contained {
            seen.lock().unwrap().push(info.to_string());
        }
    }));

    // `/<seed>/<file>` is that file damaged with that seed. Of an HLS stream
    // only the playlist is damaged, or with `/s<seed>/` only the segments.
    let server = Server::start(|request| {
        let (seed, file) = request.path[1..].split_once('/').expect("seed and file");
        let (segments, seed) = match seed.strip_prefix('s') {
            Some(seed) => (true, seed),
            None => (false, seed),
        };
        let path = format!("{}/tests/fixtures/{file}", env!("CARGO_MANIFEST_DIR"));
        let Ok(data) = std::fs::read(path) else {
            return Reply::status(404);
        };
        if file.starts_with("hls_") && segments == file.ends_with(".m3u8") {
            Reply::ranged(&data, request)
        } else {
            Reply::ranged(&damage(&data, seed.parse().expect("seed")), request)
        }
    })
    .await;
    let engine = Arc::new(engine());
    let failures = AtomicUsize::new(0);

    let targets = FILES
        .map(|(file, container)| ("", file, container))
        .into_iter()
        .chain(SEGMENTED.map(|(file, container)| ("s", file, container)));
    for (prefix, file, container) in targets {
        // Damaged playlists mostly wait for segments, so they wait together.
        let waits = prefix.is_empty() && file.ends_with(".m3u8");
        let together = if waits { VARIANTS } else { 1 };
        let variants: Vec<usize> = (0..VARIANTS).collect();
        for batch in variants.chunks(together) {
            let before = panics.lock().unwrap().len();
            let mut cases = JoinSet::new();
            for &variant in batch {
                let source = server.source(&format!("{prefix}{}/{file}", variant + 1), container);
                let (engine, panics) = (engine.clone(), panics.clone());
                let case = format!("{file} variant {prefix}{variant}");
                cases.spawn(async move {
                    let ended = check(&engine, source, &panics, &case).await;
                    (case, ended)
                });
            }
            while let Some(done) = cases.join_next().await {
                let (case, ended) = done.expect("case task");
                if !ended {
                    failures.fetch_add(1, Ordering::Relaxed);
                    eprintln!("{case}: did not end");
                }
            }
            let last = batch[batch.len() - 1];
            let label = format!("{file} variant {prefix}{}..={last}", batch[0]);
            let released = tokio::time::timeout(Duration::from_secs(5), async {
                while engine.active_pipelines() != 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            });
            if released.await.is_err() {
                failures.fetch_add(1, Ordering::Relaxed);
                eprintln!("{label}: decode thread still running");
            }
            let after = panics.lock().unwrap();
            if after.len() > before {
                failures.fetch_add(1, Ordering::Relaxed);
                eprintln!("{label}: {}", after[before]);
            }
        }
    }
    let _ = std::panic::take_hook();
    assert_eq!(failures.load(Ordering::Relaxed), 0, "see the cases above");
}

fn panic_free<T>(panics: &Mutex<Vec<String>>, case: &str, what: &str) -> T {
    let seen = panics.lock().unwrap().join("; ");
    let _ = std::panic::take_hook();
    panic!("{case}: {what} {seen}");
}
