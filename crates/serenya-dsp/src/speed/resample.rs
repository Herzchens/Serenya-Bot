//! Band-limited varispeed: Kaiser-windowed sinc with interpolated phases.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use super::{MAX_PUSH, Stretch, Window};
use crate::calibration::speed as cal;
use crate::dsp::Frame;
use crate::dsp::fir::{Kaiser, sinc};

const TAPS: usize = 2 * cal::SINC_HALF;
/// Pass band edge relative to the lower Nyquist frequency.
const ROLLOFF: f64 = 0.91;
const BETA: f64 = 9.0;

/// The table for `cutoff`, one for all players that need it at the same time: it
/// is 128 KiB and takes longer to make than any other part of an effect.
fn shared_table(cutoff: f64) -> Arc<[f32]> {
    static TABLES: Mutex<Vec<(f64, Weak<[f32]>)>> = Mutex::new(Vec::new());
    let mut tables = TABLES.lock().unwrap_or_else(PoisonError::into_inner);
    tables.retain(|(_, table)| table.strong_count() > 0);
    let known = tables.iter().find(|(of, _)| *of == cutoff);
    if let Some(table) = known.and_then(|(_, table)| table.upgrade()) {
        return table;
    }
    let table: Arc<[f32]> = table(cutoff).into();
    tables.push((cutoff, Arc::downgrade(&table)));
    table
}

fn table(cutoff: f64) -> Vec<f32> {
    let half = cal::SINC_HALF as f64;
    let window = Kaiser::new(BETA);
    let row = |p: usize| -> [f64; TAPS] {
        let frac = p as f64 / cal::SINC_PHASES as f64;
        std::array::from_fn(|j| {
            let d = frac + half - 1.0 - j as f64;
            cutoff * sinc(cutoff * d) * window.at(d / half)
        })
    };
    // The second half has the same rows as the first, backwards.
    let first: Vec<_> = (0..=cal::SINC_PHASES / 2).map(row).collect();
    let second = first.iter().rev().skip(1).map(|row| {
        let mut row = *row;
        row.reverse();
        row
    });
    let mut table = Vec::with_capacity((cal::SINC_PHASES + 1) * TAPS);
    for row in first.iter().copied().chain(second) {
        let sum: f64 = row.iter().sum();
        table.extend(row.iter().map(|v| (v / sum) as f32));
    }
    table
}

/// `y[k] = x_c(k * num / den)`.
pub(crate) struct Resampler {
    table: Arc<[f32]>,
    num: f64,
    den: f64,
    input: Window,
    produced: u64,
}

impl Resampler {
    pub(crate) fn new(num: f64, den: f64) -> Self {
        let table = shared_table((den / num).min(1.0) * ROLLOFF);
        Self {
            table,
            num,
            den,
            input: Window::new(cal::SINC_HALF, 8 * MAX_PUSH + 4 * TAPS),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mirrored_half_of_the_table_is_what_it_would_be_if_calculated() {
        for cutoff in [0.91, 0.73, 0.455] {
            let table = table(cutoff);
            let window = Kaiser::new(BETA);
            let half = cal::SINC_HALF as f64;
            for p in 0..=cal::SINC_PHASES {
                let row: Vec<f64> = (0..TAPS)
                    .map(|j| {
                        let d = p as f64 / cal::SINC_PHASES as f64 + half - 1.0 - j as f64;
                        cutoff * sinc(cutoff * d) * window.at(d / half)
                    })
                    .collect();
                let sum: f64 = row.iter().sum();
                let expected: Vec<f32> = row.iter().map(|v| (v / sum) as f32).collect();
                assert_eq!(table[p * TAPS..][..TAPS], expected[..], "phase {p}");
            }
        }
    }

    #[test]
    fn players_at_the_same_speed_share_a_table() {
        let speed = || Resampler::new(1.234, 1.0);
        let (one, two) = (speed(), speed());
        assert!(Arc::ptr_eq(&one.table, &two.table));
        assert!(!Arc::ptr_eq(&one.table, &Resampler::new(1.235, 1.0).table));
    }
}
