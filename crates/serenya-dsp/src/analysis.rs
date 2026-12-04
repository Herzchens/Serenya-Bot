//! Tempo, downbeat and loudness of a stretch of audio, and the Smart Mix plan
//! derived from two of them.
//!
//! Tempo is the autocorrelation peak of an onset envelope, the downbeat the
//! quarter of the beat grid with the most low-frequency onsets (4/4 assumed),
//! and loudness is ITU-R BS.1770 gated integrated loudness.

use std::collections::VecDeque;

use crate::calibration::smart_mix as cal;
use crate::dsp::FS;
use crate::dsp::biquad::{Biquad, Coeffs};

/// Envelope step: 10 ms.
const HOP: usize = 480;
const HOP_S: f64 = HOP as f64 / FS;
/// Loudness is measured on 100 ms steps, four to a gating block.
const STEP: usize = 4_800;

/// What [`TrackAnalyzer`] found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Analysis {
    pub bpm: f64,
    /// Normalised autocorrelation at the beat period, `0..=1`.
    pub confidence: f64,
    /// A downbeat, in seconds from the first frame pushed. The others follow
    /// every four beats.
    pub downbeat_s: f64,
    /// Integrated loudness in LUFS.
    pub lufs: f64,
}

impl Analysis {
    pub fn beat_s(&self) -> f64 {
        60.0 / self.bpm
    }
}

/// How to mix an incoming track into the one playing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmartPlan {
    /// Playback speed of the incoming track, so that its beats match.
    pub stretch: f64,
    /// Length of the overlap in seconds, a whole number of outgoing beats.
    pub overlap_s: f64,
    /// Linear gain that brings the incoming track to the outgoing loudness.
    pub gain_incoming: f64,
}

/// `None` when either tempo is unsure or they are too far apart; the caller
/// then uses the smooth transition.
pub fn smart_plan(outgoing: &Analysis, incoming: &Analysis) -> Option<SmartPlan> {
    if outgoing.confidence.min(incoming.confidence) < cal::MIN_CONFIDENCE {
        return None;
    }
    // Half and double time count as the same tempo.
    let octaves = (incoming.bpm / outgoing.bpm).log2().round();
    let stretch = octaves.exp2() * outgoing.bpm / incoming.bpm;
    if !stretch.is_finite() || (stretch - 1.0).abs() > cal::MAX_STRETCH {
        return None;
    }
    let loudness = (outgoing.lufs - incoming.lufs).clamp(-cal::MAX_GAIN_DB, cal::MAX_GAIN_DB);
    Some(SmartPlan {
        stretch,
        overlap_s: cal::BEATS * outgoing.beat_s(),
        gain_incoming: 10.0_f64.powf(loudness / 20.0),
    })
}

/// Collects interleaved 48 kHz stereo. Only the latest [`cal::WINDOW_S`]
/// seconds are kept, so it can follow a whole track.
pub struct TrackAnalyzer {
    low: Biquad,
    high: Biquad,
    /// K-weighting, a shelf and a high-pass per channel.
    weighting: [[Biquad; 2]; 2],
    low_energy: f64,
    high_energy: f64,
    previous: [f64; 2],
    filled: usize,
    /// Onset strength per hop: all bands, and the low band alone.
    onsets: VecDeque<(f64, f64)>,
    hops: u64,
    loud_sum: f64,
    loud_filled: usize,
    /// Weighted mean square of both channels per step.
    steps: VecDeque<f64>,
}

impl Default for TrackAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl TrackAnalyzer {
    pub fn new() -> Self {
        // BS.1770-4, coefficients for 48 kHz.
        let shelf = Coeffs {
            b0: 1.535_124_859_586_97,
            b1: -2.691_696_189_406_38,
            b2: 1.198_392_810_852_85,
            a1: -1.690_659_293_182_41,
            a2: 0.732_480_774_215_85,
        };
        let rumble = Coeffs {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: -1.990_047_454_833_98,
            a2: 0.990_072_250_366_21,
        };
        let q = std::f64::consts::FRAC_1_SQRT_2;
        Self {
            low: Biquad::new(Coeffs::lowpass(cal::LOW_BAND_HZ, q)),
            high: Biquad::new(Coeffs::highpass(cal::LOW_BAND_HZ, q)),
            weighting: [[Biquad::new(shelf), Biquad::new(rumble)]; 2],
            low_energy: 0.0,
            high_energy: 0.0,
            previous: [0.0; 2],
            filled: 0,
            onsets: VecDeque::new(),
            hops: 0,
            loud_sum: 0.0,
            loud_filled: 0,
            steps: VecDeque::new(),
        }
    }

