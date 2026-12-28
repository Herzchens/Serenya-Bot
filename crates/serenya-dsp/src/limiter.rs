//! Lookahead peak limiter that never exceeds the ceiling.

use crate::calibration::limiter as cal;
use crate::dsp::{Frame, smoothing};

const L: usize = cal::LOOKAHEAD;
/// Within 0.0001 dB of no reduction.
const RELEASED: f32 = 0.999_99;
pub(crate) const LATENCY: usize = L - 1;

/// The gain applied to a sample is the moving average of a sliding minimum, so
/// it is never above the gain that sample requires.
pub(crate) struct Limiter {
    delay: [Frame; L],
    required: [f32; L],
    averaged: [f32; L],
    sum: f64,
    held: f32,
    release: f32,
    index: usize,
    /// Samples since one was too loud.
    calm: usize,
}

/// Smallest value; written so that it is computed eight at a time.
fn smallest(values: &[f32; L]) -> f32 {
    let mut lanes = [1.0_f32; 8];
    for chunk in values.as_chunks::<8>().0 {
        for (lane, &v) in lanes.iter_mut().zip(chunk) {
            *lane = if v < *lane { v } else { *lane };
        }
    }
    lanes.into_iter().fold(1.0, f32::min)
}

impl Limiter {
    pub(crate) fn new() -> Self {
        Self {
            delay: [[0.0; 2]; L],
            required: [1.0; L],
            averaged: [1.0; L],
            sum: L as f64,
            held: 1.0,
            release: smoothing(cal::RELEASE_S) as f32,
            index: 0,
            calm: 2 * L,
        }
    }

    pub(crate) fn process(&mut self, frames: &mut [Frame]) {
        // Most blocks are never too loud: those are only delayed.
        let quiet = |f: &Frame| (f[0].abs() <= cal::CEILING) & (f[1].abs() <= cal::CEILING);
        let all_quiet = frames.iter().fold(true, |all, f| all & quiet(f));
        if self.calm >= 2 * L && frames.len() >= L && all_quiet {
            self.delay_only(frames);
            return;
        }
        for f in frames {
            let x = f.map(|v| if v.is_finite() { v } else { 0.0 });
            let i = self.index;
            self.index = (i + 1) % L;
            let peak = x[0].abs().max(x[1].abs());
            self.delay[i] = x;
            if peak > cal::CEILING {
                self.required[i] = cal::CEILING / peak;
                self.calm = 0;
            } else {
                self.required[i] = 1.0;
                // All gains are 1 again: nothing to compute.
                if self.calm >= 2 * L {
                    *f = self.delay[self.index];
                    continue;
                }
            }
            let floor = if self.calm < L {
                smallest(&self.required)
            } else {
                1.0
            };
            self.held = if floor < self.held {
                floor
            } else {
                floor + (self.held - floor) * self.release
            };
            // The release only ends when it is close enough to 1.
            if self.held > RELEASED {
                self.held = 1.0;
                self.calm += 1;
            } else if self.calm < L {
                self.calm += 1;
            }
            self.sum += self.held as f64 - self.averaged[i] as f64;
            self.averaged[i] = self.held;
            let gain = (self.sum / L as f64) as f32;
            let delayed = self.delay[self.index];
            *f = delayed.map(|v| (v * gain).clamp(-cal::CEILING, cal::CEILING));
        }
    }
}

impl Limiter {
    /// What [`process`](Self::process) does while all gains are 1, for at least
    /// `L` frames.
    fn delay_only(&mut self, frames: &mut [Frame]) {
        // From the oldest frame: the one at `index` is about to be replaced.
        self.delay.rotate_left(self.index);
        let before = self.delay;
        let kept = frames.len() - LATENCY;
        self.delay.copy_from_slice(&frames[frames.len() - L..]);
        frames.copy_within(..kept, LATENCY);
        frames[..LATENCY].copy_from_slice(&before[1..]);
        self.index = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quiet_block_is_delayed_like_single_frames() {
        let level = |n: usize| {
            // Loud now and then, for longer than a block and for one frame.
            let loud = matches!(n, 5_000..7_500 | 20_000);
            let wave = (n as f32 * 0.071).sin();
            [wave * if loud { 1.7 } else { 0.9 }, wave * 0.3]
        };
        let (mut blocks, mut single) = (Limiter::new(), Limiter::new());
        let mut from = 0;
        for length in [960, 64, 63, 65, 1, 700, 127, 960]
            .into_iter()
            .cycle()
            .take(80)
        {
            let mut together: Vec<Frame> = (from..from + length).map(level).collect();
            let mut alone = together.clone();
            blocks.process(&mut together);
            for frame in alone.chunks_mut(1) {
                single.process(frame);
            }
            assert_eq!(together, alone, "from {from}");
            from += length;
        }
        assert!(from > 25_000);
    }

    #[test]
    fn gain_is_reduced_before_the_peak_arrives() {
        let mut limiter = Limiter::new();
        let mut frames = vec![[0.5_f32, -0.5]; 1000];
        frames[500] = [3.0, 0.0];
        limiter.process(&mut frames);
        assert!(frames.iter().all(|f| f[0].abs() <= cal::CEILING));
        // The peak is scaled by gain, not clipped, and arrives after LATENCY.
        let at_peak = &frames[500 + LATENCY];
        assert!((at_peak[0] - cal::CEILING).abs() < 1e-4);
        assert!((at_peak[1]).abs() < 1e-6);
        assert!((frames[200][0] - 0.5).abs() < 1e-6);
    }
}
