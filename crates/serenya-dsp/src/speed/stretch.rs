//! Changes the speed of music and keeps its pitch: a phase vocoder in three
//! bands. Long frames keep the partials of a chord apart in the low band,
//! short ones keep drums sharp in the high band.
//!
//! Each frame is compared with the input one hop before it, not with the frame
//! before it, so the phase advance of a partial is measured and not estimated.
//! Both channels turn by the same angle, which keeps the stereo image. An
//! attack starts the phases anew, so a drum keeps its shape.
//!
//! Output position `k` corresponds to input position `k * speed`.

use realfft::num_complex::Complex;

use super::{MAX_PUSH, Stretch, Window};
use crate::calibration::speed as cal;
use crate::dsp::stft::{RealFft, Spectrum, hann};
use crate::dsp::{FS, Frame};

/// Frames of one band overlap four times.
const OVERLAP: usize = 4;
/// Sum of the squared Hann windows that cover one sample.
const WINDOW_SUM: f32 = 1.5;
/// Output frames per step: the hop of the longest band.
const STEP: usize = cal::STRETCH_BANDS[0].0 / OVERLAP;
const LONGEST: i64 = cal::STRETCH_BANDS[0].0 as i64;

struct Band {
    n: usize,
    hop: usize,
    fft: RealFft,
    window: Vec<f32>,
    /// First bin of the band and the weights from there on.
    first: usize,
    weights: Vec<f32>,
    /// Bins around the band that are analysed, `0..bins`.
    bins: usize,
    before: [Spectrum; 2],
    now: [Spectrum; 2],
    /// Last output spectrum.
    previous: [Spectrum; 2],
    power: Vec<f32>,
    /// Position of the next frame in hops; the first is one hop early, because
    /// its window reaches past the start.
    frame: i64,
    since_attack: u32,
    overlap: Vec<Frame>,
}

/// Rises from 0 to 1 over a third of an octave around `edge`.
fn rise(hz: f64, edge: f64) -> f64 {
    ((hz / edge).log2() * 3.0 + 0.5).clamp(0.0, 1.0)
}

impl Band {
    fn new((n, low, high): (usize, f64, f64)) -> Self {
        let fft = RealFft::new(n);
        let weight = |k: usize| {
            let hz = k as f64 * FS / n as f64;
            let above = if low > 0.0 { rise(hz, low) } else { 1.0 };
            let below = if high < FS / 2.0 {
                1.0 - rise(hz, high)
            } else {
                1.0
            };
            (above * below) as f32
        };
        let used = |k: &usize| weight(*k) > 0.0;
        let first = (0..fft.bins()).find(used).unwrap_or(0);
        let last = (0..fft.bins()).rev().find(used).unwrap_or(0);
        // A partial at the upper edge has its peak a little outside.
        let bins = (last + 4).min(fft.bins());
        let spectrum = || std::array::from_fn(|_| vec![Complex::default(); fft.bins()]);
        Self {
            n,
            hop: n / OVERLAP,
            window: hann(n),
            first,
            weights: (first..=last).map(weight).collect(),
            bins,
            before: spectrum(),
            now: spectrum(),
            previous: spectrum(),
            power: vec![0.0; bins],
            frame: -1,
            since_attack: u32::MAX,
            overlap: vec![[0.0; 2]; n],
            fft,
        }
    }

    fn centre(&self, frame: i64, speed: f64) -> i64 {
        ((frame * self.hop as i64) as f64 * speed).round() as i64
    }

    /// First input position the frame needs.
    fn start(&self, frame: i64, speed: f64) -> i64 {
        self.centre(frame, speed) - (self.hop + self.n / 2) as i64
    }

    fn analyse(&mut self, input: &Window, centre: i64, before: bool) {
        let segment = input.slice(centre - (self.n / 2) as i64, self.n);
        for c in 0..2 {
            for ((t, x), &w) in self.fft.time().iter_mut().zip(segment).zip(&self.window) {
                *t = x[c] * w;
            }
            let spectrum = if before {
                &mut self.before
            } else {
                &mut self.now
            };
            self.fft.forward(&mut spectrum[c]);
        }
    }

    /// Whether an attack begins at `centre`: the high frequencies of the next
    /// hop are much louder than those just before it.
    fn attack(&self, input: &Window, centre: i64, speed: f64) -> bool {
        let level = |from: i64, len: usize| {
            let x = input.slice(from - 1, len + 1);
            let sum: f32 = x
                .iter()
                .zip(&x[1..])
                .map(|(a, b)| (b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2))
                .sum();
            sum / len as f32
        };
        let ahead = ((self.hop as f64 * speed) as usize).clamp(64, self.n / 2);
        let behind = self.n / 4;
        level(centre, ahead) > cal::STRETCH_ATTACK * level(centre - behind as i64, behind) + 1.0e-9
    }