    /// Takes whole stereo frames; a trailing odd sample is ignored.
    pub fn push(&mut self, interleaved: &[f32]) {
        for frame in interleaved.as_chunks::<2>().0 {
            let [l, r] = frame.map(|v| if v.is_finite() { f64::from(v) } else { 0.0 });
            let mono = 0.5 * (l + r);
            let low = self.low.tick(mono);
            let high = self.high.tick(mono);
            self.low_energy += low * low;
            self.high_energy += high * high;
            self.filled += 1;
            if self.filled == HOP {
                self.close_hop();
            }
            for (weighting, x) in self.weighting.iter_mut().zip([l, r]) {
                let shelved = weighting[0].tick(x);
                let y = weighting[1].tick(shelved);
                self.loud_sum += y * y;
            }
            self.loud_filled += 1;
            if self.loud_filled == STEP {
                if self.steps.len() == (cal::WINDOW_S * FS) as usize / STEP {
                    self.steps.pop_front();
                }
                self.steps.push_back(self.loud_sum / STEP as f64);
                self.loud_sum = 0.0;
                self.loud_filled = 0;
            }
        }
    }

    fn close_hop(&mut self) {
        let level = |energy: f64| (1.0 + 1_000.0 * energy / HOP as f64).ln();
        let levels = [level(self.low_energy), level(self.high_energy)];
        let low = (levels[0] - self.previous[0]).max(0.0);
        let high = (levels[1] - self.previous[1]).max(0.0);
        if self.onsets.len() == (cal::WINDOW_S / HOP_S) as usize {
            self.onsets.pop_front();
        }
        self.onsets.push_back((low + high, low));
        self.hops += 1;
        self.previous = levels;
        self.low_energy = 0.0;
        self.high_energy = 0.0;
        self.filled = 0;
    }

    /// `None` with too little audio, silence, or no periodicity at all.
    pub fn finish(&self) -> Option<Analysis> {
        let count = self.onsets.len();
        if (count as f64) * HOP_S < cal::MIN_SECONDS {
            return None;
        }
        // Widening each onset lets peaks between two hops be interpolated.
        let raw: Vec<f64> = self.onsets.iter().map(|o| o.0).collect();
        let envelope: Vec<f64> = (0..count)
            .map(|i| {
                let before = raw[i.saturating_sub(1)];
                let after = raw[(i + 1).min(count - 1)];
                0.25 * before + 0.5 * raw[i] + 0.25 * after
            })
            .collect();
        let period = beat_period(&envelope)?;
        let confidence = correlation(&envelope, period.0.round() as usize)
            .max(period.1)
            .clamp(0.0, 1.0);
        let period = period.0;

        // Where the beat grid collects the most onsets.
        let at = |t: f64| {
            let i = t as usize;
            let next = envelope.get(i + 1).copied().unwrap_or(0.0);
            envelope.get(i).copied().unwrap_or(0.0) * (1.0 - t.fract()) + next * t.fract()
        };
        let beats = |from: f64, step: f64| {
            std::iter::successors(Some(from), move |t| Some(t + step))
                .take_while(|t| *t < count as f64)
        };
        let phase = (0..(period * 4.0) as usize)
            .map(|i| i as f64 * 0.25)
            .max_by(|a, b| {
                let sum = |from: &f64| beats(*from, period).map(at).sum::<f64>();
                sum(a).total_cmp(&sum(b))
            })?;
        let low = |t: f64| {
            // The unwidened low band around the beat.
            let i = t.round() as usize;
            (i.saturating_sub(2)..=i + 2)
                .filter_map(|i| self.onsets.get(i))
                .map(|o| o.1)
                .fold(0.0, f64::max)
        };
        let bar = (0..4)
            .map(|k| phase + f64::from(k) * period)
            .max_by(|a, b| {
                let mean = |from: &f64| {
                    let (sum, n) = beats(*from, 4.0 * period)
                        .fold((0.0, 0), |(sum, n), t| (sum + low(t), n + 1));
                    sum / f64::from(n.max(1))
                };
                mean(a).total_cmp(&mean(b))
            })?;
        let window_start = (self.hops - count as u64) as f64;
        Some(Analysis {
            bpm: 60.0 / (period * HOP_S),
            confidence,
            downbeat_s: (window_start + bar) * HOP_S,
            lufs: loudness(&self.steps)?,
        })
    }
}

