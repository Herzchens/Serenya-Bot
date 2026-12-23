//! Stereo-field effects. Only ST01 (enhancer) has a spec formula.

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2};

use super::Node;
use crate::calibration::spatial::DECORRELATOR_1;
use crate::calibration::stereo as cal;
use crate::dsp::biquad::{Biquad, Coeffs};
use crate::dsp::delay::AllPass;
use crate::dsp::{Frame, db_to_gain, smoothing};

/// Fixed 2x2 matrix: narrower, swap, mono and the static panners.
pub(crate) struct Matrix {
    m: [[f32; 2]; 2],
}

impl Matrix {
    pub(crate) fn narrower() -> Self {
        let same = 0.5 * (1.0 + cal::NARROWER_SIDE);
        let cross = 0.5 * (1.0 - cal::NARROWER_SIDE);
        Self {
            m: [[same, cross], [cross, same]],
        }
    }

    pub(crate) fn swap() -> Self {
        Self {
            m: [[0.0, 1.0], [1.0, 0.0]],
        }
    }

    pub(crate) fn mono() -> Self {
        Self {
            m: [[0.5, 0.5], [0.5, 0.5]],
        }
    }

    /// The whole image at position `p` (-1 left, +1 right).
    pub(crate) fn pan(p: f64) -> Self {
        Self { m: pan(p) }
    }
}

/// Equal-power panning of a stereo signal: the far channel moves over instead
/// of being turned down, so no instrument is lost. Sound from the middle keeps
/// its power everywhere.
#[inline]
pub(crate) fn pan(p: f64) -> [[f32; 2]; 2] {
    let (sin, cos) = ((1.0 - p.abs()) * FRAC_PI_2).sin_cos();
    let trim = (2.0 / ((1.0 + cos).powi(2) + sin * sin)).sqrt();
    let (near, moved, far) = (trim as f32, (trim * cos) as f32, (trim * sin) as f32);
    if p < 0.0 {
        [[near, moved], [0.0, far]]
    } else {
        [[far, 0.0], [moved, near]]
    }
}

/// A copy of the middle with its phases scattered and no bass. Added to the
/// sides it makes room around the music and cancels out in mono.
struct Diffuse {
    high_pass: Biquad,
    chain: [AllPass; 3],
}

impl Diffuse {
    fn new() -> Self {
        Self {
            high_pass: Biquad::new(Coeffs::highpass(cal::DIFFUSE_HPF_HZ, FRAC_1_SQRT_2)),
            chain: DECORRELATOR_1.map(|(m, a)| AllPass::new(m, -a)),
        }
    }

    #[inline]
    fn tick(&mut self, mid: f64) -> f64 {
        let x = self.high_pass.tick(mid);
        self.chain.iter_mut().fold(x, |x, stage| stage.tick(x))
    }
}

pub(crate) struct Widener {
    shelf: Biquad,
    diffuse: Diffuse,
    trim: f64,
}

impl Widener {
    pub(crate) fn new() -> Self {
        let (hz, db) = cal::WIDENER_SHELF;
        Self {
            shelf: Biquad::new(Coeffs::high_shelf(hz, db, 0.8)),
            diffuse: Diffuse::new(),
            trim: db_to_gain(cal::WIDENER_TRIM_DB),
        }
    }
}

impl Node for Widener {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            let (l, r) = (f[0] as f64, f[1] as f64);
            let mid = 0.5 * (l + r);
            let side =
                self.shelf.tick(0.5 * (l - r)) + cal::WIDENER_DIFFUSE * self.diffuse.tick(mid);
            *f = [
                (self.trim * (mid + side)) as f32,
                (self.trim * (mid - side)) as f32,
            ];
        }
    }

    fn tail(&self) -> usize {
        4800
    }
}

impl Node for Matrix {
    fn process(&mut self, frames: &mut [Frame]) {
        let m = self.m;
        for f in frames {
            let [l, r] = *f;
            *f = [m[0][0] * l + m[0][1] * r, m[1][0] * l + m[1][1] * r];
        }
    }
}

/// ST01 width factor from the inter-channel correlation.
pub(crate) fn width_for_correlation(rho: f64) -> f64 {
    0.5 + 0.5 * ((rho + 0.2) / 0.7).clamp(0.0, 1.0)
}

pub(crate) fn enhancer_side_coeffs() -> [Coeffs; 3] {
    let (lf, lg) = cal::ENHANCER_LOW_SHELF;
    let (hf, hg) = cal::ENHANCER_HIGH_SHELF;
    let (pf, pg, pq) = cal::ENHANCER_PEAK;
    [
        Coeffs::low_shelf(lf, lg, cal::ENHANCER_SLOPE),
        Coeffs::high_shelf(hf, hg, cal::ENHANCER_SLOPE),
        Coeffs::peaking(pf, pg, pq),
    ]
}

/// ST01.
pub(crate) struct Enhancer {
    side: [Biquad; 3],
    diffuse: Diffuse,
    lr: f64,
    ll: f64,
    rr: f64,
    a: f64,
}

impl Enhancer {
    pub(crate) fn new() -> Self {
        Self {
            side: enhancer_side_coeffs().map(Biquad::new),
            diffuse: Diffuse::new(),
            lr: 0.0,
            ll: 0.0,
            rr: 0.0,
            a: smoothing(cal::ENHANCER_CORRELATION_S),
        }
    }
}

impl Node for Enhancer {
    fn process(&mut self, frames: &mut [Frame]) {
        let a = self.a;
        for f in frames {
            let (l, r) = (f[0] as f64, f[1] as f64);
            self.lr = a * self.lr + (1.0 - a) * l * r;
            self.ll = a * self.ll + (1.0 - a) * l * l;
            self.rr = a * self.rr + (1.0 - a) * r * r;
            let rho = self.lr / ((self.ll * self.rr).sqrt() + 1.0e-12);
            let w = width_for_correlation(rho);
            let m = 0.5 * (l + r);
            let s = 0.5 * (l - r);
            let mut shaped = s;
            for b in &mut self.side {
                shaped = b.tick(shaped);
            }
            let s = s + w * (shaped - s) + cal::ENHANCER_DIFFUSE * self.diffuse.tick(m);
            *f = [(m + s) as f32, (m - s) as f32];
        }
    }

    fn tail(&self) -> usize {
        4800
    }
}
