//! Opt-in load comparison with the FFmpeg path of Serenya 1.x.
//!
//! Needs `ffmpeg` on `PATH` and a directory holding `opus.webm` and `aac.m4a`
//! of at least `SECONDS` plus a few seconds:
//!
//! ```text
//! SERENYA_LOAD_DIR=<dir> cargo test --release -p serenya-audio --test load -- --ignored --nocapture
//! ```
//!
//! Both sides read from the same local server. Memory and late frames come from
//! consuming at real time, one 20 ms frame per stream per tick. CPU comes from
//! decoding whole files as fast as possible: process times are sampled by the
//! clock tick, which misses most of the short bursts of paced playback.
//! Opus encoding in songbird is not included; passthrough avoids it altogether.

mod common;

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::*;
use resonare::Container;
use serenya_audio::{Engine, EngineConfig, Mode, OpenOptions};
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

struct Legacy {
    child: Child,
    frames: mpsc::Receiver<()>,
}

/// The arguments `src/audio/source.rs` of 1.x passed, without remote headers.
fn legacy(url: &str) -> Legacy {
    let mut child = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
        .args(["-reconnect", "1", "-reconnect_streamed", "1"])
        .args(["-reconnect_on_network_error", "1"])
        .args(["-reconnect_delay_max", "5", "-multiple_requests", "1"])
        .args(["-rw_timeout", "15000000", "-i", url, "-vn"])
        .args(["-ar", "48000", "-ac", "2", "-f", "wav"])
        .args(["-acodec", "pcm_s16le", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("ffmpeg on PATH");
    let mut output = child.stdout.take().unwrap();
    // A bounded queue like the one songbird keeps, about a second.
    let (queued, frames) = mpsc::sync_channel(50);
    std::thread::spawn(move || {
        let mut frame = [0u8; 3_840];
        while output.read_exact(&mut frame).is_ok() && queued.send(()).is_ok() {}
    });
    Legacy { child, frames }
}

fn ffmpeg(server: &Server, file: &str, streams: usize) -> Outcome {
    let mut system = System::new().unwrap();
    let me = sysinfo::get_current_pid().unwrap();
    let idle = memory(&mut system, &[me]);
    let url = format!("{}/{file}", server.base);
    let processes: Vec<Legacy> = (0..streams).map(|_| legacy(&url)).collect();
    // Start counting once every process delivers.
    for process in &processes {
        process
            .frames
            .recv_timeout(Duration::from_secs(30))
            .expect("ffmpeg output");
    }
    // Scoop and similar installs start ffmpeg through a shim process.
    system.refresh_processes(ProcessesToUpdate::All, true);
    let mut pids = vec![me];
    for process in &processes {
        let parent = Pid::from_u32(process.child.id());
        pids.push(parent);
        pids.extend(
            system
                .processes()
                .values()
                .filter(|p| p.parent() == Some(parent))
                .map(|p| p.pid()),
        );
    }
    let outcome = drive(&mut system, &pids, idle, streams, |i| {
        processes[i].frames.try_recv().is_ok()
    });
    for mut process in processes {
        drop(process.frames);
        // Already gone processes are fine.
        let _ = process.child.kill();
        let _ = process.child.wait();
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

/// The same for FFmpeg, from its own `-benchmark` report.
fn ffmpeg_cpu(url: &str, seconds: f64) -> f64 {
    let mut total = 0.0;
    for _ in 0..REPEATS {
        let output = Command::new("ffmpeg")
            .args(["-nostdin", "-hide_banner", "-benchmark", "-i", url, "-vn"])
            .args(["-ar", "48000", "-ac", "2", "-f", "wav"])
            .args(["-acodec", "pcm_s16le", "-y", "pipe:1"])
            .stdout(Stdio::null())
            .output()
            .expect("ffmpeg on PATH");
        let report = String::from_utf8_lossy(&output.stderr);
        for field in ["utime=", "stime="] {
            let value = report
                .split(field)
                .nth(1)
                .and_then(|rest| rest.split('s').next())
                .and_then(|v| v.parse::<f64>().ok())
                .expect("ffmpeg benchmark line");
            total += value;
        }
    }
    total / (seconds * f64::from(REPEATS)) * 60.0
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load measurement; needs ffmpeg and SERENYA_LOAD_DIR"]
async fn load_against_ffmpeg() {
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
        let url = format!("{}/{file}", server.base);
        // The generated files are forty seconds long.
        let cpu = tokio::task::block_in_place(|| ffmpeg_cpu(&url, 40.0));
        println!("| {label} | 1.x ffmpeg | {cpu:.3} |");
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
            runs.push((
                "1.x ffmpeg",
                tokio::task::block_in_place(|| ffmpeg(&server, file, streams)),
            ));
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

fn ffmpeg_start(url: &str) -> String {
    let times = (0..STARTS)
        .map(|_| {
            let start = Instant::now();
            let mut process = legacy(url);
            process
                .frames
                .recv_timeout(Duration::from_secs(30))
                .expect("ffmpeg output");
            let elapsed = start.elapsed();
            drop(process.frames);
            // Already gone processes are fine.
            let _ = process.child.kill();
            let _ = process.child.wait();
            elapsed
        })
        .collect();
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "latency measurement; needs ffmpeg and SERENYA_LOAD_DIR"]
async fn latency_against_ffmpeg() {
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
    for (label, file) in [("Opus", "opus.webm"), ("AAC", "aac.m4a")] {
        let url = format!("{}/{file}", server.base);
        let start = tokio::task::block_in_place(|| ffmpeg_start(&url));
        println!("| {label} | 1.x ffmpeg | {start} |");
    }
    println!("| source | path | frame read p50 ms | p95 | p99 |");
    for (label, path, file, container, mode) in paths {
        let read = read_times(&server, file, container, mode).await;
        println!("| {label} | {path} | {read} |");
    }
}
