//! Windowed-sinc design and a small direct-form FIR.

use std::f64::consts::PI;

/// So many points are calculated together: what fits the registers.
const LANES: usize = 8;

/// Zeroth-order modified Bessel function of the first kind, given `x^2 / 4`.
fn bessel_i0(quarter_square: [f64; LANES]) -> [f64; LANES] {
    let mut sum = [1.0; LANES];
    let mut term = [1.0; LANES];
    for k in 1..40 {
        let scale = 1.0 / f64::from(k * k);
        for ((term, sum), q) in term.iter_mut().zip(&mut sum).zip(quarter_square) {
            *term *= q * scale;
            *sum += *term;
        }
        if term
            .iter()
            .zip(&sum)
            .all(|(term, sum)| *term < 1.0e-18 * sum)
        {
            break;
        }
    }
    sum
}

/// `sin(pi c d) / (pi c d)` at distances `d` one sample apart, under a Kaiser
/// window that ends `reach` samples away from the centre.
pub(crate) struct WindowedSinc {
    cutoff: f64,
    reach: f64,
    quarter_square: f64,
    peak: f64,
    /// Sine and cosine of `pi c n`.
    turns: Vec<[f64; 2]>,
}

impl WindowedSinc {
    /// For rows of up to `len` samples.
    pub(crate) fn new(cutoff: f64, beta: f64, reach: f64, len: usize) -> Self {
        let quarter_square = beta * beta / 4.0;
        Self {
            cutoff,
            reach,
            quarter_square,
            peak: bessel_i0([quarter_square; LANES])[0],
            turns: (0..len)
                .map(|n| (PI * cutoff * n as f64).sin_cos().into())
                .collect(),
        }
    }

    /// The values at the distances `first`, `first - 1` and so on.
    pub(crate) fn row(&self, first: f64, row: &mut [f64]) {
        let (sin, cos) = (PI * self.cutoff * first).sin_cos();
        let rows = row.chunks_mut(LANES).zip(self.turns.chunks(LANES));
        for (block, (values, turns)) in rows.enumerate() {
            let distance: [f64; LANES] =
                std::array::from_fn(|i| first - (block * LANES + i) as f64);
            let window = bessel_i0(distance.map(|d| {
                let t = d / self.reach;
                self.quarter_square * (1.0 - t * t).max(0.0)
            }));
            for (((value, turn), d), window) in
                values.iter_mut().zip(turns).zip(distance).zip(window)
            {
                let x = PI * self.cutoff * d;
                let sinc = if x.abs() < 1.0e-12 {
                    1.0
                } else {
                    (sin * turn[1] - cos * turn[0]) / x
                };
                let inside = d.abs() < self.reach;
                *value = if inside {
                    sinc * window / self.peak
                } else {
                    0.0
                };
            }
        }
    }
}

/// One value of [`WindowedSinc`] as the textbooks have it.
#[cfg(test)]
pub(crate) fn windowed_sinc(cutoff: f64, beta: f64, t: f64, d: f64) -> f64 {
    let bessel = |x: f64| {
        let terms = (1..40).scan(1.0, |term, k| {
            *term *= (x / (2.0 * f64::from(k))).powi(2);
            Some(*term)
        });
        1.0 + terms.sum::<f64>()
    };
    if t.abs() >= 1.0 {
        return 0.0;
    }
    let x = PI * cutoff * d;
    let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
    sinc * bessel(beta * (1.0 - t * t).sqrt()) / bessel(beta)
}

/// Linear-phase low-pass of odd length with unity DC gain. `cutoff` is a
/// fraction of the sample rate (0.5 = Nyquist).
pub(crate) fn lowpass(len: usize, cutoff: f64, beta: f64) -> Vec<f64> {
    let half = (len - 1) as f64 / 2.0;
    let mut h = vec![0.0; len];
    WindowedSinc::new(2.0 * cutoff, beta, half + 1.0, len).row(half, &mut h);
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
}
