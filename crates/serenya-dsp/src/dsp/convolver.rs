//! Uniformly partitioned overlap-save convolution.

use realfft::num_complex::Complex;

use super::stft::{RealFft, Spectrum};

/// `IN x OUT` convolution matrix with block `b`; latency is `b` samples.
pub(crate) struct Convolver<const IN: usize, const OUT: usize> {
    b: usize,
    partitions: usize,
    fft: RealFft,
    /// `ir[i][o][j]`: spectrum of partition `j`; empty when the path is unused.
    ir: [[Vec<Spectrum>; OUT]; IN],
    /// Frequency-domain delay line per input.
    history: [Vec<Spectrum>; IN],
    head: usize,
    input: [Vec<f32>; IN],
    output: [Vec<f32>; OUT],
    sum: Spectrum,
    fill: usize,
}

impl<const IN: usize, const OUT: usize> Convolver<IN, OUT> {
    /// `response(i, o)` returns the impulse response from input `i` to
    /// output `o`, or an empty vector.
    pub(crate) fn new(b: usize, response: impl Fn(usize, usize) -> Vec<f32>) -> Self {
        let mut fft = RealFft::new(2 * b);
        let bins = fft.bins();
        let responses: [[Vec<f32>; OUT]; IN] =
            std::array::from_fn(|i| std::array::from_fn(|o| response(i, o)));
        let longest = responses
            .iter()
            .flatten()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .max(1);
        let partitions = longest.div_ceil(b);
        let ir = std::array::from_fn(|i| {
            std::array::from_fn(|o| {
                responses[i][o]
                    .chunks(b)
                    .map(|part| {
                        let time = fft.time();
                        time.fill(0.0);
                        time[..part.len()].copy_from_slice(part);
                        let mut spec = vec![Complex::default(); bins];
                        fft.forward(&mut spec);
                        spec
                    })
                    .collect()
            })
        });
        Self {
            b,
            partitions,
            ir,
            history: std::array::from_fn(|_| vec![vec![Complex::default(); bins]; partitions]),
            head: 0,
            input: std::array::from_fn(|_| vec![0.0; 2 * b]),
            output: std::array::from_fn(|_| vec![0.0; b]),
            sum: vec![Complex::default(); bins],
            fill: 0,
            fft,
        }
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: [f32; IN]) -> [f32; OUT] {
        let out = std::array::from_fn(|o| self.output[o][self.fill]);
        for (buf, &v) in self.input.iter_mut().zip(&x) {
            buf[self.b + self.fill] = v;
        }
        self.fill += 1;
        if self.fill == self.b {
            self.fill = 0;
            self.block();
        }
        out
    }

    fn block(&mut self) {
        self.head = (self.head + 1) % self.partitions;
        for i in 0..IN {
            self.fft.time().copy_from_slice(&self.input[i]);
            self.fft.forward(&mut self.history[i][self.head]);
            self.input[i].copy_within(self.b.., 0);
        }
        for o in 0..OUT {
            self.sum.fill(Complex::default());
            for i in 0..IN {
                for (j, h) in self.ir[i][o].iter().enumerate() {
                    let x = &self.history[i][(self.head + self.partitions - j) % self.partitions];
                    for ((s, &a), &c) in self.sum.iter_mut().zip(x).zip(h) {
                        *s += a * c;
                    }
                }
            }
            self.fft.inverse(&self.sum);
            self.output[o].copy_from_slice(&self.fft.time()[self.b..]);
        }
    }
}
