//! Band-limited varispeed: Kaiser-windowed sinc with interpolated phases.

use super::{MAX_PUSH, Stretch, Window};
use crate::calibration::speed as cal;
use crate::dsp::Frame;
use crate::dsp::fir::{Kaiser, sinc};

const TAPS: usize = 2 * cal::SINC_HALF;
/// Pass band edge relative to the lower Nyquist frequency.
const ROLLOFF: f64 = 0.91;
const BETA: f64 = 9.0;

/// `y[k] = x_c(k * num / den)`.
pub(crate) struct Resampler {
    table: Vec<f32>,
    num: f64,
    den: f64,
    input: Window,
    produced: u64,
}

impl Resampler {
    pub(crate) fn new(num: f64, den: f64) -> Self {
        let cutoff = (den / num).min(1.0) * ROLLOFF;
        let half = cal::SINC_HALF;
        let window = Kaiser::new(BETA);
        let mut table = Vec::with_capacity((cal::SINC_PHASES + 1) * TAPS);
        for p in 0..=cal::SINC_PHASES {
            let frac = p as f64 / cal::SINC_PHASES as f64;
            let row: Vec<f64> = (0..TAPS)
                .map(|j| {
                    let d = frac + half as f64 - 1.0 - j as f64;
                    cutoff * sinc(cutoff * d) * window.at(d / half as f64)
                })
                .collect();
            let sum: f64 = row.iter().sum();
            table.extend(row.iter().map(|v| (v / sum) as f32));
        }
        Self {
            table,
            num,
            den,
            input: Window::new(half, 8 * MAX_PUSH + 4 * TAPS),
            produced: 0,
        }
    }

    fn position(&self, k: u64) -> f64 {
        k as f64 * self.num / self.den
    }

    /// Accepts any block of up to `4 * MAX_PUSH` frames.
    pub(crate) fn process(&mut self, input: &[Frame], output: &mut Vec<Frame>) {
        self.input.extend(input);
        let half = cal::SINC_HALF as i64;
        loop {
            let t = self.position(self.produced);
            let base = t.floor();
            if base as i64 + half >= self.input.end() {
                break;
            }
            let phase = (t - base) * cal::SINC_PHASES as f64;
            let p = phase as usize;
            let blend = (phase - p as f64) as f32;
            let a = &self.table[p * TAPS..(p + 1) * TAPS];
            let b = &self.table[(p + 1) * TAPS..(p + 2) * TAPS];
            let x = self.input.slice(base as i64 - half + 1, TAPS);
            let mut y = [0.0_f32; 2];
            for ((frame, &a), &b) in x.iter().zip(a).zip(b) {
                let h = a + blend * (b - a);
                y[0] += h * frame[0];
                y[1] += h * frame[1];
            }
            output.push(y);
            self.produced += 1;
        }
        let next = self.position(self.produced).floor() as i64;
        self.input.discard_before(next - half + 1);
    }
}

impl Stretch for Resampler {
    fn push(&mut self, input: &[Frame], output: &mut Vec<Frame>) {
        self.process(input, output);
    }

    fn rate(&self) -> f64 {
        self.num / self.den
    }
}
