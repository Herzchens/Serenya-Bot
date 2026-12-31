//! Streaming STFT / ISTFT with square-root Hann windows.

use std::f64::consts::PI;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

pub(crate) type Spectrum = Vec<Complex<f32>>;

/// Periodic Hann window.
pub(crate) fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos()) as f32)
        .collect()
}

type Forward = dyn RealToComplex<f32>;
type Inverse = dyn ComplexToReal<f32>;

/// The transforms of `n` samples. They never change, so whatever uses them at
/// the same time shares them.
fn plan(n: usize) -> (Arc<Forward>, Arc<Inverse>) {
    type Plan = (usize, Weak<Forward>, Weak<Inverse>);
    static PLANS: Mutex<Vec<Plan>> = Mutex::new(Vec::new());
    let mut plans = PLANS.lock().unwrap_or_else(PoisonError::into_inner);
    plans.retain(|(_, forward, _)| forward.strong_count() > 0);
    // Looks at no other size: that would keep it alive for a moment.
    let mut known = (plans.iter().filter(|(size, ..)| *size == n))
        .filter_map(|(_, forward, inverse)| Some((forward.upgrade()?, inverse.upgrade()?)));
    if let Some(plan) = known.next() {
        return plan;
    }
    let mut planner = RealFftPlanner::<f32>::new();
    let (forward, inverse) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    plans.push((n, Arc::downgrade(&forward), Arc::downgrade(&inverse)));
    (forward, inverse)
}

/// Preallocated forward/inverse real FFT of one size.
pub(crate) struct RealFft {
    forward: Arc<Forward>,
    inverse: Arc<Inverse>,
    time: Vec<f32>,
    freq: Spectrum,
    scratch_f: Spectrum,
    scratch_i: Spectrum,
}

impl RealFft {
    pub(crate) fn new(n: usize) -> Self {
        let (forward, inverse) = plan(n);
        Self {
            time: vec![0.0; n],
            freq: forward.make_output_vec(),
            scratch_f: forward.make_scratch_vec(),
            scratch_i: inverse.make_scratch_vec(),
            forward,
            inverse,
        }
    }

    pub(crate) fn bins(&self) -> usize {
        self.freq.len()
    }

    /// Working time-domain buffer (input of `forward`, output of `inverse`).
    pub(crate) fn time(&mut self) -> &mut [f32] {
        &mut self.time
    }

    /// Transforms the time buffer into `out`.
    pub(crate) fn forward(&mut self, out: &mut [Complex<f32>]) {
        // Lengths are fixed at construction, so this cannot fail.
        self.forward
            .process_with_scratch(&mut self.time, out, &mut self.scratch_f)
            .expect("FFT buffer sizes are fixed");
    }

    /// Transforms `spec` into the time buffer, normalised by `1/n`.
    pub(crate) fn inverse(&mut self, spec: &[Complex<f32>]) {
        self.freq.copy_from_slice(spec);
        // A real signal has real DC and Nyquist bins.
        self.freq[0].im = 0.0;
        let last = self.freq.len() - 1;
        self.freq[last].im = 0.0;
        self.inverse
            .process_with_scratch(&mut self.freq, &mut self.time, &mut self.scratch_i)
            .expect("FFT buffer sizes are fixed");
        let scale = 1.0 / self.time.len() as f32;
        self.time.iter_mut().for_each(|v| *v *= scale);
    }
}

/// Block-hop STFT with `IN` analysed channels and `OUT` synthesised channels.
/// The latency from input to output is exactly `n` samples.
pub(crate) struct Stft<const IN: usize, const OUT: usize> {
    n: usize,
    hop: usize,
    fill: usize,
    fft: RealFft,
    window_a: Vec<f32>,
    window_s: Vec<f32>,
    input: [Vec<f32>; IN],
    overlap: [Vec<f32>; OUT],
    ready: [Vec<f32>; OUT],
    spec_in: [Spectrum; IN],
    spec_out: [Spectrum; OUT],
}

impl<const IN: usize, const OUT: usize> Stft<IN, OUT> {
    pub(crate) fn new(n: usize, hop: usize) -> Self {
        let fft = RealFft::new(n);
        let bins = fft.bins();
        let window_a: Vec<f32> = hann(n).iter().map(|v| v.sqrt()).collect();
        // Normalise so that sum_m w_a[n - mH] w_s[n - mH] = 1.
        let norm: f32 = (0..n / hop).map(|m| window_a[m * hop].powi(2)).sum();
        let window_s = window_a.iter().map(|v| v / norm).collect();
        Self {
            n,
            hop,
            fill: 0,
            fft,
            window_a,
            window_s,
            input: std::array::from_fn(|_| vec![0.0; n]),
            overlap: std::array::from_fn(|_| vec![0.0; n]),
            ready: std::array::from_fn(|_| vec![0.0; hop]),
            spec_in: std::array::from_fn(|_| vec![Complex::default(); bins]),
            spec_out: std::array::from_fn(|_| vec![Complex::default(); bins]),
        }
    }

    pub(crate) fn latency(&self) -> usize {
        self.n
    }

    /// Feeds one sample per input channel; `modify` runs once per hop.
    #[inline]
    pub(crate) fn tick(
        &mut self,
        x: [f32; IN],
        modify: impl FnMut(&[Spectrum; IN], &mut [Spectrum; OUT]),
    ) -> [f32; OUT] {
        let out = std::array::from_fn(|c| self.ready[c][self.fill]);
        let start = self.n - self.hop + self.fill;
        for (buf, &v) in self.input.iter_mut().zip(&x) {
            buf[start] = v;
        }
        self.fill += 1;
        if self.fill == self.hop {
            self.fill = 0;
            self.frame(modify);
        }
        out
    }

    fn frame(&mut self, mut modify: impl FnMut(&[Spectrum; IN], &mut [Spectrum; OUT])) {
        for c in 0..IN {
            for ((t, &x), &w) in self
                .fft
                .time()
                .iter_mut()
                .zip(&self.input[c])
                .zip(&self.window_a)
            {
                *t = x * w;
            }
            self.fft.forward(&mut self.spec_in[c]);
            self.input[c].copy_within(self.hop.., 0);
        }
        modify(&self.spec_in, &mut self.spec_out);
        for c in 0..OUT {
            self.fft.inverse(&self.spec_out[c]);
            let overlap = &mut self.overlap[c];
            for ((o, &t), &w) in overlap
                .iter_mut()
                .zip(self.fft.time().iter())
                .zip(&self.window_s)
            {
                *o += t * w;
            }
            self.ready[c].copy_from_slice(&overlap[..self.hop]);
            overlap.copy_within(self.hop.., 0);
            overlap[self.n - self.hop..].fill(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transforms_of_one_size_are_shared_while_in_use() {
        // No other test uses this size.
        let (one, other) = (RealFft::new(1_234), RealFft::new(1_234));
        assert!(Arc::ptr_eq(&one.forward, &other.forward));
        assert!(Arc::ptr_eq(&one.inverse, &other.inverse));

        let gone = Arc::downgrade(&one.forward);
        drop((one, other));
        assert!(gone.upgrade().is_none(), "kept for nobody");
    }
}
