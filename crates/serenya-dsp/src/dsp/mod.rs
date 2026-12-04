//! Shared primitives.

pub(crate) mod biquad;
pub(crate) mod convolver;
pub(crate) mod delay;
pub(crate) mod fir;
pub(crate) mod stft;

pub(crate) const FS: f64 = 48000.0;

/// One stereo frame.
pub(crate) type Frame = [f32; 2];

/// Zeroes values too small to matter so recursive states never go denormal.
#[inline]
pub(crate) fn flush(x: f64) -> f64 {
    if x.abs() < 1.0e-20 { 0.0 } else { x }
}

pub(crate) fn db_to_gain(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

/// One-pole smoother coefficient `a(tau) = exp(-1 / (Fs tau))`.
pub(crate) fn smoothing(tau_s: f64) -> f64 {
    (-1.0 / (FS * tau_s)).exp()
}

/// Per-hop coefficient `lambda(tau) = exp(-H / (Fs tau))`.
pub(crate) fn hop_smoothing(hop: usize, tau_s: f64) -> f64 {
    (-(hop as f64) / (FS * tau_s)).exp()
}

/// Small deterministic xorshift generator for dither and noise.
#[derive(Clone)]
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    /// Uniform in `[0, 1)`.
    #[inline]
    pub(crate) fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Sine oscillator with phase kept in cycles, so it never loses precision.
#[derive(Clone)]
pub(crate) struct Lfo {
    phase: f64,
    step: f64,
}

impl Lfo {
    pub(crate) fn new(hz: f64, phase_cycles: f64) -> Self {
        Self {
            phase: phase_cycles.rem_euclid(1.0),
            step: hz / FS,
        }
    }

    /// Returns the current phase in cycles and advances.
    #[inline]
    pub(crate) fn tick(&mut self) -> f64 {
        let p = self.phase;
        self.phase += self.step;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        p
    }

    /// Returns `sin(2 pi phase)` and advances.
    #[inline]
    pub(crate) fn sin(&mut self) -> f64 {
        (std::f64::consts::TAU * self.tick()).sin()
    }
}
