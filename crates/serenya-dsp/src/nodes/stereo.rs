//! Stereo-field effects. Only ST01 (enhancer) has a spec formula.

use std::f64::consts::{FRAC_PI_4, SQRT_2};

use super::Node;
use crate::calibration::stereo as cal;
use crate::dsp::biquad::{Biquad, Coeffs};
use crate::dsp::{Frame, smoothing};

/// Fixed 2x2 matrix: width change, swap, mono and the static panners.
pub(crate) struct Matrix {
    m: [[f32; 2]; 2],
}

impl Matrix {
    fn mid_side(side: f32, trim: f32) -> Self {
        let same = 0.5 * (1.0 + side) * trim;
        let cross = 0.5 * (1.0 - side) * trim;
        Self {
            m: [[same, cross], [cross, same]],
        }
    }

    pub(crate) fn widener() -> Self {
        Self::mid_side(cal::WIDENER_SIDE, cal::WIDENER_TRIM)
    }

    pub(crate) fn narrower() -> Self {
        Self::mid_side(cal::NARROWER_SIDE, 1.0)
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

    /// Constant-power balance at position `p` (-1 left, +1 right), unity at
    /// the centre.
    pub(crate) fn pan(p: f64) -> Self {
        let [l, r] = balance(p);
        Self {
            m: [[l, 0.0], [0.0, r]],
        }
    }
}

pub(crate) fn balance(p: f64) -> [f32; 2] {
    let angle = (p + 1.0) * FRAC_PI_4;
    [(SQRT_2 * angle.cos()) as f32, (SQRT_2 * angle.sin()) as f32]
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
    lr: f64,
    ll: f64,
    rr: f64,
    a: f64,
}

impl Enhancer {
    pub(crate) fn new() -> Self {
        Self {
            side: enhancer_side_coeffs().map(Biquad::new),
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
            let s = s + w * (shaped - s);
            *f = [(m + s) as f32, (m - s) as f32];
        }
    }

    fn tail(&self) -> usize {
        4800
    }
}
