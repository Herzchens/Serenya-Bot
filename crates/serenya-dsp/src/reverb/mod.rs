//! Shared reverb engine: sixteen channels are diffused in three steps and then
//! circulate in a feedback delay network.

pub(crate) mod plate;
pub(crate) mod special;
pub(crate) mod spring;

use std::f64::consts::TAU;

use crate::calibration::reverb as cal;
use crate::calibration::reverb::Space;
use crate::dsp::biquad::{Biquad, Coeffs, FirstOrder};
use crate::dsp::delay::{Delay, lagrange3};
use crate::dsp::{FS, Frame, Rng};
use crate::nodes::Node;

pub(crate) const LINES: usize = 16;
type Lines = [f32; LINES];

/// Normalised Hadamard `H16 / 4` by the fast Walsh-Hadamard transform.
#[inline]
pub(crate) fn hadamard(v: &mut Lines) {
    let mut h = 1;
    while h < LINES {
        for block in v.chunks_exact_mut(2 * h) {
            let (a, b) = block.split_at_mut(h);
            for (x, y) in a.iter_mut().zip(b) {
                (*x, *y) = (*x + *y, *x - *y);
            }
        }
        h *= 2;
    }
    v.iter_mut().for_each(|x| *x *= 0.25);
}

fn is_prime(n: usize) -> bool {
    n >= 2
        && (2..)
            .take_while(|d| d * d <= n)
            .all(|d| !n.is_multiple_of(d))
}

/// Lengths spread evenly in ratio from `longest` down to `longest / 2.5`, each
/// a different prime. Lengths at equal distances would repeat a pattern that
/// is heard as a pitch.
pub(crate) fn line_lengths(longest: usize) -> [usize; LINES] {
    let mut limit = longest + 1;
    std::array::from_fn(|i| {
        let ideal = longest as f64 * 2.5_f64.powf(-(i as f64) / (LINES - 1) as f64);
        let mut m = (ideal.round() as usize).min(limit - 1);
        while m > 2 && !is_prime(m) {
            m -= 1;
        }
        limit = m;
        m
    })
}

/// `g = 10^(-3 m / (Fs T60))`.
pub(crate) fn loop_gain(m: f64, t60: f64) -> f64 {
    10.0_f64.powf(-3.0 * m / (FS * t60))
}

/// Past values of all lines, one write per sample.
struct Ring {
    data: Vec<Lines>,
    mask: usize,
    at: usize,
}

impl Ring {
    fn new(longest: usize) -> Self {
        let len = (longest + 4).next_power_of_two();
        Self {
            data: vec![[0.0; LINES]; len],
            mask: len - 1,
            at: 0,
        }
    }

    #[inline]
    fn push(&mut self, mut x: Lines) {
        // Too quiet to matter, and slow to compute with.
        for v in &mut x {
            *v = if v.abs() < 1.0e-20 { 0.0 } else { *v };
        }
        self.at = (self.at + 1) & self.mask;
        self.data[self.at] = x;
    }

    /// Value of `line` pushed `d` samples before the latest.
    #[inline]
    fn read(&self, line: usize, d: usize) -> f32 {
        self.data[self.at.wrapping_sub(d) & self.mask][line]
    }
}

/// One first-order section per line.
struct Sections {
    b0: Lines,
    b1: Lines,
    a1: Lines,
    z: Lines,
}

impl Sections {
    fn new(section: impl Fn(usize) -> FirstOrder) -> Self {
        let all: [FirstOrder; LINES] = std::array::from_fn(section);
        Self {
            b0: all.map(|f| f.b0 as f32),
            b1: all.map(|f| f.b1 as f32),
            a1: all.map(|f| f.a1 as f32),
            z: [0.0; LINES],
        }
    }

    #[inline]
    fn tick(&mut self, x: &mut Lines) {
        for i in 0..LINES {
            let y = self.b0[i] * x[i] + self.z[i];
            let z = self.b1[i] * x[i] - self.a1[i] * y;
            self.z[i] = if z.abs() < 1.0e-20 { 0.0 } else { z };
            x[i] = y;
        }
    }
}