/// Normalised autocorrelation of the mean-removed envelope at `lag`.
fn correlation(envelope: &[f64], lag: usize) -> f64 {
    let n = envelope.len();
    if lag == 0 || lag >= n {
        return 0.0;
    }
    let mean = envelope.iter().sum::<f64>() / n as f64;
    let variance: f64 = envelope.iter().map(|v| (v - mean).powi(2)).sum();
    if variance <= 1e-12 {
        return 0.0;
    }
    let product: f64 = (0..n - lag)
        .map(|i| (envelope[i] - mean) * (envelope[i + lag] - mean))
        .sum();
    product / variance * n as f64 / (n - lag) as f64
}

/// The autocorrelation maximum near `lag`, between hops by a parabola.
fn peak_near(envelope: &[f64], lag: usize, reach: usize) -> (f64, f64) {
    let (best, value) = (lag.saturating_sub(reach).max(1)..=lag + reach)
        .map(|l| (l, correlation(envelope, l)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or((lag, 0.0));
    let before = correlation(envelope, best.saturating_sub(1));
    let after = correlation(envelope, best + 1);
    let curve = before - 2.0 * value + after;
    let offset = if curve < 0.0 {
        (0.5 * (before - after) / curve).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    (best as f64 + offset, value)
}

/// Beat period in hops and its correlation.
fn beat_period(envelope: &[f64]) -> Option<(f64, f64)> {
    let shortest = (60.0 / cal::MAX_BPM / HOP_S) as usize;
    let longest = (60.0 / cal::MIN_BPM / HOP_S) as usize;
    // Leaning towards moderate tempi decides between a period and its double.
    let weighted = |lag: usize| {
        let octaves = (60.0 / (lag as f64 * HOP_S) / cal::PREFERRED_BPM).log2();
        correlation(envelope, lag) * (-0.5 * octaves * octaves).exp()
    };
    let lag = (shortest..=longest).max_by(|a, b| weighted(*a).total_cmp(&weighted(*b)))?;
    let (mut period, value) = peak_near(envelope, lag, 1);
    if value <= 0.0 {
        return None;
    }
    // Peaks several beats apart measure the period more finely.
    for beats in [2.0, 4.0, 8.0] {
        let far = (period * beats).round() as usize;
        if far * 2 > envelope.len() {
            break;
        }
        period = peak_near(envelope, far, 2).0 / beats;
    }
    Some((period, value))
}

fn loudness(steps: &VecDeque<f64>) -> Option<f64> {
    let lufs = |power: f64| -0.691 + 10.0 * power.log10();
    let blocks: Vec<f64> = (3..steps.len())
        .map(|end| (end - 3..=end).map(|i| steps[i]).sum::<f64>() / 4.0)
        .filter(|&p| lufs(p) > -70.0)
        .collect();
    let mean = |b: &[f64]| b.iter().sum::<f64>() / b.len() as f64;
    if blocks.is_empty() {
        return None;
    }
    let gate = lufs(mean(&blocks)) - 10.0;
    let kept: Vec<f64> = blocks.into_iter().filter(|&p| lufs(p) > gate).collect();
    (!kept.is_empty()).then(|| lufs(mean(&kept)))
}
