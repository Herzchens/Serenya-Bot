//! SP02 virtual surround with the measured MIT KEMAR responses.
//!
//! Attribution and terms for the embedded data are in `data/NOTICE`.

use realfft::num_complex::Complex;

use super::Node;
use crate::calibration::spatial as cal;
use crate::dsp::biquad::{Biquad, Coeffs};
use crate::dsp::convolver::Convolver;
use crate::dsp::delay::{AllPass, Delay};
use crate::dsp::fir::WindowedSinc;
use crate::dsp::stft::{RealFft, Spectrum};
use crate::dsp::{FS, Frame, db_to_gain};

/// Five speakers (FL, FR, C, SL, SR), two ears, 512 taps at 44.1 kHz.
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
    let filter = WindowedSinc::new(1.0, 8.0, HALF as f64, 2 * HALF as usize);
    let mut row = [0.0; 2 * HALF as usize];
    let mut out: Responses = Default::default();
    for n in 0..len {
        let t = n as f64 * step;
        let base = t.floor() as isize;
        let first = (base - HALF + 1).max(0) as usize;
        let last = ((base + HALF) as usize).min(KEMAR_TAPS - 1);
        let row = &mut row[..=last - first];
        filter.row(t - first as f64, row);
        for (source, out) in sources.iter().flatten().zip(out.iter_mut().flatten()) {
            let sum: f64 = source[first..=last]
                .iter()
                .zip(&*row)
                .map(|(sample, weight)| sample * weight)
                .sum();
            out.push((sum * step) as f32);
        }
    }
    out
}

const EQ_FFT: usize = 4096;

/// Spectrum with the inverse magnitude of `response` and minimal phase. The
/// measured ear colours everything as if it had no ear of its own; what is
/// left after this is the difference between the ears and the directions.
fn equaliser(fft: &mut RealFft, response: &[f32]) -> Spectrum {
    let bins = fft.bins();
    let mut spectrum = vec![Complex::default(); bins];
    fft.time().fill(0.0);
    fft.time()[..response.len()].copy_from_slice(response);
    fft.forward(&mut spectrum);
    let mut sums = vec![0.0_f64; bins + 1];
    for (k, x) in spectrum.iter().enumerate() {
        sums[k + 1] = sums[k] + f64::from(x.norm_sqr());
    }
    // Power averaged over a third of an octave: narrow notches stay.
    let smooth = |k: usize| {
        let (low, high) = ((k as f64 / 1.122) as usize, (k as f64 * 1.122) as usize + 1);
        let high = high.min(bins);
        (sums[high] - sums[low]) / (high - low) as f64
    };
    let reference = smooth((1000.0 / FS * EQ_FFT as f64) as usize);
    // At most 15 dB up, so that the bass the speaker lacked is not all noise.
    let mut log: Spectrum = (0..bins)
        .map(|k| {
            let power = smooth(k).max(reference / 30.0);
            Complex::new((-0.5 * power.ln()) as f32, 0.0)
        })
        .collect();
    fft.inverse(&log);
    let half = EQ_FFT / 2;
    let cepstrum = fft.time();
    cepstrum[1..half].iter_mut().for_each(|v| *v *= 2.0);
    cepstrum[half + 1..].fill(0.0);
    fft.forward(&mut log);
    log.iter().map(|x| x.exp()).collect()
}

/// `[from][ear]` for the front sides and the two rear speakers.
fn paths() -> [[Vec<f32>; 2]; 3] {
    let responses = hrirs();
    let mut fft = RealFft::new(EQ_FFT);
    let eq = equaliser(&mut fft, &responses[0][0]);
    let mut equalised = |response: &[f32]| -> Vec<f32> {
        let mut spectrum = vec![Complex::default(); eq.len()];
        fft.time().fill(0.0);
        fft.time()[..response.len()].copy_from_slice(response);
        fft.forward(&mut spectrum);
        for (x, e) in spectrum.iter_mut().zip(&eq) {
            *x *= e;
        }
        fft.inverse(&spectrum);
        let taps = cal::SURROUND_TAPS;
        fft.time()[..taps]
            .iter()
            .enumerate()
            .map(|(n, v)| v * ((taps - n) as f32 / (taps / 4) as f32).min(1.0))
            .collect()
    };
    let [near, far] = [0, 1].map(|ear| equalised(&responses[0][ear]));
    let front: Vec<f32> = near
        .iter()
        .zip(&far)
        .map(|(n, f)| cal::SURROUND_NEAR * n - cal::SURROUND_FAR * f)
        .collect();
    let opposite = front.iter().map(|v| -v).collect();
    let [rear_near, rear_far] = [0, 1].map(|ear| equalised(&responses[3][ear]));
    [
        [front, opposite],
        [rear_near.clone(), rear_far.clone()],
        [rear_far, rear_near],
    ]
}

