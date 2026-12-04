//! Shared reverb engine: FDN-16, image-source early reflections, diffusion.

pub(crate) mod plate;
pub(crate) mod special;
pub(crate) mod spring;

use crate::calibration::reverb as cal;
use crate::dsp::biquad::{Biquad, Coeffs, FirstOrder};
use crate::dsp::delay::{AllPass, Delay};
use crate::dsp::{FS, Frame, Lfo};
use crate::nodes::Node;

pub(crate) const LINES: usize = 16;

/// Normalised Hadamard `H16 / 4` by the fast Walsh-Hadamard transform.
pub(crate) fn hadamard(v: &mut [f64; LINES]) {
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

/// Nearest prime; the smaller one wins a tie.
pub(crate) fn nearest_prime(n: usize) -> usize {
    (0..)
        .find_map(|d| {
            if n > d && is_prime(n - d) {
                Some(n - d)
            } else if is_prime(n + d) {
                Some(n + d)
            } else {
                None
            }
        })
        .unwrap_or(2)
}

/// `m_i = P(round(k m_i0))`.
pub(crate) fn scaled_delays(k: f64) -> [usize; LINES] {
    cal::BASE_DELAYS.map(|m| nearest_prime((k * m as f64).round() as usize))
}

/// `g = 10^(-3 m / (Fs T60))`.
pub(crate) fn loop_gain(m: f64, t60: f64) -> f64 {
    10.0_f64.powf(-3.0 * m / (FS * t60))
}

struct Line {
    delay: Delay,
    m: usize,
    low: FirstOrder,
    high: FirstOrder,
    mid: f64,
    /// `r^m` of the exponential window, 1 otherwise.
    window: f64,
}

/// Feedback delay network `v = u[n - m]`, `u = B x + A G v`, `y = C v`.
pub(crate) struct Fdn {
    lines: Vec<Line>,
    modulation: Vec<(Lfo, f64)>,
    output_gain: f64,
}

impl Fdn {
    pub(crate) fn new(scale: f64, t60: [f64; 3]) -> Self {
        Self::windowed(scale, t60, 1.0)
    }

    /// `H(z / r)`: every delay of length `d` is scaled by `r^d` and every
    /// filter coefficient `i` by `r^i`.
    pub(crate) fn windowed(scale: f64, t60: [f64; 3], r: f64) -> Self {
        let [t_low, t_mid, t_high] = t60;
        let mut mean_square = 0.0;
        let lines = scaled_delays(scale)
            .iter()
            .map(|&m| {
                let (gl, gm, gh) = (
                    loop_gain(m as f64, t_low),
                    loop_gain(m as f64, t_mid),
                    loop_gain(m as f64, t_high),
                );
                mean_square += gm * gm / LINES as f64;
                Line {
                    delay: Delay::new(m + 32),
                    m,
                    low: FirstOrder::shelf(gl / gm, 1.0, cal::SHELF_LOW_HZ).windowed(r),
                    high: FirstOrder::shelf(1.0, gh / gm, cal::SHELF_HIGH_HZ).windowed(r),
                    mid: gm,
                    window: r.powi(m as i32),
                }
            })
            .collect();
        Self {
            lines,
            modulation: Vec::new(),
            // Part of C: keeps the tail loudness independent of RT60.
            output_gain: (1.0 - mean_square).sqrt(),
        }
    }

    /// RV11 delay modulation.
    pub(crate) fn modulated(mut self) -> Self {
        self.modulation = (0..LINES)
            .map(|i| {
                let depth = cal::MOD_DEPTH_S.0 + cal::MOD_DEPTH_S.1 * i as f64;
                let hz = cal::MOD_RATE_HZ.0 + cal::MOD_RATE_HZ.1 * i as f64;
                (Lfo::new(hz, i as f64 / LINES as f64), FS * depth)
            })
            .collect();
        self
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: [f64; 2]) -> [f64; 2] {
        self.tick_frozen(x, 0.0)
    }

    /// One sample with the attenuation blended towards identity:
    /// `G(q) = (1 - q) G + q`. At `q = 1` the filter states are held.
    #[inline]
    pub(crate) fn tick_frozen(&mut self, x: [f64; 2], q: f64) -> [f64; 2] {
        let mut v = [0.0; LINES];
        if self.modulation.is_empty() {
            for (v, line) in v.iter_mut().zip(&self.lines) {
                *v = line.window * line.delay.read(line.m - 1);
            }
        } else {
            for ((v, line), (lfo, depth)) in v.iter_mut().zip(&self.lines).zip(&mut self.modulation)
            {
                let d = line.m as f64 + *depth * lfo.sin();
                *v = line.delay.read_frac(d - 1.0);
            }
        }
        let mut y = [0.0; 2];
        for (i, &v) in v.iter().enumerate() {
            y[0] += if (i / 2) % 2 == 0 { v } else { -v };
            y[1] += if (i / 4) % 2 == 0 { v } else { -v };
        }
        let mut feedback = [0.0; LINES];
        for ((f, line), &v) in feedback.iter_mut().zip(&mut self.lines).zip(&v) {
            *f = if q >= 1.0 {
                v
            } else {
                let g = line.high.tick(line.low.tick(v)) * line.mid;
                (1.0 - q) * g + q * v
            };
        }
        hadamard(&mut feedback);
        // B: even lines take the left input, odd lines the right one.
        const B: f64 = 0.353_553_390_593_273_8;
        for (i, (line, &f)) in self.lines.iter_mut().zip(&feedback).enumerate() {
            line.delay.push(B * x[i % 2] + f);
        }
        let c = 0.25 * self.output_gain;
        [y[0] * c, y[1] * c]
    }

    /// State energy `sum_i sum_{l=1}^{m_i} u_i[n - l]^2`.
    #[cfg(test)]
    pub(crate) fn line_energy(&self) -> f64 {
        self.lines
            .iter()
            .map(|l| (0..l.m).map(|k| l.delay.read(k).powi(2)).sum::<f64>())
            .sum()
    }

    /// Energy including the attenuation filter states.
    #[cfg(test)]
    pub(crate) fn total_energy(&self) -> f64 {
        self.line_energy()
            + self
                .lines
                .iter()
                .map(|l| l.low.state().powi(2) + l.high.state().powi(2))
                .sum::<f64>()
    }
}

/// One early reflection of a common mono delay line.
pub(crate) struct Tap {
    delay: usize,
    filter: FirstOrder,
    allpass: Option<AllPass>,
    gain: [f64; 2],
}

/// Constant-power lateral pan, `p = sin(theta)`.
pub(crate) fn lateral_pan(gain: f64, p: f64) -> [f64; 2] {
    [
        gain * ((1.0 - p) / 2.0).sqrt(),
        gain * ((1.0 + p) / 2.0).sqrt(),
    ]
}

/// An image source: relative delay, gains at low/high frequency and `sin theta`.
#[derive(Debug)]
pub(crate) struct Image {
    pub delay_s: f64,
    pub low: f64,
    pub high: f64,
    pub pan: f64,
}

const SOUND_SPEED: f64 = 343.0;

pub(crate) fn image_sources(room: &cal::Room) -> Vec<Image> {
    let distance = |a: [f64; 3]| {
        (0..3)
            .map(|x| (a[x] - room.listener[x]).powi(2))
            .sum::<f64>()
            .sqrt()
    };
    let d0 = distance(room.source);
    let order = room.order as i32;
    let beta = [room.absorption.0, room.absorption.1].map(|a| (1.0 - a).sqrt());
    let mut images = Vec::new();
    for nx in -order..=order {
        for ny in -order..=order {
            for nz in -order..=order {
                for p in 0..8 {
                    let n = [nx, ny, nz];
                    let p = [p & 1, (p >> 1) & 1, (p >> 2) & 1];
                    let bounces: i32 = (0..3).map(|x| (n[x] - p[x]).abs() + n[x].abs()).sum();
                    if bounces == 0 || bounces > order {
                        continue;
                    }
                    let position: [f64; 3] = std::array::from_fn(|x| {
                        let sign = if p[x] == 0 { 1.0 } else { -1.0 };
                        2.0 * n[x] as f64 * room.size[x] + sign * room.source[x]
                    });
                    let d = distance(position);
                    let gain =
                        |beta: f64, air: f64| d0 / d * (-air * (d - d0)).exp() * beta.powi(bounces);
                    let dx = position[0] - room.listener[0];
                    let dy = position[1] - room.listener[1];
                    images.push(Image {
                        delay_s: (d - d0) / SOUND_SPEED,
                        low: gain(beta[0], cal::AIR_LOW),
                        high: gain(beta[1], cal::AIR_HIGH),
                        pan: dx.atan2(dy).sin(),
                    });
                }
            }
        }
    }
    images
}

fn samples(seconds: f64) -> usize {
    ((seconds * FS).round() as usize).max(1)
}

fn room_taps(room: &cal::Room) -> Vec<Tap> {
    image_sources(room)
        .iter()
        .map(|image| Tap {
            delay: samples(image.delay_s),
            filter: FirstOrder::shelf(1.0, image.high / image.low, cal::REFLECTION_SHELF_HZ),
            allpass: None,
            gain: lateral_pan(image.low, image.pan),
        })
        .collect()
}

/// RV03: `g_j F_j z^-d_j` with `|F_j| = exp(-alpha(f) c tau_j)`.
fn arena_taps() -> Vec<Tap> {
    cal::ARENA_REFLECTIONS
        .iter()
        .map(|&(ms, gain, pan)| {
            let path = SOUND_SPEED * ms / 1000.0;
            Tap {
                delay: samples(ms / 1000.0),
                filter: FirstOrder::shelf(
                    (-cal::AIR_LOW * path).exp(),
                    (-cal::AIR_HIGH * path).exp(),
                    cal::REFLECTION_SHELF_HZ,
                ),
                allpass: None,
                gain: lateral_pan(gain, pan),
            }
        })
        .collect()
}

/// RV04 cut-off: `max(1200, 6500 exp(-tau / 0.14))`.
pub(crate) fn cave_cutoff(tau_s: f64) -> f64 {
    (6500.0 * (-tau_s / 0.14).exp()).max(1200.0)
}

fn cave_taps() -> Vec<Tap> {
    cal::CAVE_REFLECTIONS
        .iter()
        .map(|&(ms, gain, pan, d)| Tap {
            delay: samples(ms / 1000.0),
            filter: FirstOrder::lowpass(cave_cutoff(ms / 1000.0)),
            allpass: Some(AllPass::new(d, cal::CAVE_ALLPASS)),
            gain: lateral_pan(gain, pan),
        })
        .collect()
}

/// Reflections of one preset with their delay line, energy normalised.
pub(crate) struct EarlyReflections {
    line: Delay,
    taps: Vec<Tap>,
}

impl EarlyReflections {
    fn new(mut taps: Vec<Tap>) -> Self {
        let energy: f64 = taps
            .iter()
            .map(|t| t.gain[0].powi(2) + t.gain[1].powi(2))
            .sum::<f64>()
            / 2.0;
        let scale = 1.0 / energy.sqrt().max(1.0e-9);
        for t in &mut taps {
            t.gain = t.gain.map(|g| g * scale);
        }
        let longest = taps.iter().map(|t| t.delay).max().unwrap_or(1);
        Self {
            line: Delay::new(longest),
            taps,
        }
    }

    #[inline]
    fn tick(&mut self, x: f64) -> [f64; 2] {
        self.line.push(x);
        let mut y = [0.0; 2];
        for t in &mut self.taps {
            let mut v = t.filter.tick(self.line.read(t.delay));
            if let Some(ap) = &mut t.allpass {
                v = ap.tick(v);
            }
            y[0] += t.gain[0] * v;
            y[1] += t.gain[1] * v;
        }
        y
    }
}

/// `count` series all-passes `(z^-d - a) / (1 - a z^-d)`.
#[derive(Clone)]
pub(crate) struct Diffuser {
    stages: Vec<AllPass>,
}

impl Diffuser {
    /// `offset` decorrelates the two channels; `r` applies `H(z / r)`.
    pub(crate) fn new(count: usize, offset: usize, r: f64) -> Self {
        Self {
            stages: cal::DIFFUSION_DELAYS[..count]
                .iter()
                .map(|&d| AllPass::new(d + offset, cal::DIFFUSION_COEFFICIENT).windowed(r))
                .collect(),
        }
    }

    #[inline]
    pub(crate) fn tick(&mut self, mut x: f64) -> f64 {
        for s in &mut self.stages {
            x = s.tick(x);
        }
        x
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Room,
    Arena,
    Cave,
    Modulated,
}

/// Early reflections plus diffused FDN tail.
pub(crate) struct RoomReverb {
    band: [Vec<Biquad>; 2],
    early: Option<EarlyReflections>,
    pre_delay: [Delay; 2],
    pre_delay_len: usize,
    diffusers: [Diffuser; 2],
    fdn: Fdn,
    preset: cal::Preset,
}

impl RoomReverb {
    pub(crate) fn new(preset: cal::Preset, kind: Kind) -> Self {
        let taps = match kind {
            Kind::Room => preset.room.as_ref().map(room_taps),
            Kind::Arena => Some(arena_taps()),
            Kind::Cave => Some(cave_taps()),
            Kind::Modulated => None,
        };
        let mut band = Vec::new();
        let (high_pass, low_pass) = preset.input_band;
        if high_pass > 0.0 {
            band.push(Biquad::new(Coeffs::highpass(high_pass, 0.707)));
        }
        if low_pass > 0.0 {
            band.push(Biquad::new(Coeffs::lowpass(low_pass, 0.707)));
        }
        let fdn = Fdn::new(preset.scale, preset.t60);
        let fdn = if kind == Kind::Modulated {
            fdn.modulated()
        } else {
            fdn
        };
        let pre_delay_len = (preset.pre_delay_ms / 1000.0 * FS) as usize;
        Self {
            band: [band.clone(), band],
            early: taps.map(EarlyReflections::new),
            pre_delay: [Delay::new(pre_delay_len), Delay::new(pre_delay_len)],
            pre_delay_len,
            diffusers: [
                Diffuser::new(preset.diffusers, 0, 1.0),
                Diffuser::new(preset.diffusers, 23, 1.0),
            ],
            fdn,
            preset,
        }
    }

    /// Wet signal only: `early ER + late FDN`.
    #[inline]
    pub(crate) fn wet(&mut self, x: [f64; 2]) -> [f64; 2] {
        let mut x = x;
        for (v, filters) in x.iter_mut().zip(&mut self.band) {
            for f in filters {
                *v = f.tick(*v);
            }
        }
        let early = match &mut self.early {
            Some(er) => er.tick(0.5 * (x[0] + x[1])),
            None => [0.0; 2],
        };
        let mut late_in = x;
        for (v, line) in late_in.iter_mut().zip(&mut self.pre_delay) {
            *v = line.process(*v, self.pre_delay_len);
        }
        let diffused = [
            self.diffusers[0].tick(late_in[0]),
            self.diffusers[1].tick(late_in[1]),
        ];
        let late = self.fdn.tick(diffused);
        let (e, l) = (self.preset.early as f64, self.preset.late as f64);
        [e * early[0] + l * late[0], e * early[1] + l * late[1]]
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
        for f in frames {
            let wet = self.wet([f[0] as f64, f[1] as f64]);
            mix(f, wet, self.preset.dry, self.preset.wet);
        }
    }

    fn tail(&self) -> usize {
        tail_frames(self.preset.t60[0])
    }
}

#[cfg(test)]
mod tests;
