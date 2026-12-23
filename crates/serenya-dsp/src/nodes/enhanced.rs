//! Bass boost, EN01 treble boost, EN02 vocal boost and EN03 clarity.

use std::f64::consts::FRAC_1_SQRT_2;

use super::Node;
use crate::calibration::enhanced as cal;
use crate::dsp::biquad::{Biquad, Coeffs};
use crate::dsp::stft::{Spectrum, Stft};
use crate::dsp::{FS, Frame, db_to_gain, flush, hop_smoothing, smoothing};

const EPS: f64 = 1.0e-12;

/// The same biquad cascade on both channels.
#[derive(Clone)]
pub(crate) struct StereoCascade {
    left: Vec<Biquad>,
    right: Vec<Biquad>,
}

impl StereoCascade {
    pub(crate) fn new(coeffs: &[Coeffs]) -> Self {
        let chain: Vec<Biquad> = coeffs.iter().map(|&c| Biquad::new(c)).collect();
        Self {
            left: chain.clone(),
            right: chain,
        }
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: [f64; 2]) -> [f64; 2] {
        let [mut l, mut r] = x;
        for f in &mut self.left {
            l = f.tick(l);
        }
        for f in &mut self.right {
            r = f.tick(r);
        }
        [l, r]
    }
}

/// Low shelf with a cut above it and headroom trim.
pub(crate) struct BassBoost {
    eq: StereoCascade,
    trim: f64,
}

impl BassBoost {
    pub(crate) fn new() -> Self {
        Self {
            eq: StereoCascade::new(&[
                Coeffs::highpass(cal::BASS_RUMBLE_HZ, FRAC_1_SQRT_2),
                Coeffs::low_shelf(cal::BASS_HZ, cal::BASS_DB, cal::BASS_SLOPE),
                Coeffs::peaking(cal::BASS_MUD.0, cal::BASS_MUD.1, cal::BASS_MUD.2),
            ]),
            trim: db_to_gain(cal::BASS_TRIM_DB),
        }
    }
}

impl Node for BassBoost {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            let y = self.eq.tick([f[0] as f64, f[1] as f64]);
            *f = [(y[0] * self.trim) as f32, (y[1] * self.trim) as f32];
        }
    }

    fn tail(&self) -> usize {
        4800
    }
}

pub(crate) fn treble_static_coeffs() -> [Coeffs; 3] {
    let (f1, g1, s1) = cal::TREBLE_SHELF_1;
    let (f2, g2, q2) = cal::TREBLE_PEAK;
    let (f3, g3, s3) = cal::TREBLE_SHELF_2;
    [
        Coeffs::high_shelf(f1, g1, s1),
        Coeffs::peaking(f2, g2, q2),
        Coeffs::high_shelf(f3, g3, s3),
    ]
}

/// De-esser target gain in dB from the band and full-band energies.
pub(crate) fn deess_gain_db(e_band: f64, e_full: f64) -> f64 {
    let ratio = 10.0 * ((e_band + EPS) / (e_full + EPS)).log10();
    -(cal::DEESS_MAX_DB.min(cal::DEESS_RATIO * (ratio + cal::DEESS_OFFSET_DB).max(0.0)))
}

/// EN01.
pub(crate) struct TrebleBoost {
    eq: StereoCascade,
    band: [Biquad; 2],
    dynamic: [Biquad; 2],
    e_band: f64,
    e_full: f64,
    gain_db: f64,
    energy_a: f64,
    attack_a: f64,
    release_a: f64,
    counter: usize,
}

impl TrebleBoost {
    pub(crate) fn new() -> Self {
        let band = Biquad::new(Coeffs::bandpass_edges(cal::DEESS_BAND.0, cal::DEESS_BAND.1));
        let dynamic = Biquad::new(Coeffs::peaking(cal::DEESS_PEAK_HZ, 0.0, cal::DEESS_PEAK_Q));
        Self {
            eq: StereoCascade::new(&treble_static_coeffs()),
            band: [band; 2],
            dynamic: [dynamic; 2],
            e_band: 0.0,
            e_full: 0.0,
            gain_db: 0.0,
            energy_a: smoothing(cal::DEESS_ENERGY_S),
            attack_a: smoothing(cal::DEESS_ATTACK_S),
            release_a: smoothing(cal::DEESS_RELEASE_S),
            counter: 0,
        }
    }
}

