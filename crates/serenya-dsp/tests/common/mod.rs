#![allow(dead_code)]

use serenya_dsp::{Budget, Effect, Processor, Profile};

pub const FS: f64 = 48000.0;

pub fn profile(effects: &[Effect]) -> Profile {
    let mut p = Profile::new();
    for &e in effects {
        p.on(e).unwrap();
    }
    p
}

pub fn processor(effects: &[Effect]) -> Processor {
    Processor::new(&profile(effects), &Budget::new(u32::MAX)).unwrap()
}

/// Interleaved stereo from a mono function applied to both channels.
pub fn stereo(frames: usize, f: impl Fn(usize) -> f32) -> Vec<f32> {
    (0..frames).flat_map(|n| [f(n); 2]).collect()
}

pub fn sine(frames: usize, hz: f64, amplitude: f32) -> Vec<f32> {
    stereo(frames, |n| {
        amplitude * (std::f64::consts::TAU * hz * n as f64 / FS).sin() as f32
    })
}

/// Deterministic noise in `[-0.5, 0.5]`.
pub fn noise_value(n: usize) -> f32 {
    let mut x = n as u64 ^ 0x9E37_79B9_7F4A_7C15;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 31;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    (x >> 40) as f32 / (1u64 << 24) as f32 - 0.5
}

/// Feeds `input` in blocks and optionally flushes.
pub fn run(processor: &mut Processor, input: &[f32], block: usize, flush: bool) -> Vec<f32> {
    let mut out = Vec::new();
    for chunk in input.chunks(2 * block) {
        processor.process(chunk, &mut out);
    }
    if flush {
        processor.flush(&mut out);
    }
    out
}

pub fn left(interleaved: &[f32]) -> Vec<f32> {
    interleaved.iter().step_by(2).copied().collect()
}

pub fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

/// Magnitude of one frequency (Hann-windowed single-bin DFT).
pub fn tone_level(x: &[f32], hz: f64) -> f64 {
    let n = x.len();
    let (mut re, mut im) = (0.0, 0.0);
    for (i, &v) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
        let phase = std::f64::consts::TAU * hz * i as f64 / FS;
        re += w * v as f64 * phase.cos();
        im -= w * v as f64 * phase.sin();
    }
    4.0 * (re * re + im * im).sqrt() / n as f64
}

/// Frequency of the strongest tone between `lo` and `hi`, to 0.5 Hz.
pub fn dominant(x: &[f32], lo: f64, hi: f64) -> f64 {
    let steps = ((hi - lo) / 0.5) as usize;
    (0..=steps)
        .map(|i| lo + 0.5 * i as f64)
        .map(|f| (f, tone_level(x, f)))
        .fold((0.0, 0.0), |a, b| if b.1 > a.1 { b } else { a })
        .0
}
