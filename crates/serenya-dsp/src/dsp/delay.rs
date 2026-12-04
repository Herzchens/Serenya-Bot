//! Delay lines, Lagrange interpolation and all-pass sections.

use super::flush;

/// Ring buffer of past samples.
#[derive(Clone)]
pub(crate) struct Delay {
    buf: Vec<f64>,
    mask: usize,
    pos: usize,
}

impl Delay {
    /// Holds at least `max` past samples.
    pub(crate) fn new(max: usize) -> Self {
        let len = (max + 4).next_power_of_two();
        Self {
            buf: vec![0.0; len],
            mask: len - 1,
            pos: 0,
        }
    }

    #[inline]
    pub(crate) fn push(&mut self, x: f64) {
        self.pos = (self.pos + 1) & self.mask;
        self.buf[self.pos] = flush(x);
    }

    /// `x[n - k]` where `x[n]` is the most recently pushed sample.
    #[inline]
    pub(crate) fn read(&self, k: usize) -> f64 {
        self.buf[(self.pos.wrapping_sub(k)) & self.mask]
    }

    /// Delays `x` by exactly `d` samples (`d = 0` returns `x`).
    #[inline]
    pub(crate) fn process(&mut self, x: f64, d: usize) -> f64 {
        self.push(x);
        self.read(d)
    }

    /// Cubic Lagrange read of `x[n - delay]`, `delay >= 1`.
    #[inline]
    pub(crate) fn read_frac(&self, delay: f64) -> f64 {
        let m = delay.floor();
        let h = lagrange3(delay - m);
        let m = m as usize;
        h[0] * self.read(m - 1)
            + h[1] * self.read(m)
            + h[2] * self.read(m + 1)
            + h[3] * self.read(m + 2)
    }
}

/// Weights `h_k(mu)` for `k = -1, 0, 1, 2`.
#[inline]
pub(crate) fn lagrange3(mu: f64) -> [f64; 4] {
    [
        -mu * (mu - 1.0) * (mu - 2.0) / 6.0,
        (mu + 1.0) * (mu - 1.0) * (mu - 2.0) / 2.0,
        -(mu + 1.0) * mu * (mu - 2.0) / 2.0,
        (mu + 1.0) * mu * (mu - 1.0) / 6.0,
    ]
}

/// All-pass `(z^-d - a) / (1 - a z^-d)`: `v = w[n-d]`, `y = v - a x`,
/// `w = x + a y`. With `gain = r^d` it realises `H(z / r)`.
#[derive(Clone)]
pub(crate) struct AllPass {
    line: Delay,
    d: usize,
    a: f64,
    gain: f64,
}

impl AllPass {
    pub(crate) fn new(d: usize, a: f64) -> Self {
        Self::with_headroom(d, a, 0)
    }

    /// Extra capacity for modulated reads.
    pub(crate) fn with_headroom(d: usize, a: f64, extra: usize) -> Self {
        Self {
            line: Delay::new(d + extra),
            d,
            a,
            gain: 1.0,
        }
    }

    pub(crate) fn windowed(mut self, r: f64) -> Self {
        self.gain = r.powi(self.d as i32);
        self
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: f64) -> f64 {
        // Before the push, `read(0)` is `w[n-1]`.
        let v = self.gain * self.line.read(self.d - 1);
        let y = v - self.a * x;
        self.line.push(x + self.a * y);
        y
    }

    /// Same with a fractional, time-varying delay.
    #[inline]
    pub(crate) fn tick_modulated(&mut self, x: f64, delay: f64) -> f64 {
        let v = self.line.read_frac(delay - 1.0);
        let y = v - self.a * x;
        self.line.push(x + self.a * y);
        y
    }

    /// Internal delay line, `w[n - k]`.
    #[inline]
    pub(crate) fn tap(&self, k: usize) -> f64 {
        self.line.read(k)
    }
}
