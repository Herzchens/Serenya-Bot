//! RV05: Dattorro (1997) plate.

use std::f64::consts::TAU;

use super::{mix, tail_frames};
use crate::calibration::reverb as cal;
use crate::dsp::biquad::FirstOrder;
use crate::dsp::delay::{AllPass, Delay};
use crate::dsp::{FS, Frame, Lfo};
use crate::nodes::Node;

/// Reference sample rate of the published delays.
const REFERENCE_RATE: f64 = 29761.0;
/// Peak excursion of the modulated all-passes at the reference rate.
const EXCURSION: usize = 16;

/// `round(d_ref Fs / 29761)`.
pub(crate) fn scale(d: usize) -> usize {
    (d as f64 * FS / REFERENCE_RATE).round() as usize
}

struct Half {
    modulated: AllPass,
    base: f64,
    first: Delay,
    first_len: usize,
    damping: FirstOrder,
    diffusion: AllPass,
    second: Delay,
    second_len: usize,
}

impl Half {
    fn new(modulated: usize, first: usize, diffusion: usize, second: usize) -> Self {
        let m = scale(modulated);
        Self {
            // Decay diffusion 1 has the opposite sign of the other diffusers.
            modulated: AllPass::with_headroom(m, 0.7, scale(EXCURSION) + 4),
            base: m as f64,
            first: Delay::new(scale(first)),
            first_len: scale(first),
            damping: FirstOrder::lowpass(cal::PLATE_DAMPING_HZ),
            diffusion: AllPass::new(scale(diffusion), -0.5),
            second: Delay::new(scale(second)),
            second_len: scale(second),
        }
    }

    /// Output of the last delay at time `n`, read before writing.
    #[inline]
    fn output(&self) -> f64 {
        self.second.read(self.second_len - 1)
    }

    #[inline]
    fn tick(&mut self, input: f64, excursion: f64) {
        let first_out = self.first.read(self.first_len - 1);
        let m = self.modulated.tick_modulated(input, self.base + excursion);
        self.first.push(m);
        let damped = self.damping.tick(first_out) * cal::PLATE_DECAY;
        let diffused = self.diffusion.tick(damped);
        self.second.push(diffused);
    }
}

/// Mono-in, stereo-out plate (wet signal).
pub(crate) struct Plate {
    bandwidth: FirstOrder,
    input: [AllPass; 4],
    a: Half,
    b: Half,
    lfo: Lfo,
    excursion: f64,
}

impl Plate {
    pub(crate) fn new() -> Self {
        Self {
            bandwidth: FirstOrder::lowpass(cal::PLATE_BANDWIDTH_HZ),
            input: [(142, -0.75), (107, -0.75), (379, -0.625), (277, -0.625)]
                .map(|(d, a)| AllPass::new(scale(d), a)),
            a: Half::new(672, 4453, 1800, 3720),
            b: Half::new(908, 4217, 2656, 3163),
            lfo: Lfo::new(cal::PLATE_MOD_HZ, 0.0),
            excursion: scale(EXCURSION) as f64,
        }
    }

    #[inline]
    pub(crate) fn wet(&mut self, x: f64) -> [f64; 2] {
        let mut x = self.bandwidth.tick(x);
        for ap in &mut self.input {
            x = ap.tick(x);
        }
        let phase = TAU * self.lfo.tick();
        let (y_a, y_b) = (self.a.output(), self.b.output());
        self.a
            .tick(x + cal::PLATE_DECAY * y_b, self.excursion * phase.sin());
        self.b
            .tick(x + cal::PLATE_DECAY * y_a, self.excursion * phase.cos());

        // Delay names as in the spec: D4453/D3720/AP1800 belong to tank A,
        // D4217/D3163/AP2656 to tank B.
        let (a, b) = (&self.a, &self.b);
        let t = |d: &Delay, k: usize| d.read(scale(k));
        let ap = |d: &AllPass, k: usize| d.tap(scale(k));
        let left = t(&b.first, 266) + t(&b.first, 2974) - ap(&b.diffusion, 1913)
            + t(&b.second, 1996)
            - t(&a.first, 1990)
            - ap(&a.diffusion, 187)
            - t(&a.second, 1066);
        let right = t(&a.first, 353) + t(&a.first, 3627) - ap(&a.diffusion, 1228)
            + t(&a.second, 2673)
            - t(&b.first, 2111)
            - ap(&b.diffusion, 335)
            - t(&b.second, 121);
        [0.6 * left, 0.6 * right]
    }
}

/// `y = g_d x + g_w y_{L/R}`.
pub(crate) struct PlateReverb(pub(crate) Plate);

impl Node for PlateReverb {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            let wet = self.0.wet(0.5 * (f[0] as f64 + f[1] as f64));
            mix(f, wet, cal::PLATE_DRY, cal::PLATE_WET);
        }
    }

    fn tail(&self) -> usize {
        tail_frames(4.0)
    }
}
