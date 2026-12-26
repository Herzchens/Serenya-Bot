//! `/benchmark`: what the bot costs its host. It only watches what is going on
//! anyway; providers and audio processing are tested on request and afterwards,
//! because that work would show up in what is measured, and in the next run.

use crate::tr;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use serenya_dsp::{Budget, Effect, Processor, Profile, SAMPLE_RATE};

use super::admin::mebibytes;
use super::{App, Caller, Outcome, Reach, refuse};
use crate::commands::invocation::Invocation;
use crate::player::Streams;
use crate::player::timings::{Stage, Summary};
use crate::ui::reply::{FileOut, Reply};
use crate::usage::{self, Memory, Sampler, Shares};

const LONGEST: usize = 300;
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Audio run through the heaviest reverb to measure processing speed.
const DSP_SECONDS: usize = 10;
const DSP_EFFECT: &str = "cathedral";

/// What the bot was doing, without which a number means nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct Workload {
    #[serde(flatten)]
    reach: Reach,
    streams: Streams,
}

/// One second.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    /// Milliseconds since the measurement began.
    at: u64,
    #[serde(flatten)]
    memory: Memory,
    /// Of one core, over the time since the previous sample.
    cpu_percent: f64,
    workload: Workload,
}

/// What a measurement found, all of it.
struct Measured {
    took: Duration,
    cpu: Duration,
    before: Option<Shares>,
    after: Option<Shares>,
    cgroup: Option<u64>,
    samples: Vec<Sample>,
}

impl Measured {
    fn spread(&self, of: impl Fn(&Sample) -> Option<f64>) -> Option<(f64, f64)> {
        let values: Vec<f64> = self.samples.iter().filter_map(of).collect();
        let peak = values.iter().copied().reduce(f64::max)?;
        Some((values.iter().sum::<f64>() / values.len() as f64, peak))
    }

    /// Whether the bot did the same thing throughout.
    fn steady(&self) -> bool {
        self.samples
            .windows(2)
            .all(|pair| pair[0].workload == pair[1].workload)
    }

