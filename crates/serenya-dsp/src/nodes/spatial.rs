//! SP01 3D audio, legacy-compatible 8D and the auto panner.

use std::f64::consts::{FRAC_1_SQRT_2, PI};

use super::Node;
use super::stereo::pan;
use crate::calibration::spatial as cal;
use crate::dsp::biquad::{Biquad, Coeffs, FirstOrder};
use crate::dsp::delay::{Delay, lagrange3};
use crate::dsp::{FS, Frame, Lfo, db_to_gain};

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
    gain: f64,
    filter: FirstOrder,
}

/// SP01: the sides come from virtual speakers at +/- `SPEAKER_ANGLE_DEG`, each
/// heard by the near ear first and by the far one later and duller. The middle
/// is left alone: from two speakers it would reach each ear twice, which
/// hollows out voices. Reflections put it all in front of the listener.
pub(crate) struct ThreeD {
    /// Difference of the channels, for the far ear.
    side: Delay,
    shadow: FirstOrder,
    m: usize,
    h: [f64; 4],
    channels: [(Biquad, Delay, [Reflection; 4]); 2],
    trim: f64,
}

/// Delay of the far ear in samples.
pub(crate) fn crossfeed_delay() -> f64 {
    itd_seconds(cal::SPEAKER_ANGLE_DEG.to_radians()) * FS
}

impl ThreeD {
    pub(crate) fn new() -> Self {
        let d = crossfeed_delay();
        let m = d.floor();
        let channel = |table: [(usize, f64, f64); 4]| {
            (
                Biquad::new(Coeffs::highpass(cal::REFLECTION_HPF_HZ, FRAC_1_SQRT_2)),
                Delay::new(table.iter().map(|t| t.0).max().unwrap_or(1)),
                table.map(|(delay, gain, hz)| Reflection {
                    delay,
                    gain,
                    filter: FirstOrder::lowpass(hz),
                }),
            )
        };
        Self {
            side: Delay::new(64),
            shadow: head_shadow(shadow_alpha(90.0 + cal::SPEAKER_ANGLE_DEG)),
            m: m as usize,
            h: lagrange3(d - m),
            channels: [
                channel(cal::REFLECTIONS_LEFT),
                channel(cal::REFLECTIONS_RIGHT),
            ],
            trim: db_to_gain(cal::THREE_D_TRIM_DB),
        }
    }
}

impl Node for ThreeD {
    fn process(&mut self, frames: &mut [Frame]) {
        let (m, h) = (self.m, self.h);
        for f in frames {
            let input = f.map(f64::from);
            let mid = 0.5 * (input[0] + input[1]);
            let side = 0.5 * (input[0] - input[1]);
            self.side.push(side);
            let far = self.shadow.tick(
                h[0] * self.side.read(m - 1)
                    + h[1] * self.side.read(m)
                    + h[2] * self.side.read(m + 1)
                    + h[3] * self.side.read(m + 2),
            );
            let side = cal::GAIN_NEAR * side - cal::GAIN_FAR * far;
            let mut y = [mid + side, mid - side];
            for ((y, x), (high_pass, line, reflections)) in
                y.iter_mut().zip(input).zip(&mut self.channels)
            {
                line.push(high_pass.tick(x));
                for r in reflections {
                    *y += r.gain * r.filter.tick(line.read(r.delay));
                }
            }
            *f = y.map(|v| (self.trim * v) as f32);
        }
    }

    fn tail(&self) -> usize {
        2400
    }
}

/// 8D: native port of `apulsator=hz=0.08:amount=0.85` followed by
/// `aecho=0.8:0.88:40:0.4`, without the hard clip of the echo stage: what an
/// effect before it has lifted above full scale is left to the limiter.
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
                *sample = y as f32;
            }
        }
    }

    fn tail(&self) -> usize {
        cal::EIGHT_D_ECHO_DELAY
    }
}

/// Moves the whole image from side to side.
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
            let m = pan(cal::AUTOPAN_DEPTH * self.lfo.sin());
            let [l, r] = *f;
            *f = [m[0][0] * l + m[0][1] * r, m[1][0] * l + m[1][1] * r];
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
        assert!((crossfeed_delay() - 12.527).abs() < 0.01);
    }

    #[test]
    fn the_far_ear_hears_a_side_later() {
        let mut node = ThreeD::new();
        let mut frames = vec![[0.0_f32; 2]; 64];
        frames[0] = [1.0, 0.0];
        node.process(&mut frames);
        // The near ear hears it at once, and the most of it.
        assert!(frames[0][0] > 0.9, "{}", frames[0][0]);
        let arrival = 12..=14;
        let far = |n: usize| frames[n][1].abs();
        let peak = (1..64).max_by(|&a, &b| far(a).total_cmp(&far(b)));
        assert!(peak.is_some_and(|n| arrival.contains(&n)), "{peak:?}");
    }
}
