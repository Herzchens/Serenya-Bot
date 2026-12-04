//! RBJ biquads and first-order sections, `y = sum b x - sum a y`.

use std::f64::consts::{PI, TAU};

use super::{FS, flush};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Coeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Coeffs {
    fn normalised(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    fn omega(f0: f64) -> (f64, f64) {
        let w = TAU * f0 / FS;
        (w.cos(), w.sin())
    }

    pub(crate) fn peaking(f0: f64, gain_db: f64, q: f64) -> Self {
        let a = 10.0_f64.powf(gain_db / 40.0);
        let (cos, sin) = Self::omega(f0);
        let alpha = sin / (2.0 * q);
        Self::normalised(
            1.0 + alpha * a,
            -2.0 * cos,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos,
            1.0 - alpha / a,
        )
    }

    fn shelf(f0: f64, gain_db: f64, slope: f64, high: bool) -> Self {
        let a = 10.0_f64.powf(gain_db / 40.0);
        let (cos, sin) = Self::omega(f0);
        let alpha = sin / 2.0 * ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).sqrt();
        let beta = 2.0 * a.sqrt() * alpha;
        let sign = if high { -1.0 } else { 1.0 };
        let c = sign * cos;
        let b0 = a * ((a + 1.0) - (a - 1.0) * c + beta);
        let b1 = sign * 2.0 * a * ((a - 1.0) - (a + 1.0) * c);
        let b2 = a * ((a + 1.0) - (a - 1.0) * c - beta);
        let a0 = (a + 1.0) + (a - 1.0) * c + beta;
        let a1 = sign * -2.0 * ((a - 1.0) + (a + 1.0) * c);
        let a2 = (a + 1.0) + (a - 1.0) * c - beta;
        Self::normalised(b0, b1, b2, a0, a1, a2)
    }

    pub(crate) fn low_shelf(f0: f64, gain_db: f64, slope: f64) -> Self {
        Self::shelf(f0, gain_db, slope, false)
    }

    pub(crate) fn high_shelf(f0: f64, gain_db: f64, slope: f64) -> Self {
        Self::shelf(f0, gain_db, slope, true)
    }

    pub(crate) fn lowpass(f0: f64, q: f64) -> Self {
        let (cos, sin) = Self::omega(f0);
        let alpha = sin / (2.0 * q);
        let b = (1.0 - cos) / 2.0;
        Self::normalised(b, 2.0 * b, b, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    pub(crate) fn highpass(f0: f64, q: f64) -> Self {
        let (cos, sin) = Self::omega(f0);
        let alpha = sin / (2.0 * q);
        let b = (1.0 + cos) / 2.0;
        Self::normalised(b, -2.0 * b, b, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    /// Band-pass with 0 dB peak gain between the two edge frequencies.
    pub(crate) fn bandpass_edges(low: f64, high: f64) -> Self {
        let f0 = (low * high).sqrt();
        let q = f0 / (high - low);
        let (cos, sin) = Self::omega(f0);
        let alpha = sin / (2.0 * q);
        Self::normalised(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    /// Magnitude response at `f` Hz.
    #[cfg(test)]
    pub(crate) fn magnitude(&self, f: f64) -> f64 {
        magnitude(&[self.b0, self.b1, self.b2], &[1.0, self.a1, self.a2], f)
    }
}

#[cfg(test)]
pub(crate) fn magnitude(b: &[f64], a: &[f64], f: f64) -> f64 {
    let w = TAU * f / FS;
    let eval = |c: &[f64]| {
        let (mut re, mut im) = (0.0, 0.0);
        for (k, &v) in c.iter().enumerate() {
            re += v * (w * k as f64).cos();
            im -= v * (w * k as f64).sin();
        }
        (re * re + im * im).sqrt()
    };
    eval(b) / eval(a)
}

/// Transposed direct form II.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Biquad {
    pub c: Coeffs,
    z1: f64,
    z2: f64,
}

impl Biquad {
    pub(crate) fn new(c: Coeffs) -> Self {
        Self {
            c,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: f64) -> f64 {
        let y = self.c.b0 * x + self.z1;
        self.z1 = flush(self.c.b1 * x - self.c.a1 * y + self.z2);
        self.z2 = flush(self.c.b2 * x - self.c.a2 * y);
        y
    }
}

/// First-order section.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FirstOrder {
    pub b0: f64,
    pub b1: f64,
    pub a1: f64,
    z: f64,
}

impl FirstOrder {
    pub(crate) fn new(b0: f64, b1: f64, a1: f64) -> Self {
        Self { b0, b1, a1, z: 0.0 }
    }

    /// Spec shelf `S(z; gL, gH, fc)`: gain `gL` at DC, `gH` at Nyquist.
    pub(crate) fn shelf(g_low: f64, g_high: f64, fc: f64) -> Self {
        let k = 2.0 * FS;
        let wc = 2.0 * FS * (PI * fc / FS).tan();
        let d = k + wc;
        Self::new(
            (g_high * k + g_low * wc) / d,
            (-g_high * k + g_low * wc) / d,
            (wc - k) / d,
        )
    }

    /// `y = (1 - p) x + p y[n-1]` with `p = exp(-2 pi fc / Fs)`.
    pub(crate) fn lowpass(fc: f64) -> Self {
        let p = (-TAU * fc / FS).exp();
        Self::new(1.0 - p, 0.0, -p)
    }

    /// `H = (1 - z^-1) / (1 - rho z^-1)`.
    pub(crate) fn dc_blocker(fc: f64) -> Self {
        let rho = (-TAU * fc / FS).exp();
        Self::new(1.0, -1.0, -rho)
    }

    /// Replaces `H(z)` by `H(z / r)`: coefficient `i` is multiplied by `r^i`.
    pub(crate) fn windowed(mut self, r: f64) -> Self {
        self.b1 *= r;
        self.a1 *= r;
        self
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z;
        self.z = flush(self.b1 * x - self.a1 * y);
        y
    }

    #[cfg(test)]
    pub(crate) fn state(&self) -> f64 {
        self.z
    }

    #[cfg(test)]
    pub(crate) fn magnitude(&self, f: f64) -> f64 {
        magnitude(&[self.b0, self.b1], &[1.0, self.a1], f)
    }
}