impl Node for TrebleBoost {
    fn process(&mut self, frames: &mut [Frame]) {
        let trim = db_to_gain(cal::TREBLE_TRIM_DB);
        for f in frames {
            let x = [f[0] as f64, f[1] as f64];
            let b = [self.band[0].tick(x[0]), self.band[1].tick(x[1])];
            let a = self.energy_a;
            self.e_band = a * self.e_band + (1.0 - a) * 0.5 * (b[0] * b[0] + b[1] * b[1]);
            self.e_full = a * self.e_full + (1.0 - a) * 0.5 * (x[0] * x[0] + x[1] * x[1]);
            let target = deess_gain_db(self.e_band, self.e_full);
            let a = if target < self.gain_db {
                self.attack_a
            } else {
                self.release_a
            };
            self.gain_db = a * self.gain_db + (1.0 - a) * target;
            if self.counter == 0 {
                let c = Coeffs::peaking(cal::DEESS_PEAK_HZ, self.gain_db, cal::DEESS_PEAK_Q);
                self.dynamic[0].c = c;
                self.dynamic[1].c = c;
            }
            self.counter = (self.counter + 1) % cal::CONTROL_BLOCK;
            let y = self.eq.tick(x).map(|v| v * trim);
            *f = [
                self.dynamic[0].tick(y[0]) as f32,
                self.dynamic[1].tick(y[1]) as f32,
            ];
        }
    }

    fn tail(&self) -> usize {
        4800
    }
}

/// Level of a signal in dB with separate times for rising and falling.
struct Follower {
    power: f64,
    attack: f64,
    release: f64,
}

impl Follower {
    fn new(attack_s: f64, release_s: f64) -> Self {
        Self {
            power: 0.0,
            attack: smoothing(attack_s),
            release: smoothing(release_s),
        }
    }

    #[inline]
    fn tick(&mut self, x: f64) {
        let p = x * x;
        let a = if p > self.power {
            self.attack
        } else {
            self.release
        };
        self.power = flush(a * self.power + (1.0 - a) * p);
    }

    fn db(&self) -> f64 {
        10.0 * (self.power + 1.0e-12).log10()
    }
}

/// EN02: makes a voice easier to follow without separating it. The middle,
/// where voices are, gets less boxiness and more presence; its quiet syllables
/// come up; and while it carries the range of the voice, the sides give way in
/// that range only.
pub(crate) struct VocalBoost {
    eq: [Biquad; 3],
    /// The range of the voice, in the middle and at the sides.
    voice: [Biquad; 2],
    short: Follower,
    long: Follower,
    around: Follower,
    count: usize,
    target: [f64; 2],
    gain: [f64; 2],
    glide: f64,
    trim: f64,
}

/// Steps between two looks at the levels.
const LOOK: usize = 64;

impl VocalBoost {
    pub(crate) fn new() -> Self {
        let (low, high) = cal::VOICE_BAND;
        Self {
            eq: cal::VOCAL_EQ.map(|(f, g, q)| Biquad::new(Coeffs::peaking(f, g, q))),
            voice: [Biquad::new(Coeffs::bandpass_edges(low, high)); 2],
            short: Follower::new(0.005, 0.08),
            long: Follower::new(0.4, 3.0),
            around: Follower::new(0.02, 0.2),
            count: 0,
            target: [0.0; 2],
            gain: [0.0; 2],
            glide: smoothing(cal::VOCAL_GLIDE_S),
            trim: db_to_gain(cal::VOCAL_TRIM_DB),
        }
    }

    /// Boost of the middle and cut of the sides in dB from the levels in the
    /// range of the voice: now, on average, and at the sides.
    fn law(short: f64, long: f64, around: f64) -> [f64; 2] {
        if short < cal::VOICE_SILENCE_DB {
            return [0.0; 2];
        }
        let below = long - short;
        // Quiet syllables, but not the pauses between them.
        let fade = ((cal::VOICE_PAUSE_DB - below) / 6.0).clamp(0.0, 1.0);
        let lift = (0.5 * below).clamp(0.0, cal::VOICE_LIFT_DB) * fade;
        let leads = ((short - around + 6.0) / 12.0).clamp(0.0, 1.0);
        [lift, -cal::VOICE_ROOM_DB * leads * fade]
    }
}

