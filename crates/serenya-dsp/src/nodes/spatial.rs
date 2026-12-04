//! SP01 3D audio, legacy-compatible 8D and the auto panner.

use std::f64::consts::PI;

use super::Node;
use super::stereo::balance;
use crate::calibration::spatial as cal;
use crate::dsp::biquad::FirstOrder;
use crate::dsp::delay::{Delay, lagrange3};
use crate::dsp::{FS, Frame, Lfo};

/// Woodworth ITD in seconds for source angle `theta` (radians).
pub(crate) fn itd_seconds(theta: f64) -> f64 {
    let phi = ((theta + PI).rem_euclid(2.0 * PI) - PI).abs();
    let arc = if phi <= PI / 2.0 { phi } else { PI - phi };
    cal::HEAD_RADIUS_M / cal::SOUND_SPEED * (arc + phi.sin())
}

/// `alpha(theta_inc) = 1.05 + 0.95 cos(theta_inc / 150 deg * 180 deg)`.
pub(crate) fn shadow_alpha(incidence_deg: f64) -> f64 {
    1.05 + 0.95 * (incidence_deg / 150.0 * PI).cos()
}

/// Brown-Duda head shadow, bilinear transform with `K = 2 Fs tau_h`.
pub(crate) fn head_shadow(alpha: f64) -> FirstOrder {
    let tau_h = cal::HEAD_RADIUS_M / (2.0 * cal::SOUND_SPEED);
    let k = 2.0 * FS * tau_h;
    FirstOrder::new(
        (1.0 + alpha * k) / (1.0 + k),
        (1.0 - alpha * k) / (1.0 + k),
        (1.0 - k) / (1.0 + k),
    )
}

struct Reflection {
    delay: usize,
    gain: f32,
    filter: FirstOrder,
}

struct Ear {
    /// History of this ear's own channel (direct bulk delay and reflections).
    own: Delay,
    /// History of the opposite channel (fractional ITD).
    cross: Delay,
    shadow: FirstOrder,
    reflections: [Reflection; 4],
}

impl Ear {
    fn new(table: [(usize, f32, f64); 4], alpha: f64) -> Self {
        let longest = table.iter().map(|t| t.0).max().unwrap_or(1);
        Self {
            own: Delay::new(longest),
            cross: Delay::new(64),
            shadow: head_shadow(alpha),
            reflections: table.map(|(delay, gain, fc)| Reflection {
                delay,
                gain,
                filter: FirstOrder::lowpass(fc),
            }),
        }
    }
}

/// SP01: virtual speakers at +/- `SPEAKER_ANGLE_DEG`.
pub(crate) struct ThreeD {
    ears: [Ear; 2],
    m: usize,
    h: [f64; 4],
}

/// Total crossfeed delay in samples including the one sample bulk delay.
pub(crate) fn crossfeed_delay() -> f64 {
    itd_seconds(cal::SPEAKER_ANGLE_DEG.to_radians()) * FS + 1.0
}

impl ThreeD {
    pub(crate) fn new() -> Self {
        let alpha = shadow_alpha(90.0 + cal::SPEAKER_ANGLE_DEG);
        let d = crossfeed_delay();
        let m = d.floor();
        Self {
            ears: [
                Ear::new(cal::REFLECTIONS_LEFT, alpha),
                Ear::new(cal::REFLECTIONS_RIGHT, alpha),
            ],
            m: m as usize,
            h: lagrange3(d - m),
        }
    }
}

impl Node for ThreeD {
    fn process(&mut self, frames: &mut [Frame]) {
        let (m, h) = (self.m, self.h);
        for f in frames {
            let input = *f;
            for (e, (out, ear)) in f.iter_mut().zip(&mut self.ears).enumerate() {
                ear.own.push(input[e] as f64);
                ear.cross.push(input[1 - e] as f64);
                let c = &ear.cross;
                let delayed = h[0] * c.read(m - 1)
                    + h[1] * c.read(m)
                    + h[2] * c.read(m + 1)
                    + h[3] * c.read(m + 2);
                let crossfeed = ear.shadow.tick(delayed);
                let mut early = 0.0;
                for r in &mut ear.reflections {
                    early += r.gain as f64 * r.filter.tick(ear.own.read(r.delay));
                }
                *out = (cal::GAIN_DIRECT as f64 * ear.own.read(1)
                    + cal::GAIN_CROSS as f64 * crossfeed
                    + early) as f32;
            }
        }
    }

