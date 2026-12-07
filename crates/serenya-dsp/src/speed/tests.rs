//! Speed changes must keep the programme clean: the output may only contain the
//! frequencies of the input.

use super::Stretch;
use super::wsola::TimeStretch;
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

const SPEEDS: [f64; 4] = [cal::SPED_UP, cal::SLOWED, cal::SUPER_SLOWED, cal::TEMPO];

#[test]
fn speed_changes_add_little_besides_the_input() {
    for speed in SPEEDS {
        let db = residual_db(speed, 1.0);
        assert!(db < -14.0, "speed {speed}: residual {db:.1} dB");
    }
}

#[test]
fn opposite_phase_stereo_is_aligned_too() {
    for speed in SPEEDS {
        let db = residual_db(speed, -1.0);
        assert!(db < -14.0, "speed {speed}: residual {db:.1} dB");
    }
}
