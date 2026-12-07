//! SD03-SD05: pitch-preserving speed change by waveform-similarity overlap-add,
//! as media players do it. Whole segments of the source are copied, aligned
//! with each other, so nothing is resynthesised. Output position `k`
//! corresponds to input position `k * speed`.

use super::{MAX_PUSH, Stretch, Window};
use crate::calibration::speed as cal;
use crate::dsp::Frame;
use crate::dsp::stft::hann;

pub(crate) struct TimeStretch {
    speed: f64,
    window: Vec<f32>,
    input: Window,
    frame: u64,
    /// Input start of the previously copied segment.
    previous: i64,
    overlap: Vec<Frame>,
    norm: Vec<f32>,
}

/// Normalised cross-correlation of both channels using every `step`-th frame.
/// The channels are not mixed first, so opposite-phase content still counts.
fn similarity(a: &[Frame], b: &[Frame], step: usize) -> f32 {
    let (mut dot, mut energy) = (0.0_f32, 1.0e-9_f32);
    for (x, y) in a.iter().zip(b).step_by(step) {
        dot += x[0] * y[0] + x[1] * y[1];
        energy += x[0] * x[0] + x[1] * x[1];
    }
    dot / energy.sqrt()
}

impl TimeStretch {
    pub(crate) fn new(speed: f64) -> Self {
        let n = cal::WSOLA_FRAME;
        let lead = n / 2 + cal::WSOLA_SEARCH;
        Self {
            speed,
            window: hann(n),
            input: Window::new(lead, 8 * n + 4 * MAX_PUSH),
            frame: 0,
            previous: 0,
            overlap: vec![[0.0; 2]; n],
            norm: vec![0.0; n],
        }
    }

    fn nominal_start(&self, frame: u64) -> i64 {
        let hop = cal::WSOLA_FRAME / 2;
        (frame as f64 * hop as f64 * self.speed).round() as i64 - (cal::WSOLA_FRAME / 2) as i64
    }

    fn advance(&mut self, output: &mut Vec<Frame>) {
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

    fn best_offset(&self, start: i64) -> i64 {
        let n = cal::WSOLA_FRAME;
        let search = cal::WSOLA_SEARCH as i64;
        let target = self.input.slice(self.previous + (n / 2) as i64, n);
        let region = self.input.slice(start - search, n + 2 * cal::WSOLA_SEARCH);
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

impl Stretch for TimeStretch {
    fn push(&mut self, input: &[Frame], output: &mut Vec<Frame>) {
        self.input.extend(input);
        self.advance(output);
    }

    fn rate(&self) -> f64 {
        self.speed
    }
}
