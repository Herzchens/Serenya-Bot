//! SP02 virtual surround with the measured MIT KEMAR responses.
//!
//! Attribution and terms for the embedded data are in `data/NOTICE`.

use realfft::num_complex::Complex;

use super::Node;
use crate::calibration::spatial as cal;
use crate::dsp::biquad::{Biquad, Coeffs};
use crate::dsp::convolver::Convolver;
use crate::dsp::delay::{AllPass, Delay};
use crate::dsp::fir::{Kaiser, sinc};
use crate::dsp::stft::{Spectrum, Stft};
use crate::dsp::{Frame, hop_smoothing};

/// Five virtual speakers (FL, FR, C, SL, SR), two ears, 512 taps at 44.1 kHz.
static KEMAR: &[u8] = include_bytes!("../../data/kemar_5ch_44k1_i16le.bin");
const KEMAR_TAPS: usize = 512;
const KEMAR_RATE: f64 = 44100.0;

const HALF: isize = 32;

/// `[speaker][ear]`
pub(crate) type Responses = [[Vec<f32>; 2]; 5];

/// Loads every response and resamples it to 48 kHz, preserving its gain. The
/// filter for a point in time is the same for all of them.
pub(crate) fn hrirs() -> Responses {
    let source = |speaker: usize, ear: usize| -> Vec<f64> {
        let start = (speaker * 2 + ear) * KEMAR_TAPS * 2;
        KEMAR[start..start + KEMAR_TAPS * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0)
            .collect()
    };
    let sources: [[Vec<f64>; 2]; 5] =
        std::array::from_fn(|speaker| std::array::from_fn(|ear| source(speaker, ear)));
    let step = KEMAR_RATE / crate::dsp::FS;
    let len = (KEMAR_TAPS as f64 / step).ceil() as usize;
    let window = Kaiser::new(8.0);
    let mut out: Responses = Default::default();
    for n in 0..len {
        let t = n as f64 * step;
        let base = t.floor() as isize;
        let first = (base - HALF + 1).max(0) as usize;
        let last = ((base + HALF) as usize).min(KEMAR_TAPS - 1);
        let filter: Vec<(f64, f64)> = (first..=last)
            .map(|i| {
                let d = t - i as f64;
                (sinc(d), window.at(d / HALF as f64))
            })
            .collect();
        for (source, out) in sources.iter().flatten().zip(out.iter_mut().flatten()) {
            let sum: f64 = source[first..=last]
                .iter()
                .zip(&filter)
                .map(|(sample, (sinc, window))| sample * sinc * window)
                .sum();
            out.push((sum * step) as f32);
        }
    }
    out
}

/// First sample above 10 % of the peak in the centre response.
fn onset(responses: &Responses) -> usize {
    let h = &responses[2][0];
    let peak = h.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
    h.iter().position(|v| v.abs() > 0.1 * peak).unwrap_or(0)
}

struct Upmix {
    p_ll: Vec<f32>,
    p_rr: Vec<f32>,
    p_lr: Vec<f32>,
    lambda: f32,
}

impl Upmix {
    /// Outputs `X_FL`, `X_FR`, `X_C` from the coherence mask.
    fn apply(&mut self, input: &[Spectrum; 2], output: &mut [Spectrum; 3]) {
        let l = self.lambda;
        for k in 0..self.p_ll.len() {
            let (a, b): (Complex<f32>, Complex<f32>) = (input[0][k], input[1][k]);
            self.p_ll[k] = l * self.p_ll[k] + (1.0 - l) * a.norm_sqr();
            self.p_rr[k] = l * self.p_rr[k] + (1.0 - l) * b.norm_sqr();
            self.p_lr[k] = l * self.p_lr[k] + (1.0 - l) * (a * b.conj()).re;
            let rho = self.p_lr[k] / ((self.p_ll[k] * self.p_rr[k]).sqrt() + 1.0e-12);
            let centre = (a + b) * 0.5 * rho.clamp(0.0, 1.0);
            output[0][k] = a - centre * 0.2;
            output[1][k] = b - centre * 0.2;
            output[2][k] = centre * 0.4;
        }
    }
}

/// SP02.
pub(crate) struct Surround {
    stft: Stft<2, 3>,
    upmix: Upmix,
    hpf: Biquad,
    decorrelate: [[AllPass; 3]; 2],
    delay: [Delay; 2],
    binaural: Convolver<5, 2>,
    latency: usize,
}

impl Surround {
    pub(crate) fn new() -> Self {
        let stft = Stft::new(cal::SURROUND_FFT, cal::SURROUND_HOP);
        let bins = cal::SURROUND_FFT / 2 + 1;
        let cascade = |table: [(usize, f64); 3]| table.map(|(m, a)| AllPass::new(m, -a));
        let responses = hrirs();
        let latency = stft.latency() + cal::SURROUND_PARTITION + onset(&responses);
        let binaural = Convolver::new(cal::SURROUND_PARTITION, |speaker, ear| {
            responses[speaker][ear].clone()
        });
        Self {
            upmix: Upmix {
                p_ll: vec![0.0; bins],
                p_rr: vec![0.0; bins],
                p_lr: vec![0.0; bins],
                lambda: hop_smoothing(cal::SURROUND_HOP, cal::SURROUND_COHERENCE_S) as f32,
            },
            hpf: Biquad::new(Coeffs::highpass(cal::SURROUND_HPF_HZ, 0.707)),
            decorrelate: [cascade(cal::DECORRELATOR_1), cascade(cal::DECORRELATOR_2)],
            delay: [Delay::new(stft.latency()), Delay::new(stft.latency())],
            stft,
            binaural,
            latency,
        }
    }
}