    /// Turns every partial, its peak and the bins around it, so that it goes
    /// on from the last output frame as it went on in the input.
    fn turn(&mut self) {
        let [left, right] = &mut self.now;
        for ((p, l), r) in self.power.iter_mut().zip(left.iter()).zip(right.iter()) {
            *p = l.norm_sqr() + r.norm_sqr();
        }
        let power = &self.power;
        let at = |k: usize| power.get(k).copied().unwrap_or(0.0);
        let below = |k: usize, d: usize| k.checked_sub(d).map_or(0.0, |j| power[j]);
        let peak = |k: usize| {
            let p = power[k];
            p > below(k, 1) && p > below(k, 2) && p >= at(k + 1) && p >= at(k + 2)
        };
        let next = |from: usize| (from..self.bins).find(|&k| peak(k));
        let mut start = 0;
        let mut current = next(0);
        while let Some(k) = current {
            current = next(k + 1);
            // Regions meet at the quietest bin between two peaks.
            let end = current.map_or(self.bins, |other| {
                let mut quietest = k;
                for j in k..other {
                    if power[j] < power[quietest] {
                        quietest = j;
                    }
                }
                quietest + 1
            });
            let c = usize::from(right[k].norm_sqr() > left[k].norm_sqr());
            let turn = self.previous[c][k] * self.before[c][k].conj();
            let length = turn.norm();
            if length > 1.0e-20 {
                let turn = turn / length;
                for (l, r) in left[start..end].iter_mut().zip(&mut right[start..end]) {
                    *l *= turn;
                    *r *= turn;
                }
            }
            start = end;
        }
    }

    /// Adds the `hop` output frames that the next frame completes to `out`,
    /// when there is something to add yet.
    fn advance(&mut self, input: &Window, speed: f64, out: Option<&mut [Frame]>) {
        let centre = self.centre(self.frame, speed);
        self.analyse(input, centre, false);
        let attack = self.since_attack > 2 && self.attack(input, centre, speed);
        self.since_attack = if attack {
            0
        } else {
            self.since_attack.saturating_add(1)
        };
        if !attack {
            self.analyse(input, centre - self.hop as i64, true);
            self.turn();
        }
        let scale = 1.0 / WINDOW_SUM;
        for c in 0..2 {
            // `before` is free again and holds the band alone.
            let band = &mut self.before[c];
            band.fill(Complex::default());
            for ((o, &x), &w) in band[self.first..]
                .iter_mut()
                .zip(&self.now[c][self.first..])
                .zip(&self.weights)
            {
                *o = x * w;
            }
            self.fft.inverse(band);
            for ((o, &t), &w) in self
                .overlap
                .iter_mut()
                .zip(self.fft.time().iter())
                .zip(&self.window)
            {
                o[c] += t * w * scale;
            }
        }
        std::mem::swap(&mut self.previous, &mut self.now);
        if let Some(out) = out {
            for (o, x) in out.iter_mut().zip(&self.overlap[..self.hop]) {
                o[0] += x[0];
                o[1] += x[1];
            }
        }
        self.overlap.copy_within(self.hop.., 0);
        self.overlap[self.n - self.hop..].fill([0.0; 2]);
        self.frame += 1;
    }
}

pub(crate) struct TimeStretch {
    speed: f64,
    input: Window,
    bands: Vec<Band>,
    /// Output position of the next step.
    position: i64,
    block: Vec<Frame>,
}

impl TimeStretch {
    pub(crate) fn new(speed: f64) -> Self {
        let step = (STEP as f64 * speed).ceil() as usize;
        let longest = LONGEST as usize;
        Self {
            speed,
            input: Window::new(longest + step, 4 * longest + 2 * step + 4 * MAX_PUSH),
            bands: cal::STRETCH_BANDS.map(Band::new).into(),
            position: -(LONGEST / 2) - STEP as i64,
            block: vec![[0.0; 2]; STEP],
        }
    }

    /// Accepts up to `4 * MAX_PUSH` frames.
    pub(crate) fn process(&mut self, input: &[Frame], output: &mut Vec<Frame>) {
        self.input.extend(input);
        let speed = self.speed;
        loop {
            // The step ends half a long frame before its last centre.
            let longest = &self.bands[0];
            if longest.centre(longest.frame, speed) + LONGEST / 2 > self.input.end() {
                break;
            }
            self.block.fill([0.0; 2]);
            for band in &mut self.bands {
                let (hop, half) = (band.hop as i64, (band.n / 2) as i64);
                for (i, part) in self.block.chunks_exact_mut(band.hop).enumerate() {
                    // This part is complete once the frame half a window
                    // after its start is added.
                    let frame = (self.position + i as i64 * hop + half).div_euclid(hop);
                    if frame >= band.frame {
                        band.advance(&self.input, speed, Some(part));
                    }
                }
            }
            let skip = (-self.position).clamp(0, STEP as i64) as usize;
            output.extend_from_slice(&self.block[skip..]);
            self.position += STEP as i64;
            let start = self.bands.iter().map(|b| b.start(b.frame, speed)).min();
            self.input.discard_before(start.unwrap_or(0) - 1);
        }
    }
}

impl Stretch for TimeStretch {
    fn push(&mut self, input: &[Frame], output: &mut Vec<Frame>) {
        self.process(input, output);
    }

    fn rate(&self) -> f64 {
        self.speed
    }
}