/// Slow change of the length of some lines, which keeps their resonances from
/// standing still and ringing.
struct Drift {
    /// Every how many lines, and by how many samples either way.
    every: usize,
    depth: f64,
    phase: f64,
    read: [(usize, [f32; 4]); LINES],
    countdown: usize,
}

/// The lengths follow the oscillators at this distance.
const DRIFT_BLOCK: usize = 16;

/// Feedback delay network `v = u[n - m]`, `u = x + H G v`.
pub(crate) struct Fdn {
    ring: Ring,
    m: [usize; LINES],
    low: Sections,
    high: Sections,
    mid: Lines,
    drift: Drift,
    /// Keeps the loudness of the tail independent of its length.
    gain: f32,
}

impl Fdn {
    /// Lines of up to `longest` samples that decay by 60 dB in `t60` seconds
    /// (low, mid, high); every `every`th line drifts by `depth` samples.
    pub(crate) fn new(longest: usize, t60: [f64; 3], (every, depth): (usize, f64)) -> Self {
        let m = line_lengths(longest);
        let g = |i: usize, band: usize| loop_gain(m[i] as f64, t60[band]);
        let mean_square = (0..LINES).map(|i| g(i, 1).powi(2)).sum::<f64>() / LINES as f64;
        Self {
            ring: Ring::new(longest + depth.ceil() as usize + 4),
            low: Sections::new(|i| FirstOrder::shelf(g(i, 0) / g(i, 1), 1.0, cal::SHELF_LOW_HZ)),
            high: Sections::new(|i| FirstOrder::shelf(1.0, g(i, 2) / g(i, 1), cal::SHELF_HIGH_HZ)),
            mid: std::array::from_fn(|i| g(i, 1) as f32),
            drift: Drift {
                every,
                depth,
                phase: 0.0,
                read: [(1, [0.0; 4]); LINES],
                countdown: 0,
            },
            gain: (1.0 - mean_square).sqrt() as f32,
            m,
        }
    }

    fn follow_drift(&mut self) {
        let d = &mut self.drift;
        for i in (0..LINES).step_by(d.every) {
            // Rates from 0.31 to 0.9 Hz without a common period.
            let turns = d.phase * (cal::DRIFT_HZ + cal::DRIFT_HZ_STEP * i as f64);
            let at = self.m[i] as f64 + d.depth * (TAU * (turns + i as f64 / LINES as f64)).sin();
            let whole = at.floor();
            d.read[i] = (whole as usize, lagrange3(at - whole).map(|h| h as f32));
        }
        d.phase += DRIFT_BLOCK as f64 / FS;
        d.countdown = DRIFT_BLOCK;
    }

    /// The lines after `x` went in, with the attenuation blended towards identity:
    /// `G(q) = (1 - q) G + q`. At `q = 1` the filter states are held.
    #[inline]
    pub(crate) fn tick(&mut self, x: &Lines, q: f32) -> Lines {
        let mut v: Lines = std::array::from_fn(|i| self.ring.read(i, self.m[i] - 1));
        // A length that changes loses a little energy, so not while frozen.
        if self.drift.depth > 0.0 && q < 1.0 {
            if self.drift.countdown == 0 {
                self.follow_drift();
            }
            self.drift.countdown -= 1;
            for i in (0..LINES).step_by(self.drift.every) {
                let (d, h) = self.drift.read[i];
                let moved = h[0] * self.ring.read(i, d - 2)
                    + h[1] * self.ring.read(i, d - 1)
                    + h[2] * self.ring.read(i, d)
                    + h[3] * self.ring.read(i, d + 1);
                v[i] = (1.0 - q) * moved + q * v[i];
            }
        }
        let mut u = v;
        if q < 1.0 {
            self.low.tick(&mut u);
            self.high.tick(&mut u);
            for i in 0..LINES {
                u[i] = (1.0 - q) * u[i] * self.mid[i] + q * v[i];
            }
        }
        hadamard(&mut u);
        for (u, x) in u.iter_mut().zip(x) {
            *u += x;
        }
        self.ring.push(u);
        v.map(|v| v * self.gain)
    }

    /// State energy `sum_i sum_{l=1}^{m_i} u_i[n - l]^2`.
    #[cfg(test)]
    pub(crate) fn line_energy(&self) -> f64 {
        (0..LINES)
            .flat_map(|i| (0..self.m[i]).map(move |k| (i, k)))
            .map(|(i, k)| f64::from(self.ring.read(i, k)).powi(2))
            .sum()
    }
}