impl Node for Surround {
    fn process(&mut self, frames: &mut [Frame]) {
        let d = self.stft.latency();
        for f in frames {
            let upmix = &mut self.upmix;
            let [fl, fr, c] = self.stft.tick([f[0], f[1]], |i, o| upmix.apply(i, o));
            let s = self.hpf.tick(0.5 * (f[0] as f64 - f[1] as f64));
            let mut surround = [0.0_f32; 2];
            for (j, out) in surround.iter_mut().enumerate() {
                let mut x = s;
                for ap in &mut self.decorrelate[j] {
                    x = ap.tick(x);
                }
                let sign = if j == 0 { 0.38 } else { -0.38 };
                *out = (sign * self.delay[j].process(x, d)) as f32;
            }
            let [l, r] = self.binaural.tick([fl, fr, c, surround[0], surround[1]]);
            *f = [l * cal::SURROUND_GAIN, r * cal::SURROUND_GAIN];
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }

    fn tail(&self) -> usize {
        cal::SURROUND_FFT + cal::SURROUND_PARTITION + 2400
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hrir(speaker: usize, ear: usize) -> Vec<f32> {
        std::mem::take(&mut hrirs()[speaker][ear])
    }

    /// One response by the plain formula.
    fn by_definition(speaker: usize, ear: usize) -> Vec<f32> {
        let start = (speaker * 2 + ear) * KEMAR_TAPS * 2;
        let source: Vec<f64> = KEMAR[start..start + KEMAR_TAPS * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0)
            .collect();
        let step = KEMAR_RATE / crate::dsp::FS;
        let len = (KEMAR_TAPS as f64 / step).ceil() as usize;
        (0..len)
            .map(|n| {
                let t = n as f64 * step;
                let base = t.floor() as isize;
                let sum: f64 = (base - HALF + 1..=base + HALF)
                    .filter(|&i| i >= 0 && (i as usize) < KEMAR_TAPS)
                    .map(|i| {
                        let d = t - i as f64;
                        source[i as usize] * sinc(d) * Kaiser::new(8.0).at(d / HALF as f64)
                    })
                    .sum();
                (sum * step) as f32
            })
            .collect()
    }

    #[test]
    fn sharing_the_filter_changes_no_bit_of_a_response() {
        for (speaker, ears) in hrirs().iter().enumerate() {
            for (ear, response) in ears.iter().enumerate() {
                assert_eq!(*response, by_definition(speaker, ear), "{speaker} {ear}");
            }
        }
    }

    #[test]
    fn measured_responses_keep_the_interaural_cues() {
        let energy = |h: &[f32]| h.iter().map(|v| v * v).sum::<f32>();
        // FL (left of the head) is louder at the left ear, and the head is
        // symmetric in this data set.
        assert!(energy(&hrir(0, 0)) > 4.0 * energy(&hrir(0, 1)));
        assert!(energy(&hrir(3, 0)) > 10.0 * energy(&hrir(3, 1)));
        assert_eq!(hrir(0, 0), hrir(1, 1));
        assert_eq!(hrir(2, 0), hrir(2, 1));
        assert_eq!(hrir(0, 0).len(), 558);
    }

    #[test]
    fn resampling_preserves_low_frequency_gain() {
        // Compare the response at 500 Hz in both rates.
        let magnitude = |h: &[f64], rate: f64| {
            let (mut re, mut im) = (0.0, 0.0);
            for (n, v) in h.iter().enumerate() {
                let w = std::f64::consts::TAU * 500.0 * n as f64 / rate;
                re += v * w.cos();
                im += v * w.sin();
            }
            (re * re + im * im).sqrt()
        };
        let source: Vec<f64> = KEMAR[4 * 1024..5 * 1024]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0)
            .collect();
        let resampled: Vec<f64> = hrir(2, 0).iter().map(|&v| v as f64).collect();
        let a = magnitude(&source, KEMAR_RATE);
        let b = magnitude(&resampled, crate::dsp::FS);
        assert!((b / a - 1.0).abs() < 0.01, "{a} {b}");
    }

    #[test]
    fn coherent_input_moves_to_the_centre_channel() {
        let mut upmix = Upmix {
            p_ll: vec![0.0],
            p_rr: vec![0.0],
            p_lr: vec![0.0],
            lambda: 0.0,
        };
        let x = Complex::new(1.0, 0.5);
        let input = [vec![x], vec![x]];
        let mut out = [vec![x], vec![x], vec![x]];
        upmix.apply(&input, &mut out);
        assert!((out[2][0] - x * 0.4).norm() < 1e-6);
        assert!((out[0][0] - x * 0.8).norm() < 1e-6);
        let input = [vec![x], vec![-x]];
        upmix.apply(&input, &mut out);
        assert!(out[2][0].norm() < 1e-6);
        assert!((out[0][0] - x).norm() < 1e-6);
    }
}
