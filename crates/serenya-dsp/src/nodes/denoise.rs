//! Reduction of steady background noise such as hiss and hum of a recording.
//!
//! The noise is what remains in each band when nothing plays: the minimum of
//! the smoothed power over the last seconds, taken as the median of a band so
//! that held notes do not count. Each bin is then turned down by the joint
//! estimate of Wolfe and Godsill with decision-directed smoothing, which leaves
//! no chirping behind.

use super::Node;
use crate::calibration::denoise as cal;
use crate::dsp::stft::{Spectrum, Stft};
use crate::dsp::{Frame, db_to_gain, hop_smoothing};

const BINS: usize = cal::FFT / 2 + 1;

struct Noise {
    /// Smoothed power of both channels per bin.
    power: Vec<f32>,
    /// Minima of the running part of the window, and of the finished ones.
    current: Vec<f32>,
    parts: [Vec<f32>; cal::PARTS],
    part: usize,
    frames: usize,
    /// Borders of the bands, their estimate, and the loudest they have been.
    edges: Vec<usize>,
    bands: Vec<f32>,
    loudest: Vec<f32>,
    sorted: Vec<f32>,
    /// Noise power per bin.
    level: Vec<f32>,
    /// Gain squared times the ratio of signal to noise, of the last frame.
    previous: Vec<f32>,
    gains: Vec<f32>,
    smooth: f32,
    decay: f32,
    /// Power per bin of noise that is always taken for noise.
    quiet: f32,
    floor: f32,
    limit: f32,
}

/// Borders a third of an octave apart, and never closer than the smallest
/// band that still has a meaningful median.
fn edges() -> Vec<usize> {
    let mut edges = vec![1];
    let mut at = 1;
    while at < BINS {
        at = ((at as f64 * cal::BAND_RATIO) as usize)
            .max(at + cal::BAND_BINS)
            .min(BINS);
        edges.push(at);
    }
    edges
}

impl Noise {
    fn new() -> Self {
        let edges = edges();
        let count = edges.len() - 1;
        Self {
            power: vec![0.0; BINS],
            current: vec![f32::MAX; BINS],
            parts: std::array::from_fn(|_| vec![f32::MAX; BINS]),
            part: 0,
            frames: 0,
            edges,
            bands: vec![0.0; count],
            loudest: vec![0.0; count],
            sorted: vec![0.0; BINS],
            level: vec![0.0; BINS],
            previous: vec![0.0; BINS],
            gains: vec![1.0; BINS],
            smooth: hop_smoothing(cal::HOP, cal::POWER_S) as f32,
            decay: hop_smoothing(cal::HOP * cal::PART_FRAMES, cal::LOUDEST_S) as f32,
            // Power of white noise in one bin: its variance times the sum of
            // the squared window, half the length.
            quiet: (db_to_gain(cal::ALWAYS_DB).powi(2) * cal::FFT as f64 / 2.0) as f32,
            floor: db_to_gain(cal::FLOOR_DB) as f32,
            limit: db_to_gain(cal::LIMIT_DB).powi(2) as f32,
        }
    }

    fn follow(&mut self, input: &[Spectrum; 2]) {
        let s = self.smooth;
        let mut silent = true;
        for (k, p) in self.power.iter_mut().enumerate() {
            let x = 0.5 * (input[0][k].norm_sqr() + input[1][k].norm_sqr());
            silent &= x < cal::SILENCE;
            *p = s * *p + (1.0 - s) * x;
        }
        // A pause between two songs says nothing about the noise in them.
        if silent {
            return;
        }
        self.frames += 1;
        // The smoothed power has to settle before its minimum means anything.
        if self.frames > cal::SETTLE_FRAMES {
            for (m, &p) in self.current.iter_mut().zip(&self.power) {
                *m = m.min(p);
            }
        }
        if self.frames == cal::SETTLE_FRAMES + cal::PART_FRAMES {
            self.frames = cal::SETTLE_FRAMES;
            self.close_part();
        }
    }