    /// Everything measured and what it was measured on, for a later comparison.
    fn to_json(&self, uptime: Duration, stages: Value) -> Value {
        json!({
            "format": 1,
            "build": {
                "version": crate::build::VERSION,
                "commit": crate::build::COMMIT,
                "optimized": !cfg!(debug_assertions),
                "target": format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
            },
            "host": {
                "system": sysinfo::System::long_os_version().ok(),
                "kernel": sysinfo::System::kernel_version().ok(),
                "processors": std::thread::available_parallelism().ok().map(|n| n.get()),
            },
            "uptimeSeconds": uptime.as_secs(),
            "durationMs": millis(self.took),
            "cpuMs": millis(self.cpu),
            "steady": self.steady(),
            "sharesBefore": self.before,
            "sharesAfter": self.after,
            "cgroupBytes": self.cgroup,
            "stagesSinceStart": stages,
            "samples": self.samples,
        })
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

fn average_peak((average, peak): (f64, f64), show: impl Fn(f64) -> String) -> String {
    tr!(
        "benchmark.average_peak",
        average = show(average),
        peak = show(peak)
    )
}

fn stage(summary: Option<Summary>) -> String {
    let Some(s) = summary else {
        return tr!("benchmark.nothing_yet");
    };
    tr!(
        "benchmark.stage",
        median = s.median.as_millis(),
        p95 = s.p95.as_millis(),
        first = s.first.as_millis(),
        samples = s.count
    )
}

fn since_start(time: Option<Duration>) -> String {
    time.map_or_else(
        || tr!("benchmark.not_reached"),
        |t| format!("{:.1} s", t.as_secs_f64()),
    )
}

/// Times faster than playback one core processes audio.
fn dsp_speed() -> Result<f64, String> {
    let effect = Effect::from_key(DSP_EFFECT).ok_or("unknown effect")?;
    let mut profile = Profile::new();
    profile.on(effect).map_err(|e| e.to_string())?;
    // A budget of its own: measuring must not take from the listeners.
    let mut processor = Processor::new(&profile, &Budget::new(1000)).map_err(|e| e.to_string())?;
    let block = vec![0.25_f32; SAMPLE_RATE as usize / 50 * 2];
    let mut out = Vec::new();
    let began = Instant::now();
    for _ in 0..DSP_SECONDS * 50 {
        out.clear();
        processor.process(&block, &mut out);
    }
    Ok(DSP_SECONDS as f64 / began.elapsed().as_secs_f64())
}

impl App {
    fn workload(&self) -> Workload {
        Workload {
            reach: self.platform.reach(),
            streams: self.services.load.streams(),
        }
    }

    async fn measure(&self, seconds: usize) -> Result<Measured, sysinfo::Error> {
        let mut sampler = Sampler::new()?;
        let mut samples = Vec::with_capacity(seconds);
        // Looking at every page costs more than all else here, so it is done
        // before the clock starts and after it stops.
        let before = usage::shares();
        let (_, first) = sampler.sample();
        let (began, mut last) = (Instant::now(), (Duration::ZERO, first));
        for second in 1..=seconds {
            let due = began + Duration::from_secs(second as u64);
            tokio::time::sleep_until(due.into()).await;
            let (memory, cpu) = sampler.sample();
            let at = began.elapsed();
            let (passed, used) = (at - last.0, cpu.saturating_sub(last.1));
            samples.push(Sample {
                at: millis(at),
                memory,
                cpu_percent: used.as_secs_f64() / passed.as_secs_f64() * 100.0,
                workload: self.workload(),
            });
            last = (at, cpu);
        }
        Ok(Measured {
            took: last.0,
            cpu: last.1.saturating_sub(first),
            before,
            after: usage::shares(),
            cgroup: usage::cgroup(),
            samples,
        })
    }

    /// Asks every provider that is searched for a sign of life, in turn.
    async fn probe_providers(&self) -> Vec<String> {
        let searched = self.config().resolver.search_order.clone();
        let status = self.services.resolver.status();
        let mut probes = Vec::new();
        for id in searched {
            if !status.iter().any(|s| s.id == id) {
                continue;
            }
            let began = Instant::now();
            let checked =
                tokio::time::timeout(PROBE_TIMEOUT, self.services.resolver.health_check(id)).await;
            let took = began.elapsed().as_millis();
            let result = match checked {
                Ok(Ok(())) => tr!("benchmark.probe_ok", ms = took),
                Ok(Err(error)) => {
                    tracing::warn!(provider = id.key(), %error, "a provider does not answer");
                    let why = crate::ui::reasons::resolver(&error);
                    tr!("benchmark.probe_failed", ms = took, reason = why)
                }
                Err(_) => tr!("benchmark.probe_timeout"),
            };
            probes.push(format!("{}: {result}", id.display_name()));
        }
        probes
    }

    pub(super) async fn benchmark(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        self.require_owner(caller)?;
        let seconds = match invocation.integer("seconds") {
            Some(n @ 1..=LONGEST) => n,
            _ => return refuse(tr!("benchmark.duration", longest = LONGEST)),
        };
        let Ok(_running) = self.benchmarking.try_lock() else {
            return refuse(tr!("benchmark.running"));
        };

        let measured = self.measure(seconds).await?;
        let timings = &self.services.timings;
        let mut reply = Reply::info("").title(tr!("benchmark.title", seconds = seconds));
        let bytes = |value: f64| mebibytes(value as u64);
        if let Some(rss) = measured.spread(|s| Some(s.memory.rss as f64)) {
            reply = reply.field("RSS", average_peak(rss, bytes));
        }
        if let (Some(before), Some(after)) = (measured.before, measured.after) {
            let (before, after) = (mebibytes(before.pss), mebibytes(after.pss));
            reply = reply.field(
                "PSS",
                tr!("benchmark.before_after", before = before, after = after),
            );
        }
        if let Some(own) = measured.spread(|s| s.memory.anonymous.map(|b| b as f64)) {
            reply = reply.field(tr!("benchmark.anonymous"), average_peak(own, bytes));
        }
        if let Some((_, peak)) = measured.spread(|s| Some(s.cpu_percent)) {
            let average = measured.cpu.as_secs_f64() / measured.took.as_secs_f64() * 100.0;
            let share = average_peak((average, peak), |value| format!("{value:.2}%"));
            reply = reply.field("CPU", share);
        }
        if let Some((_, threads)) = measured.spread(|s| s.memory.threads.map(|n| n as f64)) {
            reply = reply.field(tr!("benchmark.threads"), format!("{threads:.0}"));
        }
        let Workload { reach, streams } = self.workload();
        reply = reply
            .field(
                tr!("benchmark.workload"),
                tr!(
                    "benchmark.doing",
                    accounts = reach.accounts,
                    servers = reach.servers,
                    calls = reach.calls,
                    passthrough = streams.passthrough,
                    transcoding = streams.transcoding,
                    effects = streams.effects,
                    paused = streams.paused
                ),
            )
            .field(
                tr!("benchmark.startup"),
                tr!(
                    "benchmark.startup_times",
                    checks = since_start(timings.checked()),
                    discord = since_start(timings.ready())
                ),
            );
        let mut stages = serde_json::Map::new();
        for (key, title, of) in [
            ("query", tr!("benchmark.query"), Stage::Query),
            ("resolve", tr!("benchmark.lookup"), Stage::Resolve),
            ("open", tr!("benchmark.open"), Stage::Open),
        ] {
            let summary = timings.summary(of);
            stages.insert(
                key.to_owned(),
                summary.map_or(Value::Null, |s| {
                    json!({
                        "count": s.count,
                        "firstMs": millis(s.first),
                        "medianMs": millis(s.median),
                        "p95Ms": millis(s.p95),
                    })
                }),
            );
            reply = reply.field(title, stage(summary));
        }
        if invocation.boolean("probes") == Some(true) {
            let dsp = match tokio::task::spawn_blocking(dsp_speed).await? {
                Ok(speed) => tr!("benchmark.realtime", speed = format!("{speed:.0}")),
                Err(error) => error,
            };
            reply = reply.field(format!("DSP ({DSP_EFFECT})"), dsp);
            let probes = self.probe_providers().await;
            if !probes.is_empty() {
                reply = reply.field(tr!("benchmark.probe"), probes.join("\n"));
            }
        }
        let raw = measured.to_json(self.started.elapsed(), stages.into());
        reply.file = Some(FileOut {
            name: "benchmark.json".to_owned(),
            bytes: serde_json::to_vec_pretty(&raw)?,
        });
        let note = if !measured.steady() {
            tr!("benchmark.changed")
        } else if self.maintenance.load(Ordering::Relaxed) {
            tr!("benchmark.maintenance")
        } else {
            tr!("benchmark.note")
        };
        let note = format!("{note}\nSerenya {}", crate::build::IDENTITY);
        Ok(reply.footer(note).private())
    }
}