/// Position of the strongest sample.
fn arrival(response: &[f32]) -> usize {
    let loudest =
        (0..response.len()).max_by(|&a, &b| response[a].abs().total_cmp(&response[b].abs()));
    loudest.unwrap_or(0)
}

/// SP02: the sides from the front, and what surrounds the music from behind,
/// both through measured ears. The middle passes unchanged, like in
/// [`ThreeD`](super::spatial::ThreeD).
pub(crate) struct Surround {
    high_pass: [Biquad; 2],
    decorrelate: [[AllPass; 3]; 2],
    rear: [Delay; 2],
    binaural: Convolver<3, 2>,
    mid: Delay,
    latency: usize,
    trim: f32,
}

impl Surround {
    pub(crate) fn new() -> Self {
        let cascade = |table: [(usize, f64); 3]| table.map(|(m, a)| AllPass::new(m, -a));
        let paths = paths();
        let latency = cal::SURROUND_PARTITION + arrival(&paths[0][0]);
        Self {
            high_pass: [Biquad::new(Coeffs::highpass(cal::SURROUND_HPF_HZ, 0.707)); 2],
            decorrelate: [cascade(cal::DECORRELATOR_1), cascade(cal::DECORRELATOR_2)],
            rear: [cal::SURROUND_DELAY, cal::SURROUND_DELAY].map(Delay::new),
            binaural: Convolver::new(cal::SURROUND_PARTITION, |from, ear| {
                paths[from][ear].clone()
            }),
            mid: Delay::new(latency),
            latency,
            trim: db_to_gain(cal::SURROUND_TRIM_DB) as f32,
        }
    }
}

impl Node for Surround {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            let mid = 0.5 * (f64::from(f[0]) + f64::from(f[1]));
            let side = 0.5 * (f64::from(f[0]) - f64::from(f[1]));
            let around = cal::SURROUND_REAR_SIDE * self.high_pass[0].tick(side);
            let depth = cal::SURROUND_REAR_MID * self.high_pass[1].tick(mid);
            let mut rear = [0.0_f32; 2];
            for (j, out) in rear.iter_mut().enumerate() {
                let x = if j == 0 {
                    depth + around
                } else {
                    depth - around
                };
                let x = self.decorrelate[j]
                    .iter_mut()
                    .fold(x, |x, stage| stage.tick(x));
                *out = self.rear[j].process(x, cal::SURROUND_DELAY) as f32;
            }
            let [l, r] = self.binaural.tick([side as f32, rear[0], rear[1]]);
            let mid = self.mid.process(mid, self.latency) as f32;
            *f = [self.trim * (mid + l), self.trim * (mid + r)];
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }

    fn tail(&self) -> usize {
        cal::SURROUND_DELAY + cal::SURROUND_TAPS + cal::SURROUND_PARTITION + 2400
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::fir::windowed_sinc;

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
                        source[i as usize] * windowed_sinc(1.0, 8.0, d / HALF as f64, d)
                    })
                    .sum();
                (sum * step) as f32
            })
            .collect()
    }

    #[test]
    fn every_response_is_resampled_as_defined() {
        for (speaker, ears) in hrirs().iter().enumerate() {
            for (ear, response) in ears.iter().enumerate() {
                let defined = by_definition(speaker, ear);
                assert_eq!(response.len(), defined.len(), "{speaker} {ear}");
                for (value, expected) in response.iter().zip(defined) {
                    let error = (value - expected).abs();
                    assert!(error < 1.0e-7, "{speaker} {ear}: {error}");
                }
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

    /// Gain in dB of a response at one frequency.
    fn db(h: &[f32], hz: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, &v) in h.iter().enumerate() {
            let w = std::f64::consts::TAU * hz * n as f64 / FS;
            re += f64::from(v) * w.cos();
            im += f64::from(v) * w.sin();
        }
        10.0 * (re * re + im * im).log10()
    }

    #[test]
    fn the_equaliser_takes_out_the_colour_and_keeps_the_direction() {
        let responses = hrirs();
        let mut fft = RealFft::new(EQ_FFT);
        let eq = equaliser(&mut fft, &responses[0][0]);
        let gain = |hz: f64| {
            let k = (hz / FS * EQ_FFT as f64).round() as usize;
            20.0 * f64::from(eq[k].norm()).log10()
        };
        for hz in [200.0, 500.0, 1000.0, 2000.0, 3000.0, 5000.0, 12000.0] {
            let level = db(&responses[0][0], hz) + gain(hz);
            assert!(level.abs() < 2.5, "{hz} Hz: {level:.1} dB");
        }
        // The ear away from the rear speaker hears less treble than the near.
        let [rear_near, rear_far] = &paths()[1];
        assert!(db(rear_near, 5000.0) > db(rear_far, 5000.0) + 6.0);
    }
}
