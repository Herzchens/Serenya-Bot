//! EN04 tape-style lo-fi.
//!
//! wow/flutter -> band limit -> oversampled saturation -> DC blocker ->
//! 24 kHz band-limited rate reduction -> 12-bit TPDF quantiser -> noise.

use std::f64::consts::{SQRT_2, TAU};

use super::Node;
use crate::calibration::enhanced as cal;
use crate::dsp::biquad::{Biquad, Coeffs, FirstOrder};
use crate::dsp::delay::Delay;
use crate::dsp::fir::{Fir, lowpass};
use crate::dsp::{FS, Frame, Lfo, Rng};

/// Odd FIR length of the 4x up/down filters; the round trip delays 16 samples.
const OVERSAMPLE_TAPS: usize = 16 * cal::OVERSAMPLE + 1;
/// FIR length of the rate reduction filters; the round trip delays 64 samples.
const DECIMATE_TAPS: usize = 65;
const FIR_DELAY: usize = (OVERSAMPLE_TAPS - 1) / cal::OVERSAMPLE + (DECIMATE_TAPS - 1);
const BUTTERWORTH_Q: f64 = SQRT_2 / 2.0;

/// `f(x) = (tanh(d (x + b)) - tanh(d b)) / (d sech^2(d b))`.
#[inline]
pub(crate) fn saturate(x: f64, drive: f64, bias: f64) -> f64 {
    let t = (drive * bias).tanh();
    ((drive * (x + bias)).tanh() - t) / (drive * (1.0 - t * t))
}

/// Spec quantiser: `clamp(round(Q x + eta), -Q, Q - 1) / Q`.
#[inline]
pub(crate) fn quantise(x: f64, bits: u32, dither: f64) -> f64 {
    let q = (1u32 << (bits - 1)) as f64;
    (q * x + dither).round().clamp(-q, q - 1.0) / q
}

struct Channel {
    wow: Delay,
    lpf: Biquad,
    hpf: Biquad,
    up: Fir,
    down: Fir,
    dc: FirstOrder,
    decimate: Fir,
    interpolate: Fir,
    noise: Biquad,
    rng: Rng,
}

/// EN04.
pub(crate) struct Lofi {
    channels: [Channel; 2],
    wow: Lfo,
    flutter: Lfo,
    phase: usize,
    noise_gain: f64,
}

/// `sqrt(sum h^2)` of the noise band-pass: its output RMS for unit white noise.
pub(crate) fn noise_rms() -> f64 {
    let mut f = Biquad::new(Coeffs::bandpass_edges(cal::NOISE_BAND.0, cal::NOISE_BAND.1));
    let mut energy = 0.0;
    for n in 0..48000 {
        let h = f.tick(if n == 0 { 1.0 } else { 0.0 });
        energy += h * h;
    }
    energy.sqrt()
}

impl Lofi {
    pub(crate) fn new() -> Self {
        let os = cal::OVERSAMPLE as f64;
        let up = lowpass(OVERSAMPLE_TAPS, 0.45 / os, 7.0);
        let cutoff = cal::LOFI_LPF_HZ.min(0.45 * FS / cal::DECIMATION as f64);
        let reduce = lowpass(DECIMATE_TAPS, cutoff / FS, 7.0);
        let channel = |seed: u64| Channel {
            wow: Delay::new(2 * cal::WOW_BASE_DELAY + 4),
            lpf: Biquad::new(Coeffs::lowpass(cal::LOFI_LPF_HZ, BUTTERWORTH_Q)),
            hpf: Biquad::new(Coeffs::highpass(cal::LOFI_HPF_HZ, BUTTERWORTH_Q)),
            up: Fir::new(up.clone()),
            down: Fir::new(up.clone()),
            dc: FirstOrder::dc_blocker(cal::DC_BLOCK_HZ),
            decimate: Fir::new(reduce.clone()),
            interpolate: Fir::new(reduce.clone()),
            noise: Biquad::new(Coeffs::bandpass_edges(cal::NOISE_BAND.0, cal::NOISE_BAND.1)),
            rng: Rng::new(seed),
        };
        Self {
            channels: [
                channel(0x9E37_79B9_7F4A_7C15),
                channel(0xD1B5_4A32_D192_ED03),
            ],
            wow: Lfo::new(cal::WOW_HZ, 0.0),
            flutter: Lfo::new(cal::FLUTTER_HZ, 0.0),
            phase: 0,
            noise_gain: 10.0_f64.powf(cal::NOISE_DB / 20.0) / noise_rms(),
        }
    }
}

