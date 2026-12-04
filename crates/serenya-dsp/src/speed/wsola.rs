//! Waveform-similarity overlap-add. Output position `k` corresponds to input
//! position `k / alpha`.

use super::{MAX_PUSH, Window};
use crate::calibration::speed as cal;
use crate::dsp::Frame;
use crate::dsp::stft::hann;

pub(crate) struct Wsola {
    alpha: f64,
    window: Vec<f32>,
    input: Window,
    frame: u64,
    /// Input start of the previously copied segment.
    previous: i64,
    target: Vec<f32>,
    region: Vec<f32>,
    overlap: Vec<Frame>,
    norm: Vec<f32>,
}

/// Normalised cross-correlation using every `step`-th sample.
fn similarity(a: &[f32], b: &[f32], step: usize) -> f32 {
    let (mut dot, mut energy) = (0.0_f32, 1.0e-9_f32);
    for (&x, &y) in a.iter().zip(b).step_by(step) {
        dot += x * y;
        energy += x * x;
    }
    dot / energy.sqrt()
}

impl Wsola {
    pub(crate) fn new(alpha: f64) -> Self {
        let n = cal::WSOLA_FRAME;
        let lead = n / 2 + cal::WSOLA_SEARCH;
        Self {
            alpha,
            window: hann(n),
            input: Window::new(lead, 8 * n + 4 * MAX_PUSH),
            frame: 0,
            previous: 0,
            target: vec![0.0; n],
            region: vec![0.0; n + 2 * cal::WSOLA_SEARCH],
            overlap: vec![[0.0; 2]; n],
            norm: vec![0.0; n],
        }
    }

    fn nominal_start(&self, frame: u64) -> i64 {
        let hop = cal::WSOLA_FRAME / 2;
        (frame as f64 * hop as f64 / self.alpha).round() as i64 - (cal::WSOLA_FRAME / 2) as i64
    }

    /// Accepts up to `MAX_PUSH` frames.
    pub(crate) fn push(&mut self, input: &[Frame], output: &mut Vec<Frame>) {
        self.input.extend(input);
        let n = cal::WSOLA_FRAME as i64;
        let search = cal::WSOLA_SEARCH as i64;
        loop {
            let start = self.nominal_start(self.frame);
            let mut needed = start + search + n;
            if self.frame > 0 {
                needed = needed.max(self.previous + n / 2 + n);
            }
            if needed > self.input.end() {
                break;
            }
            let chosen = if self.frame == 0 {
                start
            } else {
                start + self.best_offset(start)
            };
            self.add(chosen, output);
            self.previous = chosen;
            self.frame += 1;
            let next = self.nominal_start(self.frame) - search;
            self.input.discard_before(next.min(self.previous + n / 2));
        }
    }

    fn best_offset(&mut self, start: i64) -> i64 {
        let n = cal::WSOLA_FRAME;
        let search = cal::WSOLA_SEARCH as i64;
        let natural = self.input.slice(self.previous + (n / 2) as i64, n);
        for (t, x) in self.target.iter_mut().zip(natural) {
            *t = x[0] + x[1];
        }
        let region = self.input.slice(start - search, self.region.len());
        for (r, x) in self.region.iter_mut().zip(region) {
            *r = x[0] + x[1];
        }
        let (region, target) = (&self.region, &self.target);
        let score = |offset: i64, step: usize| {
            let i = (offset + search) as usize;
            similarity(&region[i..i + n], target, step)
        };
        let mut best = (0_i64, score(0, 2));
        for offset in (-search..=search).step_by(4) {
            let s = score(offset, 2);
            if s > best.1 {
                best = (offset, s);
            }
        }
        let coarse = best.0;
        let mut fine = (coarse, score(coarse, 1));
        for offset in (coarse - 3).max(-search)..=(coarse + 3).min(search) {
            let s = score(offset, 1);
            if s > fine.1 {
                fine = (offset, s);
            }
        }
        fine.0
    }

    fn add(&mut self, start: i64, output: &mut Vec<Frame>) {
        let n = cal::WSOLA_FRAME;
        let hop = n / 2;
        let segment = self.input.slice(start, n);
        for ((o, d), (x, &w)) in self
            .overlap
            .iter_mut()
            .zip(&mut self.norm)
            .zip(segment.iter().zip(&self.window))
        {
            o[0] += w * x[0];
            o[1] += w * x[1];
            *d += w;
        }
        let position = (self.frame * hop as u64) as i64 - hop as i64;
        for (i, (o, &d)) in self.overlap[..hop].iter().zip(&self.norm).enumerate() {
            if position + i as i64 >= 0 {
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
