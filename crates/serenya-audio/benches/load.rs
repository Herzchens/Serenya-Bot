//! Opt-in load measurements of playback.
//!
//! Needs a directory holding `opus.webm` and `aac.m4a` of at least `SECONDS`
//! plus a few seconds:
//!
//! ```text
//! SERENYA_LOAD_DIR=<dir> cargo bench -p serenya-audio --features measurements --bench load
//! ```
//!
//! Memory and late frames come from consuming at real time, one 20 ms frame
//! per stream per tick. CPU comes from decoding whole files as fast as
//! possible: process times are sampled by the clock tick, which misses most of
//! the short bursts of paced playback. Opus encoding in songbird is not
//! included; passthrough avoids it altogether.

use std::io::Read;
use std::time::{Duration, Instant};

use resonare::Container;
use serenya_audio::{Engine, EngineConfig, Mode, OpenOptions};
use serenya_testkit::audio::*;
use songbird::input::{Input, LiveInput};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const SECONDS: u64 = 20;
const TICK: Duration = Duration::from_millis(20);
const STREAMS: [usize; 5] = [1, 5, 10, 25, 50];

/// Resident bytes summed over `pids`.
fn memory(system: &mut System, pids: &[Pid]) -> u64 {
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(pids),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    pids.iter()
        .filter_map(|pid| system.process(*pid))
        .map(|p| p.memory())
        .sum()
}

struct Outcome {
    /// Megabytes above the idle test process.
    memory: f64,
    late: u64,
}

/// Calls `frame` for every stream once per tick and measures the process tree.
fn drive(
    system: &mut System,
    pids: &[Pid],
    idle: u64,
    streams: usize,
    mut frame: impl FnMut(usize) -> bool,
) -> Outcome {
    let start = Instant::now();
    let mut late = 0;
    for tick in 0..SECONDS * 50 {
        let due = start + TICK * u32::try_from(tick).unwrap();
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        for stream in 0..streams {
            if !frame(stream) {
                late += 1;
            }
        }
    }
    Outcome {
        memory: memory(system, pids).saturating_sub(idle) as f64 / 1_048_576.0,
        late,
    }
}

async fn native(
    server: &Server,
    file: &str,
    container: Container,
    mode: Mode,
    streams: usize,
) -> Outcome {
    let engine = Engine::new(EngineConfig {
        allow_private_network: true,
        ..EngineConfig::default()
    })
    .unwrap();
    let mut system = System::new().unwrap();
    let me = [sysinfo::get_current_pid().unwrap()];
    let idle = memory(&mut system, &me);

    let mut readers = Vec::new();
    let mut handles = Vec::new();
    for _ in 0..streams {
        let options = OpenOptions {
            mode,
            ..OpenOptions::default()
        };
        let pipeline = engine
            .open(server.source(file, container), options)
            .await
            .unwrap();
        assert_eq!(pipeline.handle.mode(), mode);
        let Input::Live(LiveInput::Raw(stream), _) = pipeline.input else {
            panic!("raw input expected");
        };
        readers.push(stream.input);
        handles.push((pipeline.handle, pipeline.events));
    }
    let outcome = tokio::task::block_in_place(|| {
        let mut buffer = [0u8; 7_680];
        let mut seen = vec![0; streams];
        drive(&mut system, &me, idle, streams, |i| {
            let read = readers[i].read(&mut buffer).unwrap_or(0);
            // An empty queue is answered with silence and counted.
            let underruns = handles[i].0.underruns();
            read > 0 && std::mem::replace(&mut seen[i], underruns) == underruns
        })
    });
    drop(readers);
    for (handle, _) in &handles {
        handle.closed().await;
    }
    outcome
}

const REPEATS: u32 = 20;

/// CPU seconds this process needs per minute of audio.
async fn native_cpu(server: &Server, file: &str, container: Container, mode: Mode) -> f64 {
    let engine = Engine::new(EngineConfig {
        allow_private_network: true,
        ..EngineConfig::default()
    })
    .unwrap();
    let mut audio = Duration::ZERO;
    let before = cpu_time::ProcessTime::now();
    for _ in 0..REPEATS {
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
        tokio::task::block_in_place(|| {
            let mut buffer = [0u8; 7_680];
            loop {
                while handle.buffered().is_zero() && !handle.is_decode_complete() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                if stream.input.read(&mut buffer).unwrap_or(0) == 0 {
                    break;
                }
            }
        });
        audio += handle.position();
        drop(stream);
        handle.closed().await;
    }
    before.elapsed().as_secs_f64() / audio.as_secs_f64() * 60.0
}