/// Two outputs from sixteen lines by orthogonal signs, so that they have
/// little in common.
#[inline]
pub(crate) fn listen(v: &Lines) -> [f32; 2] {
    let mut y = [0.0_f32; 2];
    for (i, &v) in v.iter().enumerate() {
        y[0] += if (i / 2) % 2 == 0 { v } else { -v };
        y[1] += if (i / 4) % 2 == 0 { v } else { -v };
    }
    y
}

/// Delays each line by its own length and mixes all of them: every step
/// multiplies the number of echoes by sixteen.
struct Step {
    ring: Ring,
    delay: [usize; LINES],
    sign: Lines,
}

pub(crate) struct Diffuser {
    steps: [Step; 3],
}

impl Diffuser {
    /// Spreads a sample over `seconds`. Each step takes twice as long as the
    /// one before it.
    pub(crate) fn new(seconds: f64) -> Self {
        let mut rng = Rng::new(0x51_7C_C1_B7_27_22_0A_95);
        let mut length = seconds * FS / 7.0;
        Self {
            steps: std::array::from_fn(|_| {
                // One delay in each sixteenth of the range, in random order.
                let mut delay: [usize; LINES] = std::array::from_fn(|i| {
                    ((i as f64 + rng.uniform()) / LINES as f64 * length) as usize + 1
                });
                for i in (1..LINES).rev() {
                    delay.swap(i, (rng.uniform() * (i + 1) as f64) as usize);
                }
                let step = Step {
                    ring: Ring::new(length.ceil() as usize + 1),
                    delay,
                    sign: std::array::from_fn(|_| if rng.uniform() < 0.5 { -1.0 } else { 1.0 }),
                };
                length *= 2.0;
                step
            }),
        }
    }

    #[inline]
    pub(crate) fn tick(&mut self, mut x: Lines) -> Lines {
        for step in &mut self.steps {
            step.ring.push(x);
            x = std::array::from_fn(|i| step.sign[i] * step.ring.read(i, step.delay[i]));
            hadamard(&mut x);
        }
        x
    }
}

/// Even lines take the left input, odd lines the right one.
#[inline]
pub(crate) fn spread(x: [f64; 2]) -> Lines {
    const SHARE: f32 = 0.353_553_4;
    std::array::from_fn(|i| SHARE * x[i % 2] as f32)
}

/// A distinct echo of a common mono delay line.
struct Tap {
    delay: usize,
    filter: FirstOrder,
    gain: [f64; 2],
}

/// Constant-power lateral pan, `p = sin(theta)`.
pub(crate) fn lateral_pan(gain: f64, p: f64) -> [f64; 2] {
    [
        gain * ((1.0 - p) / 2.0).sqrt(),
        gain * ((1.0 + p) / 2.0).sqrt(),
    ]
}

struct Echoes {
    line: Delay,
    taps: Vec<Tap>,
}

impl Echoes {
    fn new(table: &[(f64, f64, f64, f64)]) -> Option<Self> {
        let taps: Vec<Tap> = table
            .iter()
            .map(|&(ms, gain, pan, hz)| Tap {
                delay: (ms / 1000.0 * FS) as usize,
                filter: FirstOrder::lowpass(hz),
                gain: lateral_pan(gain, pan),
            })
            .collect();
        let longest = taps.iter().map(|t| t.delay).max()?;
        Some(Self {
            line: Delay::new(longest),
            taps,
        })
    }

    #[inline]
    fn tick(&mut self, x: f64) -> [f64; 2] {
        self.line.push(x);
        let mut y = [0.0; 2];
        for t in &mut self.taps {
            let v = t.filter.tick(self.line.read(t.delay));
            y[0] += t.gain[0] * v;
            y[1] += t.gain[1] * v;
        }
        y
    }
}

/// What goes into a reverb: no bass, which would only blur, and no more
/// treble than the room returns.
pub(crate) struct Send([[Biquad; 2]; 2]);

