//! Tempo, bars and loudness of a stretch of audio, and the Smart Mix plan
//! derived from two of them.
//!
//! Tempo is where the autocorrelation of an onset envelope is high at one, two,
//! four and eight beats: a dotted rhythm repeats after three quarters of a beat
//! too, but not after eight of those. Bars (4/4 assumed) start where the bass
//! enters, the snare does not, and the sound changes. Loudness is ITU-R BS.1770
//! gated integrated loudness.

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
    /// How well the audio repeats after one, two, four and eight beats,
    /// `0..=1`.
    pub confidence: f64,
    /// The likeliest downbeat, in seconds from the first frame pushed. The
    /// others follow every four beats.
    pub downbeat_s: f64,
    /// The beats of the bar, from that downbeat on.
    pub bar: Bar,
    /// Integrated loudness in LUFS.
    pub lufs: f64,
}

/// What the four beats of a bar have in common, each value relative to the mean
/// of the four.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bar {
    /// Bass onsets, mostly the kick drum.
    pub low: [f64; 4],
    /// Onsets above the bass, mostly the snare drum.
    pub high: [f64; 4],
    /// How much the sound changes there.
    pub change: [f64; 4],
}

impl Bar {
    /// How much speaks for beat `k` as the first one.
    fn downbeat(&self, k: usize) -> f64 {
        let snare = |k: usize| self.high[k % 4];
        self.low[k]
            + cal::BACKBEAT * (snare(k + 1) + snare(k + 3) - snare(k) - snare(k + 2))
            + cal::CHANGE * self.change[k]
    }

    /// How well the drums of `other` fall together with these when its beat
    /// `theirs` is played on beat `ours`.
    fn fits(&self, ours: usize, other: &Self, theirs: usize) -> f64 {
        (0..4)
            .map(|k| ((ours + k) % 4, (theirs + k) % 4))
            .map(|(a, b)| self.low[a] * other.low[b] + self.high[a] * other.high[b])
            .sum()
    }

    fn from(self, first: usize) -> Self {
        let turned = |v: [f64; 4]| std::array::from_fn(|k| v[(first + k) % 4]);
        Self {
            low: turned(self.low),
            high: turned(self.high),
            change: turned(self.change),
        }
    }
}

/// The index with the highest value, the first of equals.
fn best<T: Copy>(items: impl Iterator<Item = T>, value: impl Fn(T) -> f64) -> Option<T> {
    items
        .map(|item| (item, value(item)))
        .reduce(|a, b| if b.1 > a.1 { b } else { a })
        .map(|(item, _)| item)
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
    /// The beats of the bar, counted from each `downbeat_s`, that start the
    /// overlap together.
    pub outgoing_beat: usize,
    pub incoming_beat: usize,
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
    // Which beat is the first of a bar is less sure than the drums heard on it,
    // so both tracks are lined up at once. At half or double tempo the beats of
    // the two bars do not correspond.
    let (outgoing_beat, incoming_beat) = if octaves == 0.0 {
        let (ours, theirs) = (&outgoing.bar, &incoming.bar);
        best((0..16).map(|k| (k / 4, k % 4)), |(a, b)| {
            ours.downbeat(a) + theirs.downbeat(b) + cal::DRUMS * ours.fits(a, theirs, b)
        })
        .unwrap_or_default()
    } else {
        (0, 0)
    };
    let loudness = (outgoing.lufs - incoming.lufs).clamp(-cal::MAX_GAIN_DB, cal::MAX_GAIN_DB);
    Some(SmartPlan {
        stretch,
        overlap_s: cal::BEATS * outgoing.beat_s(),
        outgoing_beat,
        incoming_beat,
        gain_incoming: 10.0_f64.powf(loudness / 20.0),
    })
}