    fn close_part(&mut self) {
        std::mem::swap(&mut self.parts[self.part], &mut self.current);
        self.part = (self.part + 1) % cal::PARTS;
        self.current.fill(f32::MAX);
        for (i, w) in self.edges.windows(2).enumerate() {
            let sorted = &mut self.sorted[..w[1] - w[0]];
            for (v, k) in sorted.iter_mut().zip(w[0]..) {
                *v = self.parts.iter().fold(f32::MAX, |m, part| m.min(part[k]));
            }
            let middle = sorted.len() / 2;
            let median = *sorted.select_nth_unstable_by(middle, f32::total_cmp).1;
            let mean = self.power[w[0]..w[1]].iter().sum::<f32>() / (w[1] - w[0]) as f32;
            self.loudest[i] = mean.max(self.decay * self.loudest[i]);
            // Steady music is far above any noise worth removing.
            let limit = (self.limit * self.loudest[i]).max(self.quiet);
            self.bands[i] = (cal::BIAS * median).min(limit);
        }
        // Between the centres of the bands the level is interpolated.
        let centre = |i: usize| 0.5 * (self.edges[i] + self.edges[i + 1]) as f32;
        let last = self.bands.len() - 1;
        let mut i = 0;
        for (k, level) in self.level.iter_mut().enumerate() {
            let k = k as f32;
            while i + 1 < last && k > centre(i + 1) {
                i += 1;
            }
            let t = ((k - centre(i)) / (centre(i + 1) - centre(i))).clamp(0.0, 1.0);
            *level = self.bands[i] + t * (self.bands[i + 1] - self.bands[i]);
        }
    }

    fn apply(&mut self, input: &[Spectrum; 2], output: &mut [Spectrum; 2]) {
        self.follow(input);
        for (k, gain) in self.gains.iter_mut().enumerate() {
            let noise = self.level[k];
            let x = 0.5 * (input[0][k].norm_sqr() + input[1][k].norm_sqr());
            // More than 60 dB above the noise, or no noise known.
            if x >= 1.0e6 * noise {
                *gain = 1.0;
                self.previous[k] = 1.0e6;
                continue;
            }
            let posterior = (x / noise).max(1.0e-3);
            let prior = (cal::DIRECTED * self.previous[k]
                + (1.0 - cal::DIRECTED) * (posterior - 1.0).max(0.0))
            .max(cal::PRIOR_MIN);
            let root = (prior * prior + (1.0 + prior) * prior / posterior).sqrt();
            let g = ((prior + root) / (2.0 * (1.0 + prior))).min(1.0);
            self.previous[k] = g * g * posterior;
            *gain = g.max(self.floor);
        }
        for k in 0..BINS {
            let g = self.gains[k];
            for (out, x) in output.iter_mut().zip(input) {
                out[k] = x[k] * g;
            }
        }
    }
}

pub(crate) struct Denoise {
    stft: Stft<2, 2>,
    noise: Noise,
}

impl Denoise {
    pub(crate) fn new() -> Self {
        Self {
            stft: Stft::new(cal::FFT, cal::HOP),
            noise: Noise::new(),
        }
    }
}

impl Node for Denoise {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            *f = self.stft.tick(*f, |i, o| self.noise.apply(i, o));
        }
    }

    fn latency(&self) -> usize {
        self.stft.latency()
    }

    fn tail(&self) -> usize {
        cal::FFT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::{FS, Rng};

    /// Independent noise on both channels with this RMS level.
    fn hiss(rng: &mut Rng, db: f64) -> Frame {
        // A uniform value has a variance of 1/12.
        let gain = db_to_gain(db) * 12.0_f64.sqrt();
        [(); 2].map(|()| (gain * (rng.uniform() - 0.5)) as f32)
    }

    #[test]
    fn the_noise_level_is_estimated_without_bias() {
        let mut node = Denoise::new();
        let mut rng = Rng::new(3);
        let mut frames: Vec<Frame> = (0..12 * FS as usize)
            .map(|_| hiss(&mut rng, -52.0))
            .collect();
        node.process(&mut frames);
        let expected = db_to_gain(-52.0).powi(2) * cal::FFT as f64 / 2.0;
        for (i, &band) in node.noise.bands.iter().enumerate() {
            let db = 10.0 * (f64::from(band) / expected).log10();
            assert!(db.abs() < 2.5, "band {i}: {db:.1} dB");
        }
    }
}