impl Node for VocalBoost {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            let (l, r) = (f64::from(f[0]), f64::from(f[1]));
            let (mid, side) = (0.5 * (l + r), 0.5 * (l - r));
            let voice = self.voice[0].tick(mid);
            let around = self.voice[1].tick(side);
            self.short.tick(voice);
            self.long.tick(voice);
            self.around.tick(around);
            if self.count == 0 {
                self.count = LOOK;
                let law = Self::law(self.short.db(), self.long.db(), self.around.db());
                self.target = law.map(|db| db_to_gain(db) - 1.0);
            }
            self.count -= 1;
            for (g, t) in self.gain.iter_mut().zip(self.target) {
                *g = t + (*g - t) * self.glide;
            }
            let mid = self
                .eq
                .iter_mut()
                .fold(mid + self.gain[0] * voice, |x, b| b.tick(x));
            let side = side + self.gain[1] * around;
            *f = [
                (self.trim * (mid + side)) as f32,
                (self.trim * (mid - side)) as f32,
            ];
        }
    }

    fn tail(&self) -> usize {
        4800
    }
}

pub(crate) fn clarity_static_coeffs() -> [Coeffs; 4] {
    let [a, b, c] = cal::CLARITY_PEAKS.map(|(f, g, q)| Coeffs::peaking(f, g, q));
    let (f, g, s) = cal::CLARITY_SHELF;
    [a, b, c, Coeffs::high_shelf(f, g, s)]
}

/// Centre and Q of the adaptive cut: `sqrt(lo hi)` and `f0 / (hi - lo)`.
pub(crate) fn clarity_dynamic_band() -> (f64, f64) {
    let (lo, hi) = cal::CLARITY_LOW_BAND;
    let f0 = (lo * hi).sqrt();
    (f0, f0 / (hi - lo))
}

struct Masking {
    magnitude: Vec<f32>,
    gain_db: f64,
    attack_a: f64,
    release_a: f64,
}

impl Masking {
    fn analyse(&mut self, spectrum: &Spectrum) {
        let bin_hz = FS / cal::CLARITY_FFT as f64;
        let (mut low, mut high, mut rise, mut previous) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
        for (k, x) in spectrum.iter().enumerate() {
            let power = x.norm_sqr() as f64;
            let mag = power.sqrt();
            let f = k as f64 * bin_hz;
            if f >= cal::CLARITY_LOW_BAND.0 && f <= cal::CLARITY_LOW_BAND.1 {
                low += power;
            }
            if f >= cal::CLARITY_HIGH_BAND.0 && f <= cal::CLARITY_HIGH_BAND.1 {
                high += power;
            }
            let last = self.magnitude[k] as f64;
            rise += (mag - last).max(0.0);
            previous += last;
            self.magnitude[k] = mag as f32;
        }
        let ratio = 10.0 * ((low + 1.0e-9) / (high + 1.0e-9)).log10();
        let masking = -(cal::CLARITY_MAX_DB
            .min(cal::CLARITY_RATIO * (ratio - cal::CLARITY_OFFSET_DB).max(0.0)));
        let flux = rise / (1.0e-9 + previous);
        let target = masking * (-2.0 * flux).exp();
        let a = if target < self.gain_db {
            self.attack_a
        } else {
            self.release_a
        };
        self.gain_db = a * self.gain_db + (1.0 - a) * target;
    }
}

/// EN03. The STFT only drives the side chain, so there is no latency.
pub(crate) struct Clarity {
    eq: StereoCascade,
    dynamic: [Biquad; 2],
    analysis: Stft<1, 0>,
    masking: Masking,
    counter: usize,
}

impl Clarity {
    pub(crate) fn new() -> Self {
        let (f0, q) = clarity_dynamic_band();
        Self {
            eq: StereoCascade::new(&clarity_static_coeffs()),
            dynamic: [Biquad::new(Coeffs::peaking(f0, 0.0, q)); 2],
            analysis: Stft::new(cal::CLARITY_FFT, cal::CLARITY_HOP),
            masking: Masking {
                magnitude: vec![0.0; cal::CLARITY_FFT / 2 + 1],
                gain_db: 0.0,
                attack_a: hop_smoothing(cal::CLARITY_HOP, cal::CLARITY_ATTACK_S),
                release_a: hop_smoothing(cal::CLARITY_HOP, cal::CLARITY_RELEASE_S),
            },
            counter: 0,
        }
    }
}