/// Collects interleaved 48 kHz stereo. Only the latest [`cal::BARS_S`]
/// seconds are kept, so it can follow a whole track.
pub struct TrackAnalyzer {
    low: Biquad,
    high: Biquad,
    /// K-weighting, a shelf and a high-pass per channel.
    weighting: [[Biquad; 2]; 2],
    low_energy: f64,
    high_energy: f64,
    filled: usize,
    /// Logarithmic level per hop, below and above the band edge.
    levels: VecDeque<[f32; 2]>,
    /// The first frame pushed is the first of the track.
    from_start: bool,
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
            filled: 0,
            levels: VecDeque::new(),
            from_start: false,
            hops: 0,
            loud_sum: 0.0,
            loud_filled: 0,
            steps: VecDeque::new(),
        }
    }

    /// For audio from the very start of a track. Most tracks start on a
    /// downbeat, which counts as a change of the sound like any other.
    pub fn from_start() -> Self {
        Self {
            from_start: true,
            ..Self::new()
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
                if self.steps.len() == (cal::TEMPO_S * FS) as usize / STEP {
                    self.steps.pop_front();
                }
                self.steps.push_back(self.loud_sum / STEP as f64);
                self.loud_sum = 0.0;
                self.loud_filled = 0;
            }
        }
    }

    fn close_hop(&mut self) {
        let level = |energy: f64| (1.0 + 1_000.0 * energy / HOP as f64).ln() as f32;
        if self.levels.len() == hops(cal::BARS_S) {
            self.levels.pop_front();
        }
        self.levels
            .push_back([level(self.low_energy), level(self.high_energy)]);
        self.hops += 1;
        self.low_energy = 0.0;
        self.high_energy = 0.0;
        self.filled = 0;
    }

    /// `None` with too little audio, silence, or no periodicity at all.
    pub fn finish(&self) -> Option<Analysis> {
        let count = self.levels.len();
        if count < hops(cal::MIN_SECONDS) {
            return None;
        }
        let bands: [Band; 2] =
            std::array::from_fn(|b| Band::new(self.levels.iter().map(|level| f64::from(level[b]))));
        let raw: Vec<f64> = (0..count)
            .map(|i| bands[0].onsets[i] + bands[1].onsets[i])
            .collect();
        // Widening each onset lets peaks between two hops be interpolated.
        let envelope: Vec<f64> = (0..count)
            .map(|i| {
                let before = raw[i.saturating_sub(1)];
                let after = raw[(i + 1).min(count - 1)];
                0.25 * before + 0.5 * raw[i] + 0.25 * after
            })
            .collect();

        // Players drift, so the beat is taken from the end that is mixed: the
        // latest audio of a track that plays, the first of one that starts.
        let near = count.min(hops(cal::TEMPO_S));
        let from = if self.from_start { 0 } else { count - near };
        let recent = &envelope[from..from + near];
        let (period, confidence) = beat_period(recent)?;
        let phase = best((0..(period * 4.0) as usize).map(|i| i as f64 * 0.25), |f| {
            grid(f, period, near).map(|t| at(recent, t)).sum()
        })?;
        let first = (from as f64 + phase).rem_euclid(period);
        let bar = self.bar(&bands, first, period);
        let downbeat = best(0..4, |k| bar.downbeat(k))?;

        // The one nearest to the audio the beat was taken from.
        let mut downbeat_hop = first + downbeat as f64 * period;
        if !self.from_start {
            let bars = (count as f64 - 1.0 - downbeat_hop) / (4.0 * period);
            downbeat_hop += bars.floor().max(0.0) * 4.0 * period;
        }
        let window_start = (self.hops - count as u64) as f64;
        Some(Analysis {
            bpm: 60.0 / (period * HOP_S),
            confidence,
            downbeat_s: (window_start + downbeat_hop) * HOP_S,
            bar: bar.from(downbeat),
            lufs: loudness(&self.steps)?,
        })
    }

    /// The beats of the grid from `first` on, one in four together.
    fn bar(&self, bands: &[Band; 2], first: f64, period: f64) -> Bar {
        let count = bands[0].onsets.len();
        let mut bar = Bar::default();
        let mut beats = [0_u32; 4];
        let mut changes = [0_u32; 4];
        for (k, t) in (0..4).cycle().zip(grid(first, period, count)) {
            bar.low[k] += bands[0].onset_near(t);
            bar.high[k] += bands[1].onset_near(t);
            beats[k] += 1;
            // Half a bar on either side; silence before the start of a track.
            let before = self.from_start || t >= 2.0 * period;
            if before && t + 2.0 * period < count as f64 {
                let change = bands.iter().map(|b| b.change(t, 2.0 * period).powi(2));
                bar.change[k] += change.sum::<f64>().sqrt();
                changes[k] += 1;
            }
        }
        let relative = |values: &mut [f64; 4], counts: &[u32; 4]| {
            for (value, count) in values.iter_mut().zip(counts) {
                *value /= f64::from((*count).max(1));
            }
            let mean = values.iter().sum::<f64>() / 4.0;
            for value in values {
                *value = if mean > 0.0 { *value / mean - 1.0 } else { 0.0 };
            }
        };
        relative(&mut bar.low, &beats);
        relative(&mut bar.high, &beats);
        relative(&mut bar.change, &changes);
        bar
    }
}

const fn hops(seconds: f64) -> usize {
    (seconds / HOP_S) as usize
}

/// The level of one frequency band per hop.
struct Band {
    /// How much it rises.
    onsets: Vec<f64>,
    /// Sums of the level up to each hop.
    sums: Vec<f64>,
}

