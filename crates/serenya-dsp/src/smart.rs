//! The mixing half of Smart Mix: an equal-power crossfade done separately in
//! three Linkwitz-Riley bands, each with its own correlation compensation.

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2};

use crate::calibration::{smart_mix as cal, transition};
use crate::dsp::biquad::{Biquad, Coeffs};
use crate::dsp::{FS, smoothing};
use crate::transition::{compensation_gain, soft_clip};

/// A fourth order Linkwitz-Riley section: one Butterworth biquad twice.
#[derive(Clone, Copy)]
struct Lr4([Biquad; 2]);

impl Lr4 {
    fn new(c: Coeffs) -> Self {
        Self([Biquad::new(c); 2])
    }

    fn tick(&mut self, x: f64) -> f64 {
        let first = self.0[0].tick(x);
        self.0[1].tick(first)
    }
}

/// Splits one channel into low, mid and high. Their sum is all-pass: the low
/// band passes through the phase of the upper crossover too.
#[derive(Clone, Copy)]
struct Split {
    low: Lr4,
    align: [Lr4; 2],
    rest: Lr4,
    mid: Lr4,
    high: Lr4,
}

impl Split {
    fn new() -> Self {
        let q = FRAC_1_SQRT_2;
        let (lower, upper) = (cal::LOW_BAND_HZ, cal::HIGH_BAND_HZ);
        let below = Lr4::new(Coeffs::lowpass(upper, q));
        let above = Lr4::new(Coeffs::highpass(upper, q));
        Self {
            low: Lr4::new(Coeffs::lowpass(lower, q)),
            align: [below, above],
            rest: Lr4::new(Coeffs::highpass(lower, q)),
            mid: below,
            high: above,
        }
    }

    fn tick(&mut self, x: f64) -> [f64; 3] {
        let low = self.low.tick(x);
        let low = self.align[0].tick(low) + self.align[1].tick(low);
        let rest = self.rest.tick(x);
        [low, self.mid.tick(rest), self.high.tick(rest)]
    }
}

#[derive(Clone, Copy)]
struct Meter {
    outgoing: f64,
    incoming: f64,
    cross: f64,
    gain: f64,
}

/// Overlaps the end of one track with the start of the next. The caller aligns
/// the downbeats and matches the tempo of the incoming track first, following
/// a [`SmartPlan`](crate::SmartPlan).
pub struct SmartMixer {
    split: [[Split; 2]; 2],
    meters: [Meter; 3],
    length: usize,
    position: usize,
    gain_incoming: f64,
    meter: f64,
    glide: f64,
}

impl SmartMixer {
    /// `length_frames` is the overlap; `gain_incoming` the loudness match.
    pub fn new(length_frames: usize, gain_incoming: f64) -> Self {
        Self {
            split: [[Split::new(); 2]; 2],
            meters: [Meter {
                outgoing: 0.0,
                incoming: 0.0,
                cross: 0.0,
                gain: 1.0,
            }; 3],
            length: length_frames.max(1),
            position: 0,
            gain_incoming,
            meter: smoothing(transition::METER_S),
            glide: smoothing(transition::GAIN_S),
        }
    }

    pub fn length_frames(&self) -> usize {
        self.length
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn is_done(&self) -> bool {
        self.position >= self.length
    }

    /// Mixes equally long interleaved stereo blocks and appends to `out`.
    /// After the overlap only `incoming` is heard, unchanged.
    ///
    /// # Panics
    /// If the blocks differ in length or are not whole stereo frames.
    pub fn mix(&mut self, outgoing: &[f32], incoming: &[f32], out: &mut Vec<f32>) {
        assert!(
            outgoing.len() == incoming.len() && outgoing.len().is_multiple_of(2),
            "blocks must be equally long interleaved stereo"
        );
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        for (x, y) in outgoing
            .as_chunks::<2>()
            .0
            .iter()
            .zip(incoming.as_chunks::<2>().0)
        {
            let x = x.map(finite);
            let y = y.map(finite);
            if self.is_done() {
                out.extend(y.map(soft_clip));
                continue;
            }
            self.frame(x, y, out);
            self.position += 1;
        }
    }

    fn frame(&mut self, x: [f32; 2], y: [f32; 2], out: &mut Vec<f32>) {
        let u = (self.position as f64 + 0.5) / self.length as f64;
        let (b, a) = (FRAC_PI_2 * u).sin_cos();
        // The loudness match is released over the second half, so that the
        // track goes on at its own level.
        let level = if u <= 0.5 {
            self.gain_incoming
        } else {
            self.gain_incoming.powf(2.0 * (1.0 - u))
        };
        let mut bands = [[[0.0; 2]; 3]; 2];
        for channel in 0..2 {
            let first = self.split[0][channel].tick(f64::from(x[channel]));
            let second = self.split[1][channel].tick(level * f64::from(y[channel]));
            for band in 0..3 {
                bands[0][band][channel] = first[band];
                bands[1][band][channel] = second[band];
            }
        }
        let mut sum = [0.0; 2];
        for (band, meter) in self.meters.iter_mut().enumerate() {
            let (p, q) = (bands[0][band], bands[1][band]);
            let m = self.meter;
            let power = |v: [f64; 2]| 0.5 * (v[0] * v[0] + v[1] * v[1]);
            meter.outgoing = m * meter.outgoing + (1.0 - m) * power(p);
            meter.incoming = m * meter.incoming + (1.0 - m) * power(q);
            meter.cross = m * meter.cross + (1.0 - m) * 0.5 * (p[0] * q[0] + p[1] * q[1]);
            let c = compensation_gain(meter.outgoing, meter.incoming, meter.cross, a, b);
            meter.gain = self.glide * meter.gain + (1.0 - self.glide) * c;
            for channel in 0..2 {
                sum[channel] += meter.gain * (a * p[channel] + b * q[channel]);
            }
        }
        // The band sum is all-pass, not identical: fade between the plain mix
        // and it at both ends to avoid a step in phase.
        let edge = cal::EDGE_S * FS;
        let from_end = (self.length - 1 - self.position) as f64;
        let wet = (self.position as f64 / edge).min(from_end / edge).min(1.0);
        for channel in 0..2 {
            let plain = a * f64::from(x[channel]) + b * level * f64::from(y[channel]);
            let mixed = (1.0 - wet) * plain + wet * sum[channel];
            out.push(soft_clip(mixed as f32));
        }
    }
}