impl Node for Lofi {
    fn process(&mut self, frames: &mut [Frame]) {
        let os = cal::OVERSAMPLE;
        for f in frames {
            let delay = cal::WOW_BASE_DELAY as f64
                + FS * cal::WOW_S * (TAU * self.wow.tick()).sin()
                + FS * cal::FLUTTER_S * (TAU * self.flutter.tick()).sin();
            let keep = self.phase == 0;
            self.phase = (self.phase + 1) % cal::DECIMATION;
            for (sample, c) in f.iter_mut().zip(&mut self.channels) {
                c.wow.push(*sample as f64);
                let x = c.wow.read_frac(delay);
                let x = c.lpf.tick(c.hpf.tick(x));

                let mut y = 0.0;
                for i in 0..os {
                    c.up.push(if i == 0 { x * os as f64 } else { 0.0 });
                    c.down.push(saturate(
                        c.up.output(),
                        cal::SATURATION_DRIVE,
                        cal::SATURATION_BIAS,
                    ));
                    if i == 0 {
                        y = c.down.output();
                    }
                }
                let y = c.dc.tick(y);

                c.decimate.push(y);
                let held = if keep {
                    c.decimate.output() * cal::DECIMATION as f64
                } else {
                    0.0
                };
                let y = c.interpolate.tick(held);

                let dither = c.rng.uniform() - c.rng.uniform();
                let y = quantise(y, cal::BITS, dither);
                // Uniform noise on [-sqrt 3, sqrt 3] has unit variance.
                let white = (2.0 * c.rng.uniform() - 1.0) * 3.0_f64.sqrt();
                let noise = c.noise.tick(white) * self.noise_gain;
                *sample = (y + noise) as f32;
            }
        }
    }

    fn latency(&self) -> usize {
        cal::WOW_BASE_DELAY + FIR_DELAY
    }

    fn tail(&self) -> usize {
        // The noise floor never decays; only the programme tail is rendered.
        2400
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_delay_satisfies_the_causality_bound() {
        assert!(cal::WOW_BASE_DELAY as f64 >= FS * (cal::WOW_S + cal::FLUTTER_S) + 1.0);
    }

    #[test]
    fn saturation_is_normalised_at_the_origin() {
        let (d, b) = (cal::SATURATION_DRIVE, cal::SATURATION_BIAS);
        assert!(saturate(0.0, d, b).abs() < 1e-15);
        let slope = (saturate(1e-6, d, b) - saturate(-1e-6, d, b)) / 2e-6;
        assert!((slope - 1.0).abs() < 1e-6);
        assert!(saturate(0.5, d, b) != -saturate(-0.5, d, b));
    }

    #[test]
    fn dither_noise_level_matches_the_spec() {
        // 12-bit TPDF dither on silence: -72.2 dBFS RMS.
        let mut rng = Rng::new(7);
        let n = 400_000;
        let energy: f64 = (0..n)
            .map(|_| quantise(0.0, 12, rng.uniform() - rng.uniform()).powi(2))
            .sum();
        let db = 10.0 * (energy / n as f64).log10();
        assert!((db + 72.2).abs() < 0.2, "{db}");
        assert_eq!(quantise(2.0, 12, 0.0), 2047.0 / 2048.0);
        assert_eq!(quantise(-2.0, 12, 0.0), -1.0);
    }

    #[test]
    fn noise_floor_is_minus_sixty_dbfs_plus_dither() {
        let mut node = Lofi::new();
        let mut frames = vec![[0.0_f32; 2]; 96000];
        node.process(&mut frames);
        let energy: f64 = frames[4800..]
            .iter()
            .map(|f| (f[0] as f64).powi(2))
            .sum::<f64>()
            / (frames.len() - 4800) as f64;
        let expected = 10.0_f64.powf(-60.0 / 10.0) + 10.0_f64.powf(-72.2 / 10.0);
        let error_db = 10.0 * (energy / expected).log10();
        assert!(error_db.abs() < 0.5, "{error_db}");
    }
}
