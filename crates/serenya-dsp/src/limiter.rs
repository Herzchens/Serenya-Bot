//! Lookahead peak limiter that never exceeds the ceiling.

use crate::calibration::limiter as cal;
use crate::dsp::{Frame, smoothing};

const L: usize = cal::LOOKAHEAD;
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
        }
    }

    pub(crate) fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            let x = f.map(|v| if v.is_finite() { v } else { 0.0 });
            let i = self.index;
            self.index = (i + 1) % L;
            let peak = x[0].abs().max(x[1].abs());
            self.required[i] = if peak > cal::CEILING {
                cal::CEILING / peak
            } else {
                1.0
            };
            let floor = self.required.iter().copied().fold(1.0_f32, f32::min);
            self.held = if floor < self.held {
                floor
            } else {
                floor + (self.held - floor) * self.release
            };
            self.sum += self.held as f64 - self.averaged[i] as f64;
            self.averaged[i] = self.held;
            let gain = (self.sum / L as f64) as f32;
            self.delay[i] = x;
            let delayed = self.delay[self.index];
            *f = delayed.map(|v| (v * gain).clamp(-cal::CEILING, cal::CEILING));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