impl Node for Clarity {
    fn process(&mut self, frames: &mut [Frame]) {
        let (f0, q) = clarity_dynamic_band();
        for f in frames {
            let masking = &mut self.masking;
            self.analysis
                .tick([0.5 * (f[0] + f[1])], |i, _| masking.analyse(&i[0]));
            if self.counter == 0 {
                let c = Coeffs::peaking(f0, self.masking.gain_db, q);
                self.dynamic[0].c = c;
                self.dynamic[1].c = c;
            }
            self.counter = (self.counter + 1) % cal::CONTROL_BLOCK;
            let y = self.eq.tick([f[0] as f64, f[1] as f64]);
            *f = [
                self.dynamic[0].tick(y[0]) as f32,
                self.dynamic[1].tick(y[1]) as f32,
            ];
        }
    }

    fn tail(&self) -> usize {
        4800
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::biquad::Biquad;

    fn chain_db(coeffs: &[Coeffs], f: f64) -> f64 {
        coeffs.iter().map(|c| 20.0 * c.magnitude(f).log10()).sum()
    }

    #[test]
    fn treble_static_response_matches_the_filter_table() {
        let c = treble_static_coeffs();
        // A shelf has half its gain at the corner and all of it far above.
        assert!((20.0 * c[0].magnitude(3500.0).log10() - 2.25).abs() < 0.01);
        assert!((20.0 * c[1].magnitude(6500.0).log10() + 1.0).abs() < 0.01);
        assert!((20.0 * c[2].magnitude(10500.0).log10() - 1.5).abs() < 0.01);
        assert!(chain_db(&c, 100.0).abs() < 0.01);
        assert!((chain_db(&c, 23900.0) - 7.5).abs() < 0.05);
    }

    #[test]
    fn deesser_follows_the_spec_law() {
        // R = -8 dB is the threshold, 0.6 dB per dB above, capped at 4 dB.
        assert!(deess_gain_db(10.0_f64.powf(-0.8), 1.0).abs() < 1e-6);
        assert!((deess_gain_db(10.0_f64.powf(-0.3), 1.0) + 3.0).abs() < 1e-6);
        assert!((deess_gain_db(1.0, 1.0) + 4.0).abs() < 1e-9);
        assert!(deess_gain_db(1.0e-6, 1.0).abs() < 1e-9);
    }

    #[test]
    fn the_voice_law_lifts_syllables_and_leaves_pauses_alone() {
        let law = VocalBoost::law;
        // At its usual level, louder than the sides: only they give way.
        assert_eq!(law(-20.0, -20.0, -40.0), [0.0, -cal::VOICE_ROOM_DB]);
        assert_eq!(law(-26.0, -20.0, -40.0), [3.0, -cal::VOICE_ROOM_DB]);
        assert_eq!(law(-28.0, -20.0, -40.0)[0], cal::VOICE_LIFT_DB);
        // In a pause, and where the sides lead, nothing happens.
        assert_eq!(law(-50.0, -20.0, -60.0), [0.0, 0.0]);
        assert_eq!(law(-30.0, -30.0, -20.0), [0.0, 0.0]);
        assert_eq!(law(-90.0, -90.0, -90.0), [0.0, 0.0]);
    }

    #[test]
    fn clarity_static_and_dynamic_bands() {
        let c = clarity_static_coeffs();
        for (i, &(f, g, _)) in cal::CLARITY_PEAKS.iter().enumerate() {
            assert!((20.0 * c[i].magnitude(f).log10() - g).abs() < 0.01);
        }
        assert!((20.0 * c[3].magnitude(23900.0).log10() - 3.5).abs() < 0.02);
        let (f0, q) = clarity_dynamic_band();
        assert!((f0 - 300.0).abs() < 0.001);
        assert!((q - 0.94).abs() < 0.005);
    }

    #[test]
    fn bass_shelf_gain() {
        let mut b = Biquad::new(Coeffs::low_shelf(
            cal::BASS_HZ,
            cal::BASS_DB,
            cal::BASS_SLOPE,
        ));
        assert!((20.0 * b.c.magnitude(10.0).log10() - cal::BASS_DB).abs() < 0.1);
        assert!(20.0 * b.c.magnitude(5000.0).log10() < 0.05);
        assert!(b.tick(1.0).is_finite());
    }
}
