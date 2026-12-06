//! `/benchmark`: what this host costs and how fast it answers.

use crate::tr;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serenya_dsp::{Budget, Effect, Processor, Profile, SAMPLE_RATE};

use super::admin::{Sampler, mebibytes};
use super::{App, Caller, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::player::timings::{Stage, Summary};
use crate::ui::reply::Reply;

const LONGEST: usize = 300;
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Audio run through the heaviest reverb to measure processing speed.
const DSP_SECONDS: usize = 10;
const DSP_EFFECT: &str = "cathedral";

/// Average and peak of what was sampled.
fn spread(samples: &[f64]) -> (f64, f64) {
    let peak = samples.iter().copied().fold(0.0, f64::max);
    (
        samples.iter().sum::<f64>() / samples.len().max(1) as f64,
        peak,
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
    pub(super) async fn benchmark(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        self.require_owner(caller)?;
        let seconds = match invocation.integer("seconds") {
            Some(n @ 1..=LONGEST) => n,
            _ => return refuse(tr!("benchmark.duration", longest = LONGEST)),
        };
        let Ok(_running) = self.benchmarking.try_lock() else {
            return refuse(tr!("benchmark.running"));
        };

        let mut sampler = Sampler::new()?;
        let (mut memory, mut cpu, mut streams) = (Vec::new(), Vec::new(), 0);
        for _ in 0..seconds {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let usage = sampler.sample();
            memory.push(usage.memory as f64);
            cpu.push(f64::from(usage.cpu_percent));
            streams = streams.max(self.services.engine.active_pipelines());
        }
        let (memory, memory_peak) = spread(&memory);
        let (cpu, cpu_peak) = spread(&cpu);

        // Probes run afterwards so that they are not counted above.
        let searched = self.config().resolver.search_order.clone();
        let enabled: Vec<_> = self
            .services
            .resolver
            .status()
            .into_iter()
            .map(|s| s.id)
            .collect();
        let mut probes = Vec::new();
        for id in searched.into_iter().filter(|id| enabled.contains(id)) {
            let began = Instant::now();
            let checked =
                tokio::time::timeout(PROBE_TIMEOUT, self.services.resolver.health_check(id)).await;
            let took = began.elapsed().as_millis();
            let result = match checked {
                Ok(Ok(())) => tr!("benchmark.probe_ok", ms = took),
                Ok(Err(_)) => tr!("benchmark.probe_failed", ms = took),
                Err(_) => tr!("benchmark.probe_timeout"),
            };
            probes.push(format!("{}: {result}", id.display_name()));
        }
        let dsp = match tokio::task::spawn_blocking(dsp_speed).await? {
            Ok(speed) => tr!("benchmark.realtime", speed = format!("{speed:.0}")),
            Err(error) => error,
        };

        let timings = &self.services.timings;
        let mut reply = Reply::info("")
            .title(tr!("benchmark.title", seconds = seconds))
            .field(
                tr!("benchmark.memory"),
                tr!(
                    "benchmark.average_peak",
                    average = mebibytes(memory as u64),
                    peak = mebibytes(memory_peak as u64)
                ),
            )
            .field(
                "CPU",
                tr!(
                    "benchmark.average_peak",
                    average = format!("{cpu:.1}%"),
                    peak = format!("{cpu_peak:.1}%")
                ),
            )
            .field(
                tr!("benchmark.streams"),
                tr!("benchmark.up_to", count = streams),
            )
            .field(
                tr!("benchmark.startup"),
                tr!(
                    "benchmark.startup_times",
                    checks = since_start(timings.checked()),
                    discord = since_start(timings.ready())
                ),
            )
            .field(tr!("benchmark.query"), stage(timings.summary(Stage::Query)))
            .field(
                tr!("benchmark.lookup"),
                stage(timings.summary(Stage::Resolve)),
            )
            .field(tr!("benchmark.open"), stage(timings.summary(Stage::Open)))
            .field(format!("DSP ({DSP_EFFECT})"), dsp);
        if !probes.is_empty() {
            reply = reply.field(tr!("benchmark.probe"), probes.join("\n"));
        }
        let note = if self.maintenance.load(Ordering::Relaxed) {
            tr!("benchmark.maintenance")
        } else {
            tr!("benchmark.note")
        };
        Ok(reply.footer(note).private())
    }
}
