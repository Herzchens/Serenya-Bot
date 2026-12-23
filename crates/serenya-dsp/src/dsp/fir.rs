//! Windowed-sinc design and a small direct-form FIR.

use std::f64::consts::PI;

/// Zeroth-order modified Bessel function of the first kind.
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..40 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
        if term < 1.0e-18 * sum {
            break;
        }
    }
    sum
}

/// Kaiser window over `[-1, 1]`.
pub(crate) struct Kaiser {
    beta: f64,
    peak: f64,
}

impl Kaiser {
    pub(crate) fn new(beta: f64) -> Self {
        Self {
            beta,
            peak: bessel_i0(beta),
        }
    }

    pub(crate) fn at(&self, t: f64) -> f64 {
        if t.abs() >= 1.0 {
            0.0
        } else {
            bessel_i0(self.beta * (1.0 - t * t).sqrt()) / self.peak
        }
    }
}

pub(crate) fn sinc(x: f64) -> f64 {
    if x.abs() < 1.0e-12 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    }
}

/// Linear-phase low-pass of odd length with unity DC gain. `cutoff` is a
/// fraction of the sample rate (0.5 = Nyquist).
pub(crate) fn lowpass(len: usize, cutoff: f64, beta: f64) -> Vec<f64> {
    let half = (len - 1) as f64 / 2.0;
    let window = Kaiser::new(beta);
    let mut h: Vec<f64> = (0..len)
        .map(|n| {
            let t = n as f64 - half;
            2.0 * cutoff * sinc(2.0 * cutoff * t) * window.at(t / (half + 1.0))
        })
        .collect();
    let sum: f64 = h.iter().sum();
    h.iter_mut().for_each(|v| *v /= sum);
    h
}

/// Direct-form FIR with a doubled history buffer.
#[derive(Clone)]
pub(crate) struct Fir {
    taps: Vec<f64>,
    hist: Vec<f64>,
    pos: usize,
}

impl Fir {
    pub(crate) fn new(taps: Vec<f64>) -> Self {
        let n = taps.len();
        Self {
            taps,
            hist: vec![0.0; 2 * n],
            pos: 0,
        }
    }

    /// Stores a sample without computing an output.
    #[inline]
    pub(crate) fn push(&mut self, x: f64) {
        let n = self.taps.len();
        self.pos = if self.pos == 0 { n - 1 } else { self.pos - 1 };
        self.hist[self.pos] = x;
        self.hist[self.pos + n] = x;
    }

    /// Output for the most recently pushed sample.
    #[inline]
    pub(crate) fn output(&self) -> f64 {
        let n = self.taps.len();
        self.hist[self.pos..self.pos + n]
            .iter()
            .zip(&self.taps)
            .map(|(x, h)| x * h)
            .sum()
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: f64) -> f64 {
        self.push(x);
        self.output()
    }
}