impl Band {
    fn new(levels: impl ExactSizeIterator<Item = f64>) -> Self {
        let mut onsets = Vec::with_capacity(levels.len());
        let mut sums = Vec::with_capacity(levels.len() + 1);
        let (mut sum, mut previous) = (0.0, None);
        sums.push(sum);
        for level in levels {
            onsets.push((level - previous.unwrap_or(level)).max(0.0));
            previous = Some(level);
            sum += level;
            sums.push(sum);
        }
        Self { onsets, sums }
    }

    /// The strongest onset within 20 ms.
    fn onset_near(&self, t: f64) -> f64 {
        let i = t.round() as usize;
        let last = (i + 3).min(self.onsets.len());
        self.onsets[i.saturating_sub(2).min(last)..last]
            .iter()
            .fold(0.0, |a, b| a.max(*b))
    }

    /// Mean level of `width` hops after `t` less that of those before it.
    fn change(&self, t: f64, width: f64) -> f64 {
        let hop = |t: f64| (t.max(0.0).round() as usize).min(self.sums.len() - 1);
        let mean = |a: usize, b: usize| (self.sums[b] - self.sums[a]) / (b - a).max(1) as f64;
        mean(hop(t), hop(t + width)) - mean(hop(t - width), hop(t))
    }
}

/// `values` between two whole positions.
fn at(values: &[f64], t: f64) -> f64 {
    let i = t as usize;
    let value = |i: usize| values.get(i).copied().unwrap_or(0.0);
    value(i) * (1.0 - t.fract()) + value(i + 1) * t.fract()
}

/// Every `step` from `from` to before `count`.
fn grid(from: f64, step: f64, count: usize) -> impl Iterator<Item = f64> {
    std::iter::successors(Some(from), move |t| Some(t + step))
        .take_while(move |t| *t < count as f64)
}

/// Normalised autocorrelation of the mean-removed envelope at every lag below
/// `lags`; `None` without variation.
fn correlations(envelope: &[f64], lags: usize) -> Option<Vec<f64>> {
    let n = envelope.len();
    let mean = envelope.iter().sum::<f64>() / n as f64;
    let centred: Vec<f64> = envelope.iter().map(|v| v - mean).collect();
    let product = |lag: usize| -> f64 {
        centred
            .iter()
            .zip(&centred[lag..])
            .map(|(a, b)| a * b)
            .sum()
    };
    let variance = product(0);
    (variance > 1e-12).then(|| {
        (0..lags.min(n))
            .map(|lag| product(lag) / variance * n as f64 / (n - lag) as f64)
            .collect()
    })
}

/// The autocorrelation maximum near `lag`, between hops by a parabola.
fn peak_near(correlation: &[f64], lag: usize, reach: usize) -> f64 {
    let value = |lag: usize| correlation.get(lag).copied().unwrap_or(0.0);
    let lags = lag.saturating_sub(reach).max(1)..=lag + reach;
    let peak = best(lags, value).unwrap_or(lag);
    let (before, after) = (value(peak.saturating_sub(1)), value(peak + 1));
    let curve = before - 2.0 * value(peak) + after;
    let offset = if curve < 0.0 {
        (0.5 * (before - after) / curve).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    peak as f64 + offset
}

/// Beat period in hops and how well the audio repeats after it.
fn beat_period(envelope: &[f64]) -> Option<(f64, f64)> {
    let shortest = 60.0 / cal::MAX_BPM / HOP_S;
    let longest = 60.0 / cal::MIN_BPM / HOP_S;
    // Room for the longest period eight times and the search around it.
    let correlation = correlations(envelope, (8.0 * longest) as usize + 4)?;
    let repeats = |period: f64| {
        let far = [1.0, 2.0, 4.0, 8.0].map(|beats| period * beats);
        let heard = || far.iter().filter(|lag| *lag * 1.5 < envelope.len() as f64);
        heard().map(|lag| at(&correlation, *lag)).sum::<f64>() / heard().count().max(1) as f64
    };
    // Leaning towards moderate tempi decides between a period and its double.
    let weighted = |period: f64| {
        let octaves = (60.0 / (period * HOP_S) / cal::PREFERRED_BPM).log2();
        repeats(period) * (-0.5 * octaves * octaves).exp()
    };
    let steps = ((longest - shortest) * 4.0) as usize;
    let coarse = best((0..=steps).map(|i| shortest + i as f64 * 0.25), weighted)?;
    let confidence = repeats(coarse);
    if confidence <= 0.0 {
        return None;
    }
    // Peaks several beats apart measure the period more finely.
    let mut period = peak_near(&correlation, coarse.round() as usize, 1);
    for beats in [2.0, 4.0, 8.0] {
        let far = (period * beats).round() as usize;
        if far * 2 > envelope.len() {
            break;
        }
        period = peak_near(&correlation, far, 2) / beats;
    }
    Some((period, confidence.min(1.0)))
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
