//! Phase vocoder with identity phase locking. Output position `k` corresponds
//! to input position `k / alpha`.

use std::f32::consts::{PI, TAU};

use realfft::num_complex::Complex;

use super::{MAX_PUSH, Window};
use crate::calibration::speed as cal;
use crate::dsp::Frame;
use crate::dsp::stft::{RealFft, Spectrum, hann};

pub(crate) fn princarg(phase: f32) -> f32 {
    phase - TAU * ((phase + PI) / TAU).floor()
}

/// SD04 transient detector: `SF > median(SF) + lambda MAD(SF)`.
struct Flux {
    magnitude: Vec<f32>,
    history: [f32; cal::FLUX_WINDOW],
    next: usize,
}

fn median(values: &mut [f32]) -> f32 {
    let mid = values.len() / 2;
    *values.select_nth_unstable_by(mid, f32::total_cmp).1
}

impl Flux {
    fn detect(&mut self, left: &Spectrum, right: &Spectrum) -> bool {
        let (mut rise, mut previous) = (0.0_f32, 1.0e-6_f32);
        for ((last, l), r) in self.magnitude.iter_mut().zip(left).zip(right) {
            let mag = 0.5 * (l.norm() + r.norm());
            rise += (mag - *last).max(0.0);
            previous += *last;
            *last = mag;
        }
        let flux = rise / previous;
        let mut sorted = self.history;
        let mid = median(&mut sorted);
        let mut deviation = self.history.map(|v| (v - mid).abs());
        let threshold = mid + cal::FLUX_LAMBDA * median(&mut deviation);
        self.history[self.next] = flux;
        self.next = (self.next + 1) % cal::FLUX_WINDOW;
        flux > threshold && flux > cal::FLUX_FLOOR
    }
}

struct Channel {
    spectrum: Spectrum,
    phase: Vec<f32>,
    previous: Vec<f32>,
    synthesis: Vec<f32>,
    magnitude: Vec<f32>,
}

impl Channel {
    /// Rotates each region of influence so its peak advances coherently.
    fn lock(&mut self, peaks: &mut Vec<usize>, hs: f32, ha: f32, reset: bool, n: usize) {
        let bins = self.spectrum.len();
        for k in 0..bins {
            self.phase[k] = self.spectrum[k].arg();
            self.magnitude[k] = self.spectrum[k].norm_sqr();
        }
        let mag = &self.magnitude;
        peaks.clear();
        peaks.extend((0..bins).filter(|&k| {
            let lo = k.saturating_sub(2);
            let hi = (k + 2).min(bins - 1);
            mag[k] > 1.0e-14
                && (lo..=hi).all(|j| j == k || mag[k] > mag[j] || (mag[k] == mag[j] && j > k))
        }));
        if peaks.is_empty() {
            self.synthesis.copy_from_slice(&self.phase);
        } else {
            let mut start = 0;
            for (i, &peak) in peaks.iter().enumerate() {
                let end = peaks.get(i + 1).map_or(bins, |&next| (peak + next) / 2 + 1);
                let rotation = if reset {
                    0.0
                } else {
                    let omega = TAU * peak as f32 / n as f32;
                    let delta = princarg(self.phase[peak] - self.previous[peak] - omega * ha);
                    let frequency = omega + delta / ha;
                    self.synthesis[peak] + hs * frequency - self.phase[peak]
                };
                let turn = Complex::from_polar(1.0, rotation);
                for k in start..end {
                    // Peaks are visited in order and each reads only its own
                    // synthesis phase, which lies inside its region.
                    self.synthesis[k] = princarg(self.phase[k] + rotation);
                    self.spectrum[k] *= turn;
                }
                start = end;
            }
        }
        self.previous.copy_from_slice(&self.phase);
    }
}

