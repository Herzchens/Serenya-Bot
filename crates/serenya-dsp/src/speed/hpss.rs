//! SD03-SD05: harmonic/percussive separation, phase vocoder on the harmonic
//! part and WSOLA on the percussive part.

use realfft::num_complex::Complex;

use super::vocoder::Vocoder;
use super::wsola::Wsola;
use super::{MAX_PUSH, Stretch};
use crate::calibration::speed as cal;
use crate::dsp::Frame;
use crate::dsp::stft::{Spectrum, Stft};

const FRAMES: usize = 2 * cal::HPSS_TIME_HALF + 1;
const BINS: usize = cal::HPSS_FFT / 2 + 1;
/// Separation delay: STFT latency plus the time-median lookahead.
const SEPARATION_DELAY: usize = cal::HPSS_FFT + cal::HPSS_TIME_HALF * cal::HPSS_HOP;

/// Soft harmonic mask `H^q / (H^q + P^q + eps)`.
pub(crate) fn harmonic_mask(h: f32, p: f32) -> f32 {
    let h = h.powi(cal::HPSS_POWER);
    let p = p.powi(cal::HPSS_POWER);
    h / (h + p + 1.0e-12)
}

struct Separator {
    spectra: Vec<[Spectrum; 2]>,
    magnitude: Vec<Vec<f32>>,
    newest: usize,
}

impl Separator {
    fn new() -> Self {
        let zero = || vec![Complex::default(); BINS];
        Self {
            spectra: (0..FRAMES).map(|_| [zero(), zero()]).collect(),
            magnitude: vec![vec![0.0; BINS]; FRAMES],
            newest: 0,
        }
    }

    /// Stores the new frame and emits the masked centre frame as
    /// `[harmonic L, harmonic R, percussive L, percussive R]`.
    fn apply(&mut self, input: &[Spectrum; 2], output: &mut [Spectrum; 4]) {
        self.newest = (self.newest + 1) % FRAMES;
        for (stored, x) in self.spectra[self.newest].iter_mut().zip(input) {
            stored.copy_from_slice(x);
        }
        for (k, m) in self.magnitude[self.newest].iter_mut().enumerate() {
            *m = 0.5 * (input[0][k].norm() + input[1][k].norm());
        }
        let centre = (self.newest + FRAMES - cal::HPSS_TIME_HALF) % FRAMES;
        let half = cal::HPSS_FREQ_HALF;
        let mut over_time = [0.0_f32; FRAMES];
        let mut over_frequency = [0.0_f32; 2 * cal::HPSS_FREQ_HALF + 1];
        for k in 0..BINS {
            for (v, frame) in over_time.iter_mut().zip(&self.magnitude) {
                *v = frame[k];
            }
            let h = *over_time
                .select_nth_unstable_by(cal::HPSS_TIME_HALF, f32::total_cmp)
                .1;
            for (j, v) in over_frequency.iter_mut().enumerate() {
                let bin = (k + j).saturating_sub(half).min(BINS - 1);
                *v = self.magnitude[centre][bin];
            }
            let p = *over_frequency
                .select_nth_unstable_by(half, f32::total_cmp)
                .1;
            let mask = harmonic_mask(h, p);
            for c in 0..2 {
                let x = self.spectra[centre][c][k];
                output[c][k] = x * mask;
                output[2 + c][k] = x * (1.0 - mask);
            }
        }
    }
}

/// Splits a stream into harmonic and percussive signals that sum to the input
/// delayed by [`SEPARATION_DELAY`].
pub(crate) struct Hpss {
    stft: Stft<2, 4>,
    separator: Separator,
}

impl Hpss {
    pub(crate) fn new() -> Self {
        Self {
            stft: Stft::new(cal::HPSS_FFT, cal::HPSS_HOP),
            separator: Separator::new(),
        }
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: Frame) -> (Frame, Frame) {
        let separator = &mut self.separator;
        let y = self.stft.tick(x, |i, o| separator.apply(i, o));
        ([y[0], y[1]], [y[2], y[3]])
    }
}

/// Pitch-preserving speed change by factor `speed`.
pub(crate) struct TimeStretch {
    speed: f64,
    hpss: Hpss,
    /// Separation preroll still to be dropped.
    skip: usize,
    harmonic_in: Vec<Frame>,
    percussive_in: Vec<Frame>,
    vocoder: Vocoder,
    wsola: Wsola,
    harmonic_out: Vec<Frame>,
    percussive_out: Vec<Frame>,
}

impl TimeStretch {
    /// `adaptive` enables the SD04 transient threshold.
    pub(crate) fn new(speed: f64, adaptive: bool) -> Self {
        let alpha = 1.0 / speed;
        Self {
            speed,
            hpss: Hpss::new(),
            skip: SEPARATION_DELAY,
            harmonic_in: Vec::with_capacity(MAX_PUSH),
            percussive_in: Vec::with_capacity(MAX_PUSH),
            vocoder: Vocoder::new(alpha, adaptive),
            wsola: Wsola::new(alpha),
            harmonic_out: Vec::with_capacity(16 * MAX_PUSH),
            percussive_out: Vec::with_capacity(16 * MAX_PUSH),
        }
    }
}

impl Stretch for TimeStretch {
    fn push(&mut self, input: &[Frame], output: &mut Vec<Frame>) {
        self.harmonic_in.clear();
        self.percussive_in.clear();
        for &x in input {
            let (h, p) = self.hpss.tick(x);
            if self.skip > 0 {
                self.skip -= 1;
            } else {
                self.harmonic_in.push(h);
                self.percussive_in.push(p);
            }
        }
        self.vocoder.push(&self.harmonic_in, &mut self.harmonic_out);
        self.wsola
            .push(&self.percussive_in, &mut self.percussive_out);
        let ready = self.harmonic_out.len().min(self.percussive_out.len());
        output.extend(
            self.harmonic_out
                .drain(..ready)
                .zip(self.percussive_out.drain(..ready))
                .map(|(h, p)| [h[0] + p[0], h[1] + p[1]]),
        );
    }

    fn rate(&self) -> f64 {
        self.speed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separation_reconstructs_the_delayed_input() {
        let mut hpss = Hpss::new();
        let x = |n: usize| {
            ((n as f32 * 0.0731).sin() * 0.4) + if n.is_multiple_of(997) { 0.5 } else { 0.0 }
        };
        for n in 0..40000 {
            let (h, p) = hpss.tick([x(n), -x(n)]);
            if n >= SEPARATION_DELAY + cal::HPSS_FFT {
                let expected = x(n - SEPARATION_DELAY);
                assert!((h[0] + p[0] - expected).abs() < 1e-4, "{n}");
                assert!((h[1] + p[1] + expected).abs() < 1e-4, "{n}");
            }
        }
    }

    #[test]
    fn tones_are_harmonic_and_clicks_are_percussive() {
        let energy = |signal: &dyn Fn(usize) -> f32| {
            let mut hpss = Hpss::new();
            let (mut eh, mut ep) = (0.0_f32, 0.0_f32);
            for n in 0..60000 {
                let (h, p) = hpss.tick([signal(n); 2]);
                if n > 20000 {
                    eh += h[0] * h[0];
                    ep += p[0] * p[0];
                }
            }
            eh / (eh + ep)
        };
        assert!(energy(&|n| (n as f32 * 0.0576).sin()) > 0.95);
        assert!(energy(&|n| if n % 9600 < 4 { 1.0 } else { 0.0 }) < 0.2);
    }
}
