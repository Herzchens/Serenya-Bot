//! Realtime factor per validated effect:
//! `cargo run --release -p serenya-dsp --example bench`.

use std::time::Instant;

use serenya_dsp::{Budget, Effect, Processor, Profile, SAMPLE_RATE, TransitionMixer};

const SECONDS: usize = 20;
const BLOCK: usize = 960;
const RUNS: usize = 3;

/// Tones, noise and periodic clicks, so adaptive paths are exercised.
fn programme() -> Vec<f32> {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    (0..SECONDS * SAMPLE_RATE as usize)
        .flat_map(|n| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let noise = (state >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
            let t = n as f32 / SAMPLE_RATE as f32;
            let tone = (t * 220.0 * std::f32::consts::TAU).sin() * 0.2
                + (t * 1870.0 * std::f32::consts::TAU).sin() * 0.1;
            let click = if n % 24000 < 64 { 0.4 } else { 0.0 };
            [tone + 0.1 * noise + click, tone - 0.1 * noise + click]
        })
        .collect()
}

/// Seconds of CPU time per second of source audio, best of `RUNS`.
fn load(mut run: impl FnMut()) -> f64 {
    (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            run();
            start.elapsed().as_secs_f64() / SECONDS as f64
        })
        .fold(f64::MAX, f64::min)
}

fn report(key: &str, load: f64, rate: f64, current: u32) {
    // Load per second of output audio: speed effects change the length.
    let per_output = load * rate;
    println!(
        "{key:<14} realtime x{:>8.1}   load {:>6.3} %   units {:>3} (table {current})",
        1.0 / per_output,
        per_output * 100.0,
        (per_output * 1000.0).ceil() as u32,
    );
}

fn main() {
    let input = programme();
    let budget = Budget::new(u32::MAX);
    let mut output = Vec::with_capacity(Processor::output_capacity(BLOCK));
    for effect in Effect::ALL.into_iter().filter(|e| e.validated()) {
        if let Some(mut mixer) = TransitionMixer::new(effect) {
            let cost = load(|| {
                mixer = TransitionMixer::new(effect).expect("checked above");
                for block in input.chunks(2 * BLOCK) {
                    output.clear();
                    mixer.mix(block, block, &mut output);
                }
            });
            report(effect.key(), cost, 1.0, effect.cost_units());
            continue;
        }
        let mut profile = Profile::new();
        profile
            .on(effect)
            .expect("validated effects can be enabled");
        let mut processor = Processor::new(&profile, &budget).expect("unlimited budget");
        processor.set_track_duration(Some((input.len() / 2) as u64));
        let cost = load(|| {
            processor.seek(0);
            for block in input.chunks(2 * BLOCK) {
                output.clear();
                processor.process(block, &mut output);
            }
        });
        report(effect.key(), cost, processor.rate(), effect.cost_units());
    }
}
