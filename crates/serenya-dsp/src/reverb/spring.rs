//! RV06: spring reverb after Valimaki, Parker and Abel.

use std::f64::consts::{SQRT_2, TAU};

use super::{mix, tail_frames};
use crate::calibration::reverb as cal;
use crate::dsp::biquad::{Biquad, Coeffs, FirstOrder};
use crate::dsp::delay::{AllPass, Delay};
use crate::dsp::{FS, Frame};
use crate::nodes::Node;

/// Group delay in samples of `((a + z^-K) / (1 + a z^-K))^M`.
pub(crate) fn cascade_group_delay(m: usize, k: usize, a: f64, omega: f64) -> f64 {
    (m * k) as f64 * (1.0 - a * a) / (1.0 + a * a + 2.0 * a * (k as f64 * omega).cos())
}

/// Group delay in samples of the loop one-pole low-pass.
fn one_pole_group_delay(fc: f64, omega: f64) -> f64 {
    let p = (-TAU * fc / FS).exp();
    p * (omega.cos() - p) / (1.0 - 2.0 * p * omega.cos() + p * p)
}

/// Loop gain `g = 10^(-3 L / (Fs T60))` with `L = D + tau_g + tau_F`.
pub(crate) fn branch_gain(
    (delay_s, m, k, a, t60): (f64, usize, usize, f64, f64),
    loop_hz: f64,
    reference_hz: f64,
) -> f64 {
    let omega = TAU * reference_hz / FS;
    let l = (delay_s * FS).round()
        + cascade_group_delay(m, k, a, omega)
        + one_pole_group_delay(loop_hz, omega);
    10.0_f64.powf(-3.0 * l / (FS * t60))
}

/// `H = z^-D A / (1 - g z^-D A F)`.
struct Branch {
    delay: Delay,
    d: usize,
    cascade: Vec<AllPass>,
    filter: FirstOrder,
    g: f64,
}

impl Branch {
    fn new(spec: (f64, usize, usize, f64, f64), loop_hz: f64, reference_hz: f64) -> Self {
        let (delay_s, m, k, a, _) = spec;
        let d = (delay_s * FS).round() as usize;
        Self {
            delay: Delay::new(d),
            d,
            // (a + z^-K) / (1 + a z^-K) is the all-pass with coefficient -a.
            cascade: (0..m).map(|_| AllPass::new(k, -a)).collect(),
            filter: FirstOrder::lowpass(loop_hz),
            g: branch_gain(spec, loop_hz, reference_hz),
        }
    }

    #[inline]
    fn tick(&mut self, x: f64) -> f64 {
        let mut y = self.delay.read(self.d - 1);
        for ap in &mut self.cascade {
            y = ap.tick(y);
        }
        let feedback = self.g * self.filter.tick(y);
        self.delay.push(x + feedback);
        y
    }
}

/// Fourth-order Linkwitz-Riley split.
pub(crate) struct Crossover {
    low: [Biquad; 2],
    high: [Biquad; 2],
}

impl Crossover {
    pub(crate) fn new(fc: f64) -> Self {
        Self {
            low: [Biquad::new(Coeffs::lowpass(fc, SQRT_2 / 2.0)); 2],
            high: [Biquad::new(Coeffs::highpass(fc, SQRT_2 / 2.0)); 2],
        }
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: f64) -> (f64, f64) {
        let low = self.low[0].tick(x);
        let low = self.low[1].tick(low);
        let high = self.high[0].tick(x);
        let high = self.high[1].tick(high);
        (low, high)
    }
}

struct Spring {
    send: Biquad,
    crossover: Crossover,
    low: Branch,
    high: Branch,
}