async fn load() {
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

    println!("| source | path | CPU seconds per minute of audio |");
    println!("| --- | --- | --- |");
    let sources = [
        ("opus.webm", Container::WebM, "Opus"),
        ("aac.m4a", Container::Mp4, "AAC"),
    ];
    for (file, container, label) in sources {
        let cpu = native_cpu(&server, file, container, Mode::Transcode).await;
        println!("| {label} | native decode | {cpu:.3} |");
        if label == "Opus" {
            let cpu = native_cpu(&server, file, container, Mode::Passthrough).await;
            println!("| {label} | native passthrough | {cpu:.3} |");
        }
    }
    println!("| source | path | streams | memory MB | late frames |");
    println!("| --- | --- | --- | --- | --- |");
    for (file, container, label) in sources {
        for streams in STREAMS {
            let mut runs = vec![(
                "native decode",
                native(&server, file, container, Mode::Transcode, streams).await,
            )];
            if label == "Opus" {
                runs.push((
                    "native passthrough",
                    native(&server, file, container, Mode::Passthrough, streams).await,
                ));
            }
            for (path, o) in runs {
                println!(
                    "| {label} | {path} | {streams} | {:.1} | {} |",
                    o.memory, o.late
                );
            }
        }
    }
}

const STARTS: usize = 100;
const BUSY: usize = 50;

fn percentiles(mut times: Vec<Duration>) -> String {
    times.sort_unstable();
    let [p50, p95, p99] =
        [50, 95, 99].map(|p| times[(times.len() - 1) * p / 100].as_secs_f64() * 1e3);
    format!("{p50:.3} | {p95:.3} | {p99:.3}")
}

async fn open_native(
    engine: &Engine,
    server: &Server,
    file: &str,
    container: Container,
    mode: Mode,
) -> (Box<dyn Read + Send>, serenya_audio::PipelineHandle) {
    let options = OpenOptions {
        mode,
        ..OpenOptions::default()
    };
    let pipeline = engine
        .open(server.source(file, container), options)
        .await
        .unwrap();
    let Input::Live(LiveInput::Raw(stream), _) = pipeline.input else {
        panic!("raw input expected");
    };
    (Box::new(stream.input), pipeline.handle)
}

/// Time from asking for a source to holding its first audio.
async fn native_start(server: &Server, file: &str, container: Container, mode: Mode) -> String {
    let engine = Engine::new(EngineConfig {
        allow_private_network: true,
        ..EngineConfig::default()
    })
    .unwrap();
    let mut times = Vec::new();
    for _ in 0..STARTS {
        let start = Instant::now();
        let (input, handle) = open_native(&engine, server, file, container, mode).await;
        while handle.buffered().is_zero() {
            tokio::task::yield_now().await;
        }
        times.push(start.elapsed());
        drop(input);
        handle.closed().await;
    }
    percentiles(times)
}

/// What taking one frame costs the thread that feeds Discord, with `BUSY` streams.
async fn read_times(server: &Server, file: &str, container: Container, mode: Mode) -> String {
    let engine = Engine::new(EngineConfig {
        allow_private_network: true,
        ..EngineConfig::default()
    })
    .unwrap();
    let mut streams = Vec::new();
    for _ in 0..BUSY {
        streams.push(open_native(&engine, server, file, container, mode).await);
    }
    let mut times = Vec::new();
    tokio::task::block_in_place(|| {
        let mut buffer = [0u8; 7_680];
        let start = Instant::now();
        for tick in 0..SECONDS * 50 {
            let due = start + TICK * u32::try_from(tick).unwrap();
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            for (input, _) in &mut streams {
                let before = Instant::now();
                let _ = input.read(&mut buffer);
                times.push(before.elapsed());
            }
        }
    });
    for (input, handle) in streams {
        drop(input);
        handle.closed().await;
    }
    percentiles(times)
}

async fn latency() {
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
    let paths = [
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
    ];

    println!("| source | path | start p50 ms | p95 | p99 |");
    for (label, path, file, container, mode) in paths {
        let start = native_start(&server, file, container, mode).await;
        println!("| {label} | {path} | {start} |");
    }
    println!("| source | path | frame read p50 ms | p95 | p99 |");
    for (label, path, file, container, mode) in paths {
        let read = read_times(&server, file, container, mode).await;
        println!("| {label} | {path} | {read} |");
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    load().await;
    latency().await;
}