pub(crate) struct Vocoder {
    alpha: f64,
    n: usize,
    hop: usize,
    fft: RealFft,
    window: Vec<f32>,
    input: Window,
    frame: u64,
    centre: i64,
    channels: [Channel; 2],
    peaks: Vec<usize>,
    overlap: Vec<Frame>,
    norm: Vec<f32>,
    flux: Option<Flux>,
}

impl Vocoder {
    pub(crate) fn new(alpha: f64, transient_reset: bool) -> Self {
        let (n, hop) = (cal::VOCODER_FFT, cal::VOCODER_HOP);
        let fft = RealFft::new(n);
        let bins = fft.bins();
        let channel = || Channel {
            spectrum: vec![Complex::default(); bins],
            phase: vec![0.0; bins],
            previous: vec![0.0; bins],
            synthesis: vec![0.0; bins],
            magnitude: vec![0.0; bins],
        };
        Self {
            alpha,
            n,
            hop,
            fft,
            window: hann(n),
            input: Window::new(n / 2, 4 * n + 4 * MAX_PUSH),
            frame: 0,
            centre: 0,
            channels: [channel(), channel()],
            peaks: Vec::with_capacity(bins),
            overlap: vec![[0.0; 2]; n],
            norm: vec![0.0; n],
            flux: transient_reset.then(|| Flux {
                magnitude: vec![0.0; bins],
                history: [0.0; cal::FLUX_WINDOW],
                next: 0,
            }),
        }
    }

    fn analysis_centre(&self, frame: u64) -> i64 {
        (frame as f64 * self.hop as f64 / self.alpha).round() as i64
    }

    /// Accepts up to `MAX_PUSH` frames.
    pub(crate) fn push(&mut self, input: &[Frame], output: &mut Vec<Frame>) {
        self.input.extend(input);
        let half = (self.n / 2) as i64;
        loop {
            let centre = self.analysis_centre(self.frame);
            if centre + half > self.input.end() {
                break;
            }
            self.synthesise(centre, output);
            self.centre = centre;
            self.frame += 1;
            let next = self.analysis_centre(self.frame);
            self.input.discard_before(next - half);
        }
    }

    fn synthesise(&mut self, centre: i64, output: &mut Vec<Frame>) {
        let (n, hop) = (self.n, self.hop);
        let segment = self.input.slice(centre - (n / 2) as i64, n);
        for (c, channel) in self.channels.iter_mut().enumerate() {
            for ((t, x), &w) in self.fft.time().iter_mut().zip(segment).zip(&self.window) {
                *t = x[c] * w;
            }
            self.fft.forward(&mut channel.spectrum);
        }
        let transient = match &mut self.flux {
            Some(flux) => flux.detect(&self.channels[0].spectrum, &self.channels[1].spectrum),
            None => false,
        };
        let reset = self.frame == 0 || transient;
        let ha = (centre - self.centre).max(1) as f32;
        for (c, channel) in self.channels.iter_mut().enumerate() {
            channel.lock(&mut self.peaks, hop as f32, ha, reset, n);
            self.fft.inverse(&channel.spectrum);
            for ((o, &t), &w) in self
                .overlap
                .iter_mut()
                .zip(self.fft.time().iter())
                .zip(&self.window)
            {
                o[c] += t * w;
            }
        }
        for (d, &w) in self.norm.iter_mut().zip(&self.window) {
            *d += w * w;
        }
        // The first `hop` samples of this frame position are now complete.
        let start = (self.frame * hop as u64) as i64 - (n / 2) as i64;
        for (i, (o, &d)) in self.overlap[..hop].iter().zip(&self.norm).enumerate() {
            if start + i as i64 >= 0 {
                let g = 1.0 / (1.0e-9 + d);
                output.push([o[0] * g, o[1] * g]);
            }
        }
        self.overlap.copy_within(hop.., 0);
        self.overlap[n - hop..].fill([0.0; 2]);
        self.norm.copy_within(hop.., 0);
        self.norm[n - hop..].fill(0.0);
    }
}