impl Spring {
    fn new(length: f64) -> Self {
        let scaled = |mut spec: (f64, usize, usize, f64, f64)| {
            spec.0 *= length;
            spec
        };
        Self {
            send: Biquad::new(Coeffs::highpass(cal::SPRING_SEND_HZ, SQRT_2 / 2.0)),
            crossover: Crossover::new(cal::SPRING_CROSSOVER_HZ),
            low: Branch::new(
                scaled(cal::SPRING_LOW),
                cal::SPRING_LOW_LOOP_HZ,
                cal::SPRING_LOW_REF_HZ,
            ),
            high: Branch::new(
                scaled(cal::SPRING_HIGH),
                cal::SPRING_HIGH_LOOP_HZ,
                cal::SPRING_HIGH_REF_HZ,
            ),
        }
    }

    #[inline]
    fn tick(&mut self, x: f64) -> f64 {
        let x = self.send.tick(x);
        let (low, high) = self.crossover.tick(x);
        self.low.tick(low) + self.high.tick(high)
    }
}

/// One spring per channel.
pub(crate) struct SpringReverb {
    springs: [Spring; 2],
}

impl SpringReverb {
    pub(crate) fn new() -> Self {
        Self {
            springs: cal::SPRING_LENGTHS.map(Spring::new),
        }
    }
}

impl Node for SpringReverb {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            let wet = [
                self.springs[0].tick(f[0] as f64),
                self.springs[1].tick(f[1] as f64),
            ];
            mix(f, wet, cal::SPRING_DRY, cal::SPRING_WET);
        }
    }

    fn tail(&self) -> usize {
        tail_frames(cal::SPRING_LOW.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::biquad::magnitude;

    #[test]
    fn group_delays_match_the_spec_table() {
        let pi = std::f64::consts::PI;
        assert!((cascade_group_delay(32, 7, -0.52, 0.0) - 709.3).abs() < 0.1);
        assert!((cascade_group_delay(32, 7, -0.52, pi / 7.0) - 70.7).abs() < 0.1);
        assert!((cascade_group_delay(18, 1, 0.58, 0.0) - 4.8).abs() < 0.1);
        assert!((cascade_group_delay(18, 1, 0.58, pi) - 67.7).abs() < 0.1);
        assert_eq!(
            (FS / (2.0 * cal::SPRING_CROSSOVER_HZ)).floor() as usize,
            cal::SPRING_LOW.2
        );
    }

    #[test]
    fn loop_gains_satisfy_the_small_gain_condition() {
        for (spec, fl, fr) in [
            (
                cal::SPRING_LOW,
                cal::SPRING_LOW_LOOP_HZ,
                cal::SPRING_LOW_REF_HZ,
            ),
            (
                cal::SPRING_HIGH,
                cal::SPRING_HIGH_LOOP_HZ,
                cal::SPRING_HIGH_REF_HZ,
            ),
        ] {
            let g = branch_gain(spec, fl, fr);
            assert!(g > 0.0 && g < 1.0, "{g}");
        }
    }

    #[test]
    fn linkwitz_riley_split_sums_to_all_pass() {
        let c = Crossover::new(3200.0);
        let section = |q: &Coeffs| ([q.b0, q.b1, q.b2], [1.0, q.a1, q.a2]);
        let (lb, la) = section(&c.low[0].c);
        let (hb, ha) = section(&c.high[0].c);
        assert!((magnitude(&lb, &la, 3200.0).powi(2) - 0.5).abs() < 1e-3);
        assert!((magnitude(&hb, &ha, 3200.0).powi(2) - 0.5).abs() < 1e-3);
        // Sum of both outputs measured on the impulse response.
        let mut c = Crossover::new(3200.0);
        let h: Vec<f64> = (0..8192)
            .map(|n| {
                let (l, h) = c.tick(if n == 0 { 1.0 } else { 0.0 });
                l + h
            })
            .collect();
        for f in [50.0, 500.0, 2000.0, 3200.0, 5000.0, 12000.0] {
            let m = magnitude(&h, &[1.0], f);
            assert!((m - 1.0).abs() < 1e-3, "{f}: {m}");
        }
    }
}
