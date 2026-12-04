//! Opt-in count of heap allocations on the native audio path, for the same
//! directory as `load.rs`. The count is process wide, so it includes the local
//! test server that feeds the pipeline.
//!
//! ```text
//! SERENYA_LOAD_DIR=<dir> cargo test --release -p serenya-audio --test alloc -- --ignored --nocapture
//! ```

mod common;

use std::io::Read;
use std::time::Duration;

use common::*;
use resonare::Container;
use serenya_audio::{Engine, EngineConfig, Mode, OpenOptions};
use songbird::input::{Input, LiveInput};

#[global_allocator]
static ALLOCATOR: dhat::Alloc = dhat::Alloc;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "allocation measurement; needs SERENYA_LOAD_DIR"]
async fn allocations_per_second_of_audio() {
    let _profiler = dhat::Profiler::builder().testing().build();
    let dir =
        std::path::PathBuf::from(std::env::var("SERENYA_LOAD_DIR").expect("SERENYA_LOAD_DIR"));
    let opus = std::fs::read(dir.join("opus.webm")).unwrap();
    let aac = std::fs::read(dir.join("aac.m4a")).unwrap();
    let server = Server::start(move |request| {
        let data = if request.path.ends_with(".webm") {
            &opus
        } else {
            &aac
        };
        Reply::ranged(data, request)
    })
    .await;
    let engine = Engine::new(EngineConfig {
        allow_private_network: true,
        ..EngineConfig::default()
    })
    .unwrap();

    println!("| source | path | allocations per second of audio |");
    for (label, path, file, container, mode) in [
        (
            "Opus",
            "native decode",
            "opus.webm",
            Container::WebM,
            Mode::Transcode,
        ),
        (
            "Opus",
            "native passthrough",
            "opus.webm",
            Container::WebM,
            Mode::Passthrough,
        ),
        (
            "AAC",
            "native decode",
            "aac.m4a",
            Container::Mp4,
            Mode::Transcode,
        ),
    ] {
        let options = OpenOptions {
            mode,
            ..OpenOptions::default()
        };
        let pipeline = engine
            .open(server.source(file, container), options)
            .await
            .unwrap();
        let Input::Live(LiveInput::Raw(mut stream), _) = pipeline.input else {
            panic!("raw input expected");
        };
        let handle = pipeline.handle;
        let (blocks, audio) = tokio::task::block_in_place(|| {
            let mut buffer = [0u8; 7_680];
            // Counting starts after the first two seconds, past all set-up.
            let mut from = None;
            loop {
                while handle.buffered().is_zero() && !handle.is_decode_complete() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                if stream.input.read(&mut buffer).unwrap_or(0) == 0 {
                    break;
                }
                if from.is_none() && handle.position() >= Duration::from_secs(2) {
                    from = Some((dhat::HeapStats::get().total_blocks, handle.position()));
                }
            }
            let (blocks, position) = from.expect("two seconds of audio");
            (
                dhat::HeapStats::get().total_blocks - blocks,
                handle.position() - position,
            )
        });
        println!(
            "| {label} | {path} | {:.0} |",
            blocks as f64 / audio.as_secs_f64()
        );
        drop(stream);
        handle.closed().await;
    }
}
