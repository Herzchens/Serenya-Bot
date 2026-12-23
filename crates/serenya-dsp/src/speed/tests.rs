//! Speed changes must keep the programme clean: the output may only contain the
//! frequencies of the input.

use super::Stretch;
use super::stretch::TimeStretch;
use crate::calibration::speed as cal;
use crate::dsp::Frame;
use std::f64::consts::TAU;

const TONES: [(f64, f64); 6] = [
    (55.0, 0.25),
    (110.0, 0.1),
    (261.6, 0.12),
    (329.6, 0.1),
    (1046.5, 0.06),
    (3135.9, 0.03),
];
const N: usize = 16384;

fn tones(n: usize) -> f32 {
    TONES
        .iter()
        .map(|&(f, a)| a * (TAU * f * n as f64 / 48000.0).sin())
        .sum::<f64>() as f32
}

/// Energy away from the input tones, relative to all output energy, in dB.
fn residual_db(speed: f64, right: f32) -> f64 {
    let input: Vec<Frame> = (0..240_000).map(|n| [tones(n), right * tones(n)]).collect();
    let mut engine = TimeStretch::new(speed);
    let mut out = Vec::new();
    for block in input.chunks(960) {
        engine.push(block, &mut out);
    }
    let window: Vec<f64> = (0..N)
        .map(|i| 0.5 - 0.5 * (TAU * i as f64 / N as f64).cos())
        .collect();
    let (mut total, mut explained) = (0.0, 0.0);
    for segment in out[48000..].as_chunks::<N>().0 {
        let x: Vec<f64> = segment
            .iter()
            .zip(&window)
            .map(|(s, w)| w * f64::from(s[0]))
            .collect();
        total += x.iter().map(|v| v * v).sum::<f64>();
        for &(f, _) in &TONES {
            let bin = (f * N as f64 / 48000.0).round();
            for k in -2..=2 {
                let step = TAU * (bin + f64::from(k)) / N as f64;
                let (mut re, mut im) = (0.0, 0.0);
                for (i, v) in x.iter().enumerate() {
                    re += v * (step * i as f64).cos();
                    im -= v * (step * i as f64).sin();
                }
                explained += 2.0 * (re * re + im * im) / N as f64;
            }
        }
    }
    10.0 * ((total - explained).max(1e-12) / total).log10()
}

const SPEEDS: [f64; 6] = [
    0.5,
    cal::SUPER_SLOWED,
    cal::SLOWED,
    cal::TEMPO,
    cal::SPED_UP,
    1.8,
];

#[test]
fn speed_changes_add_little_besides_the_input() {
    for speed in SPEEDS {
        let db = residual_db(speed, 1.0);
        assert!(db < -30.0, "speed {speed}: residual {db:.1} dB");
    }
}

#[test]
fn the_slowest_and_the_fastest_tempo_work() {
    let input = vec![[0.3_f32; 2]; 96_000];
    for speed in [0.1, 0.3, 2.0, 3.0] {
        let mut out = Vec::new();
        let mut engine = TimeStretch::new(speed);
        for block in input.chunks(960) {
            engine.push(block, &mut out);
        }
        let expected = 96_000.0 / speed;
        assert!(out.len() as f64 <= expected, "{speed}");
        assert!(
            out.len() as f64 > expected - 5_120.0 / speed - 4_096.0,
            "{speed}"
        );
        let middle = &out[out.len() / 4..out.len() / 2];
        assert!(middle.iter().all(|f| (f[0] - 0.3).abs() < 0.01), "{speed}");
    }
}

/// A drum keeps its shape: most of the energy of a click stays together.
#[test]
fn attacks_stay_short_and_single() {
    const GAP: usize = 12_000;
    let input: Vec<Frame> = (0..10 * GAP)
        .map(|n| {
            let k = (n % GAP) as f64;
            let noise = ((n as f64 * 12.9898).sin() * 43758.5453).fract();
            [(0.5 * noise * (-k / 60.0).exp()) as f32; 2]
        })
        .collect();
    for speed in [cal::SUPER_SLOWED, cal::SLOWED, cal::TEMPO, cal::SPED_UP] {
        let mut out = Vec::new();
        let mut engine = TimeStretch::new(speed);
        for block in input.chunks(960) {
            engine.push(block, &mut out);
        }
        for click in 3..8 {
            let at = (click as f64 * GAP as f64 / speed) as usize;
            let energy =
                |from: usize, to: usize| -> f32 { out[from..to].iter().map(|f| f[0] * f[0]).sum() };
            let share = energy(at - 240, at + 480) / energy(at - 4000, at + 4000);
            assert!(share > 0.85, "speed {speed}: {share}");
        }
    }
}

#[test]
fn opposite_phase_stereo_is_aligned_too() {
    for speed in SPEEDS {
        let db = residual_db(speed, -1.0);
        assert!(db < -30.0, "speed {speed}: residual {db:.1} dB");
    }
}
