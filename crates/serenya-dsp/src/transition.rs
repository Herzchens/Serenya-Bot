//! Mixing the tail of one track with the head of the next.

use std::f64::consts::FRAC_PI_2;

use crate::Effect;
use crate::calibration::transition as cal;
use crate::dsp::{FS, smoothing};

const EPS: f64 = 1.0e-9;
const KNEE: f32 = 0.9;
const HEADROOM: f32 = 0.08;

/// Identity below the knee, then saturates below full scale.
pub(crate) fn soft_clip(v: f32) -> f32 {
    if v.abs() <= KNEE {
        v
    } else {
        v.signum() * (KNEE + HEADROOM * ((v.abs() - KNEE) / HEADROOM).tanh())
    }
}

/// Crossfade (equal power) or Smooth Transition (equal power with the
/// correlation-compensating gain `c` of the specification).
///
/// The host runs one [`Processor`](crate::Processor) per track, starts the
/// incoming one when the outgoing track has [`length_frames`](Self::length_frames)
/// left, and feeds both outputs here. Apply only when both owners' profiles
/// contain the transition.
pub struct TransitionMixer {
    smooth: bool,
    length: usize,
    position: usize,
    power_a: f64,
    power_b: f64,
    cross: f64,
    gain: f64,
    meter: f64,
    glide: f64,
}

impl TransitionMixer {
    /// `None` unless `effect` is [`Effect::Crossfade`] or [`Effect::Smooth`].
    pub fn new(effect: Effect) -> Option<Self> {
        let (smooth, seconds) = match effect {
            Effect::Crossfade => (false, cal::CROSSFADE_S),
            Effect::Smooth => (true, cal::SMOOTH_S),
            _ => return None,
        };
        Some(Self {
            smooth,
            length: (seconds * FS) as usize,
            position: 0,
            power_a: 0.0,
            power_b: 0.0,
            cross: 0.0,
            gain: 1.0,
            meter: smoothing(cal::METER_S),
            glide: smoothing(cal::GAIN_S),
        })
    }

    /// Overlap length in frames.
    pub fn length_frames(&self) -> usize {
        self.length
    }

    /// Frames mixed so far.
    pub fn position(&self) -> usize {
        self.position
    }

    pub fn is_done(&self) -> bool {
        self.position >= self.length
    }

    /// Mixes equally long interleaved stereo blocks and appends to `out`.
    /// After the transition only `incoming` is heard.
    ///
    /// # Panics
    /// If the blocks differ in length or are not whole stereo frames.
    pub fn mix(&mut self, outgoing: &[f32], incoming: &[f32], out: &mut Vec<f32>) {
        assert!(
            outgoing.len() == incoming.len() && outgoing.len().is_multiple_of(2),
            "blocks must be equally long interleaved stereo"
        );
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        for (x, y) in outgoing
            .as_chunks::<2>()
            .0
            .iter()
            .zip(incoming.as_chunks::<2>().0)
        {
            let x = [finite(x[0]), finite(x[1])];
            let y = [finite(y[0]), finite(y[1])];
            if self.is_done() {
                out.extend(y.map(soft_clip));
                continue;
            }
            let u = (self.position as f64 + 0.5) / self.length as f64;
            let (b, a) = (FRAC_PI_2 * u).sin_cos();
            if self.smooth {
                let c = self.compensation(x, y, a, b);
                self.gain = self.glide * self.gain + (1.0 - self.glide) * c;
            }
            for i in 0..2 {
                let v = (self.gain * (a * x[i] as f64 + b * y[i] as f64)) as f32;
                out.push(soft_clip(v));
            }
            self.position += 1;
        }
    }

    fn compensation(&mut self, x: [f32; 2], y: [f32; 2], a: f64, b: f64) -> f64 {
        let m = self.meter;
        let power = |v: [f32; 2]| 0.5 * ((v[0] as f64).powi(2) + (v[1] as f64).powi(2));
        let product = 0.5 * (x[0] as f64 * y[0] as f64 + x[1] as f64 * y[1] as f64);
        self.power_a = m * self.power_a + (1.0 - m) * power(x);
        self.power_b = m * self.power_b + (1.0 - m) * power(y);
        self.cross = m * self.cross + (1.0 - m) * product;
        compensation_gain(self.power_a, self.power_b, self.cross, a, b)
    }
}

/// `c = min(1, sqrt((P0 + eps) / (Pmix + eps)))`.
pub(crate) fn compensation_gain(power_a: f64, power_b: f64, cross: f64, a: f64, b: f64) -> f64 {
    let geometric = (power_a * power_b).sqrt();
    let rho = cross / (geometric + EPS);
    let p0 = a * a * power_a + b * b * power_b;
    let mixed = (p0 + 2.0 * a * b * rho * geometric).max(0.0);
    ((p0 + EPS) / (mixed + EPS)).sqrt().min(1.0)
}