impl Send {
    pub(crate) fn new((high_pass, low_pass): (f64, f64)) -> Self {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        Self(
            [[
                Biquad::new(Coeffs::highpass(high_pass, q)),
                Biquad::new(Coeffs::lowpass(low_pass, q)),
            ]; 2],
        )
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: [f64; 2]) -> [f64; 2] {
        let mut x = x;
        for (v, filters) in x.iter_mut().zip(&mut self.0) {
            for f in filters {
                *v = f.tick(*v);
            }
        }
        x
    }
}

/// Gains of the dry and the wet signal for a wet signal `db` below the dry
/// one, which together are as loud as the input.
pub(crate) fn balance(db: f64) -> [f32; 2] {
    let ratio = 10.0_f64.powf(db / 10.0);
    let dry = (1.0 + ratio).sqrt().recip();
    [dry as f32, (dry * ratio.sqrt()) as f32]
}

pub(crate) struct RoomReverb {
    send: Send,
    pre_delay: [Delay; 2],
    pre_delay_len: usize,
    echoes: Option<Echoes>,
    diffuser: Diffuser,
    fdn: Fdn,
    space: Space,
    /// Weights of the first echoes and of the tail.
    early: f32,
    late: f32,
    gains: [f32; 2],
}

impl RoomReverb {
    pub(crate) fn new(space: Space) -> Self {
        let pre_delay_len = (space.pre_delay_ms / 1000.0 * FS) as usize;
        // The parts have nothing in common, so their energies add up.
        let echoes: f64 = space.echoes.iter().map(|e| e.1 * e.1 / 2.0).sum();
        let early = f64::from(space.early);
        let late = (1.0 + early * early + echoes).sqrt().recip();
        Self {
            early: (early * late) as f32,
            late: late as f32,
            send: Send::new(space.send),
            pre_delay: [Delay::new(pre_delay_len), Delay::new(pre_delay_len)],
            pre_delay_len,
            echoes: Echoes::new(space.echoes),
            diffuser: Diffuser::new(space.diffusion_ms / 1000.0),
            fdn: Fdn::new(space.longest, space.t60, space.drift),
            space,
            gains: balance(space.wet_db),
        }
    }

    /// Wet signal only, as loud as the part of the input it is made from.
    #[inline]
    pub(crate) fn wet(&mut self, x: [f64; 2]) -> [f64; 2] {
        self.wet_frozen(x, 0.0)
    }

    /// The same with the network frozen by the amount `q`, see [`Fdn`].
    #[inline]
    pub(crate) fn wet_frozen(&mut self, x: [f64; 2], q: f64) -> [f64; 2] {
        let mut x = self.send.tick(x);
        let echoes = match &mut self.echoes {
            Some(echoes) => echoes.tick(0.5 * (x[0] + x[1])),
            None => [0.0; 2],
        };
        for (v, line) in x.iter_mut().zip(&mut self.pre_delay) {
            *v = (1.0 - q) * line.process(*v, self.pre_delay_len);
        }
        let diffused = self.diffuser.tick(spread(x));
        let tail = listen(&self.fdn.tick(&diffused, q as f32));
        let first = listen(&diffused);
        let (early, late) = (self.early, self.late);
        std::array::from_fn(|c| f64::from(late * (tail[c] + echoes[c] as f32) + early * first[c]))
    }
}

/// `y = g_d x + g_w wet`.
#[inline]
pub(crate) fn mix(f: &mut Frame, wet: [f64; 2], dry_gain: f32, wet_gain: f32) {
    f[0] = dry_gain * f[0] + wet_gain * wet[0] as f32;
    f[1] = dry_gain * f[1] + wet_gain * wet[1] as f32;
}

pub(crate) fn tail_frames(rt60: f64) -> usize {
    ((rt60 * FS) as usize).min(crate::calibration::engine::MAX_TAIL)
}

impl Node for RoomReverb {
    fn process(&mut self, frames: &mut [Frame]) {
        let [dry, wet] = self.gains;
        for f in frames {
            let w = self.wet([f[0] as f64, f[1] as f64]);
            mix(f, w, dry, wet);
        }
    }

    fn tail(&self) -> usize {
        tail_frames(self.space.t60[0] + self.space.diffusion_ms / 1000.0)
    }
}

#[cfg(test)]
mod tests;
