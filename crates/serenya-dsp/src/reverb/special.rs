//! RV07 gated, RV08 reverse, RV09 shimmer and RV12 freeze.

use std::f64::consts::PI;

use super::plate::Plate;
use super::{RoomReverb, balance, mix, tail_frames};
use crate::calibration::reverb as cal;
use crate::dsp::biquad::FirstOrder;
use crate::dsp::convolver::Convolver;
use crate::dsp::delay::Delay;
use crate::dsp::{FS, Frame, Rng, smoothing};
use crate::nodes::Node;
use crate::speed::pitch::PitchShifter;

/// Hysteresis gate with hold timer and raised-cosine gain.
pub(crate) struct Gate {
    energy: f64,
    a: f64,
    open: bool,
    since_hold: usize,
    hold: usize,
    open_level: f64,
    hold_level: f64,
    u: f64,
}

impl Gate {
    pub(crate) fn new() -> Self {
        let power = |db: f64| 10.0_f64.powf(db / 10.0);
        Self {
            energy: 0.0,
            a: smoothing(cal::GATE_ENVELOPE_S),
            open: false,
            since_hold: 0,
            hold: (cal::GATE_HOLD_S * FS).round() as usize,
            open_level: power(cal::GATE_OPEN_DB),
            hold_level: power(cal::GATE_HOLD_DB),
            u: 0.0,
        }
    }

    /// Returns the gain for the dry-signal energy `x^2`.
    #[inline]
    pub(crate) fn tick(&mut self, square: f64) -> f64 {
        self.energy = self.a * self.energy + (1.0 - self.a) * square;
        let level = self.energy + 1.0e-12;
        self.since_hold = self.since_hold.saturating_add(1);
        if level > self.hold_level {
            self.since_hold = 0;
        }
        if level > self.open_level {
            self.open = true;
        } else if level < self.hold_level && self.since_hold >= self.hold {
            self.open = false;
        }
        let step = if self.open {
            1.0 / (FS * cal::GATE_ATTACK_S)
        } else {
            -1.0 / (FS * cal::GATE_RELEASE_S)
        };
        self.u = (self.u + step).clamp(0.0, 1.0);
        (1.0 - (PI * self.u).cos()) / 2.0
    }
}

/// RV07 on the plate core.
pub(crate) struct Gated {
    plate: Plate,
    gate: Gate,
}

impl Gated {
    pub(crate) fn new() -> Self {
        Self {
            plate: Plate::new(),
            gate: Gate::new(),
        }
    }
}

impl Node for Gated {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            let (l, r) = (f[0] as f64, f[1] as f64);
            let g = self.gate.tick(0.5 * (l * l + r * r));
            let wet = self.plate.wet(0.5 * (l + r));
            mix(f, wet.map(|v| g * v), cal::GATE_DRY, cal::GATE_WET);
        }
    }

    fn tail(&self) -> usize {
        ((cal::GATE_HOLD_S + 0.2) * FS) as usize
    }
}

/// Synthetic decaying-noise response, unit energy, then time reversed.
pub(crate) fn reversed_response(channel: usize) -> Vec<f32> {
    let mut rng = Rng::new(0xA076_1D64_78BD_642F ^ (channel as u64 * 0x00E7_037E_D1A0_B428));
    let mut tone = FirstOrder::lowpass(cal::REVERSE_IR_LPF_HZ);
    let decay = 10.0_f64.powf(-3.0 / (FS * cal::REVERSE_RT60_S));
    let mut envelope = 1.0;
    let mut h: Vec<f64> = (0..cal::REVERSE_IR)
        .map(|_| {
            let v = tone.tick(rng.uniform() - 0.5) * envelope;
            envelope *= decay;
            v
        })
        .collect();
    let norm = 1.0 / h.iter().map(|v| v * v).sum::<f64>().sqrt();
    h.reverse();
    h.iter().map(|v| (v * norm) as f32).collect()
}

/// `y = g_d x[n - (N-1) - B] + g_w (x * h_r)[n - B]`.
pub(crate) struct Reverse {
    convolver: Convolver<2, 2>,
    dry: [Delay; 2],
}

pub(crate) const REVERSE_LATENCY: usize = cal::REVERSE_IR - 1 + cal::REVERSE_BLOCK;

impl Reverse {
    pub(crate) fn new() -> Self {
        Self {
            convolver: Convolver::new(cal::REVERSE_BLOCK, |i, o| {
                if i == o {
                    reversed_response(i)
                } else {
                    Vec::new()
                }
            }),
            dry: [Delay::new(REVERSE_LATENCY), Delay::new(REVERSE_LATENCY)],
        }
    }
}

impl Node for Reverse {
    fn process(&mut self, frames: &mut [Frame]) {
        let [dry_gain, wet_gain] = balance(cal::REVERSE_WET_DB);
        for f in frames {
            let wet = self.convolver.tick(*f);
            for ((sample, line), w) in f.iter_mut().zip(&mut self.dry).zip(wet) {
                let dry = line.process(*sample as f64, REVERSE_LATENCY) as f32;
                *sample = dry_gain * dry + wet_gain * w;
            }
        }
    }