    fn latency(&self) -> usize {
        1
    }

    fn tail(&self) -> usize {
        2400
    }
}

/// 8D: native port of `apulsator=hz=0.08:amount=0.85` followed by
/// `aecho=0.8:0.88:40:0.4`, including the hard clip of the echo stage.
pub(crate) struct EightD {
    lfo: Lfo,
    echo: [Delay; 2],
}

impl EightD {
    pub(crate) fn new() -> Self {
        Self {
            lfo: Lfo::new(cal::EIGHT_D_HZ, 0.0),
            echo: [
                Delay::new(cal::EIGHT_D_ECHO_DELAY),
                Delay::new(cal::EIGHT_D_ECHO_DELAY),
            ],
        }
    }
}

impl Node for EightD {
    fn process(&mut self, frames: &mut [Frame]) {
        let amount = cal::EIGHT_D_AMOUNT;
        for f in frames {
            // The right LFO is offset by half a cycle.
            let s = self.lfo.sin();
            for (sample, (line, sign)) in
                f.iter_mut().zip(self.echo.iter_mut().zip([1.0_f64, -1.0]))
            {
                let gain = sign * s * amount * 0.5 + amount / 2.0 + (1.0 - amount);
                let x = *sample as f64 * gain;
                // Before the push, `read(D - 1)` is `x[n - D]`.
                let delayed = line.read(cal::EIGHT_D_ECHO_DELAY - 1);
                line.push(x);
                let y = (x * cal::EIGHT_D_ECHO_IN as f64
                    + delayed * cal::EIGHT_D_ECHO_DECAY as f64)
                    * cal::EIGHT_D_ECHO_OUT as f64;
                *sample = y.clamp(-1.0, 1.0) as f32;
            }
        }
    }

    fn tail(&self) -> usize {
        cal::EIGHT_D_ECHO_DELAY
    }
}

/// Sinusoidal constant-power balance (textbook; not in the formula spec).
pub(crate) struct AutoPan {
    lfo: Lfo,
}

impl AutoPan {
    pub(crate) fn new() -> Self {
        Self {
            lfo: Lfo::new(cal::AUTOPAN_HZ, 0.0),
        }
    }
}

impl Node for AutoPan {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            let [l, r] = balance(cal::AUTOPAN_DEPTH * self.lfo.sin());
            f[0] *= l;
            f[1] *= r;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn itd_and_head_shadow_match_the_spec_numbers() {
        assert!((shadow_alpha(120.0) - 0.2814).abs() < 1e-4);
        let f = head_shadow(shadow_alpha(120.0));
        assert!((f.magnitude(0.0) - 1.0).abs() < 1e-12);
        assert!((20.0 * f.magnitude(24000.0).log10() + 11.01).abs() < 0.01);
        let theta = 30.0_f64.to_radians();
        let expected = 0.0875 / 343.0 * (theta + theta.sin());
        assert!((itd_seconds(theta) - expected).abs() < 1e-12);
        // Front/back symmetry of the Woodworth model.
        assert!((itd_seconds(150.0_f64.to_radians()) - expected).abs() < 1e-12);
        assert!((itd_seconds(-theta) - expected).abs() < 1e-12);
        assert!((crossfeed_delay() - 13.527).abs() < 0.01);
    }

    #[test]
    fn three_d_crossfeed_arrives_after_the_itd() {
        let mut node = ThreeD::new();
        let mut frames = vec![[0.0_f32; 2]; 64];
        frames[0] = [1.0, 0.0];
        node.process(&mut frames);
        // Direct path: one sample bulk delay on the same ear.
        assert!((frames[1][0] - cal::GAIN_DIRECT).abs() < 1e-6);
        assert!(frames[0][0].abs() < 1e-9);
        // Nothing reaches the other ear before floor(D) - 1.
        assert!(frames[..12].iter().all(|f| f[1].abs() < 1e-9));
        let peak = (0..64)
            .max_by(|&a, &b| frames[a][1].abs().total_cmp(&frames[b][1].abs()))
            .unwrap();
        assert!((13..=15).contains(&peak), "{peak}");
    }
}