    fn latency(&self) -> usize {
        REVERSE_LATENCY
    }
}

/// RV09: the tail goes back into the reverb an octave higher. Every round
/// moves the sound up, out of the range the reverb takes in, so it ends.
pub(crate) struct Shimmer {
    reverb: RoomReverb,
    shifter: PitchShifter,
    last: [f64; 2],
}

impl Shimmer {
    pub(crate) fn new() -> Self {
        Self {
            reverb: RoomReverb::new(cal::SHIMMER),
            shifter: PitchShifter::new(cal::SHIMMER_SEMITONES),
            last: [0.0; 2],
        }
    }

    #[inline]
    pub(crate) fn wet(&mut self, x: [f64; 2]) -> [f64; 2] {
        let risen = self.shifter.tick(self.last.map(|v| v as f32));
        let input = std::array::from_fn(|c| x[c] + cal::SHIMMER_FEEDBACK * f64::from(risen[c]));
        self.last = self.reverb.wet(input);
        self.last
    }
}

impl Node for Shimmer {
    fn process(&mut self, frames: &mut [Frame]) {
        let [dry, wet] = balance(cal::SHIMMER.wet_db);
        for f in frames {
            let w = self.wet([f[0] as f64, f[1] as f64]);
            mix(f, w, dry, wet);
        }
    }

    fn tail(&self) -> usize {
        tail_frames(cal::SHIMMER.t60[0] * 2.0)
    }
}

/// Capture -> Freeze -> Release cycle of RV12.
#[derive(Clone, Copy)]
pub(crate) struct FreezeCycle {
    pub capture: usize,
    pub transition: usize,
    pub hold: usize,
}

impl FreezeCycle {
    pub(crate) fn preset() -> Self {
        let n = |s: f64| (s * FS) as usize;
        Self {
            capture: n(cal::FREEZE_CAPTURE_S),
            transition: n(cal::FREEZE_TRANSITION_S),
            hold: n(cal::FREEZE_HOLD_S),
        }
    }

    pub(crate) fn period(&self) -> usize {
        self.capture + 2 * self.transition + self.hold
    }

    /// Raised-cosine ramp from 0 to 1 over the transition time.
    fn ramp(&self, t: usize) -> f64 {
        let t = t.min(self.transition) as f64;
        (1.0 - (PI * t / self.transition as f64).cos()) / 2.0
    }

    /// Freeze amount `q` at position `n` of the cycle.
    pub(crate) fn q(&self, n: usize) -> f64 {
        let mut n = n % self.period();
        if n < self.capture {
            return 0.0;
        }
        n -= self.capture;
        if n < self.transition {
            return self.ramp(n);
        }
        n -= self.transition;
        if n < self.hold {
            return 1.0;
        }
        self.ramp(self.transition - (n - self.hold))
    }

    /// Position on the release ramp (counting down) with freeze amount `q`.
    fn release_level(&self, q: f64) -> usize {
        ((1.0 - 2.0 * q).clamp(-1.0, 1.0).acos() / PI * self.transition as f64).round() as usize
    }
}

/// RV12.
pub(crate) struct Infinite {
    reverb: RoomReverb,
    cycle: FreezeCycle,
    position: usize,
    /// Remaining release ramp once the input has ended; the cycle stops.
    releasing: Option<usize>,
}

impl Infinite {
    pub(crate) fn new() -> Self {
        Self {
            reverb: RoomReverb::new(cal::INFINITE),
            cycle: FreezeCycle::preset(),
            position: 0,
            releasing: None,
        }
    }

    #[inline]
    pub(crate) fn wet(&mut self, x: [f64; 2]) -> [f64; 2] {
        let q = match &mut self.releasing {
            Some(left) => {
                let q = self.cycle.ramp(*left);
                *left = left.saturating_sub(1);
                q
            }
            None => {
                let q = self.cycle.q(self.position);
                self.position = (self.position + 1) % self.cycle.period();
                q
            }
        };
        self.reverb.wet_frozen(x, q)
    }

    /// Leaves the cycle so the tail decays (used when the track ends).
    fn release(&mut self) {
        if self.releasing.is_none() {
            let q = self.cycle.q(self.position);
            self.releasing = Some(self.cycle.release_level(q));
        }
    }
}

impl Node for Infinite {
    fn process(&mut self, frames: &mut [Frame]) {
        let [dry, wet] = balance(cal::INFINITE.wet_db);
        for f in frames {
            let w = self.wet([f[0] as f64, f[1] as f64]);
            mix(f, w, dry, wet);
        }
    }

    fn tail(&self) -> usize {
        tail_frames(cal::INFINITE.t60[0] + cal::FREEZE_TRANSITION_S)
    }

    fn end_of_input(&mut self) {
        self.release();
    }
}
