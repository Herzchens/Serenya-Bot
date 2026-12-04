//! Bass boost, EN01 treble boost, EN02 vocal boost and EN03 clarity.

use realfft::num_complex::Complex;

use super::Node;
use crate::calibration::enhanced as cal;
use crate::dsp::biquad::{Biquad, Coeffs};
use crate::dsp::delay::Delay;
use crate::dsp::stft::{Spectrum, Stft};
use crate::dsp::{FS, Frame, db_to_gain, hop_smoothing, smoothing};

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

/// Low shelf with headroom trim (textbook; not in the formula spec).
pub(crate) struct BassBoost {
    eq: StereoCascade,
    trim: f64,
}

impl BassBoost {
    pub(crate) fn new() -> Self {
        Self {
            eq: StereoCascade::new(&[Coeffs::low_shelf(
                cal::BASS_HZ,
                cal::BASS_DB,
                cal::BASS_SLOPE,
            )]),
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
            let y = self.eq.tick(x);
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

/// EN02 frequency weighting `V(f)`.
pub(crate) fn vocal_weight(f: f64) -> f64 {
    if f <= 0.0 {
        return 0.0;
    }
    cal::VOCAL_WEIGHTS
        .iter()
        .map(|&(fi, w, sigma)| {
            let d = (f / fi).log2();
            w * (-(d * d) / (2.0 * sigma * sigma)).exp()
        })
        .sum()
}

struct Coherence {
    weight: Vec<f32>,
    p_ll: Vec<f32>,
    p_rr: Vec<f32>,
    p_lr: Vec<f32>,
    lambda: f32,
}

impl Coherence {
    /// Applies `10^(G_V / 20)` to the Mid spectrum.
    fn apply(&mut self, input: &[Spectrum; 3], output: &mut [Spectrum; 1]) {
        let l = self.lambda;
        for (k, out) in output[0].iter_mut().enumerate() {
            let (a, b, m): (Complex<f32>, Complex<f32>, Complex<f32>) =
                (input[0][k], input[1][k], input[2][k]);
            self.p_ll[k] = l * self.p_ll[k] + (1.0 - l) * a.norm_sqr();
            self.p_rr[k] = l * self.p_rr[k] + (1.0 - l) * b.norm_sqr();
            self.p_lr[k] = l * self.p_lr[k] + (1.0 - l) * (a * b.conj()).re;
            let c = (2.0 * self.p_lr[k] / (self.p_ll[k] + self.p_rr[k] + 1.0e-12)).clamp(0.0, 1.0);
            let gain_db = cal::VOCAL_MAX_DB as f32
                * c.powf(cal::VOCAL_COHERENCE_POWER as f32)
                * self.weight[k];
            *out = m * 10.0_f32.powf(gain_db / 20.0);
        }
    }
}

/// EN02.
pub(crate) struct VocalBoost {
    mid_eq: [Biquad; 3],
    side_eq: [Biquad; 3],
    stft: Stft<3, 1>,
    side_delay: Delay,
    coherence: Coherence,
}

impl VocalBoost {
    pub(crate) fn new() -> Self {
        let eq = |ratio: f64| {
            cal::VOCAL_MID_EQ.map(|(f, g, q)| Biquad::new(Coeffs::peaking(f, g * ratio, q)))
        };
        let stft = Stft::new(cal::VOCAL_FFT, cal::VOCAL_HOP);
        let bins = cal::VOCAL_FFT / 2 + 1;
        Self {
            mid_eq: eq(1.0),
            side_eq: eq(cal::VOCAL_SIDE_RATIO),
            side_delay: Delay::new(stft.latency()),
            stft,
            coherence: Coherence {
                weight: (0..bins)
                    .map(|k| vocal_weight(k as f64 * FS / cal::VOCAL_FFT as f64) as f32)
                    .collect(),
                p_ll: vec![0.0; bins],
                p_rr: vec![0.0; bins],
                p_lr: vec![0.0; bins],
                lambda: hop_smoothing(cal::VOCAL_HOP, cal::VOCAL_COHERENCE_S) as f32,
            },
        }
    }
}

impl Node for VocalBoost {
    fn process(&mut self, frames: &mut [Frame]) {
        let latency = self.stft.latency();
        for f in frames {
            let (l, r) = (f[0], f[1]);
            let mut m = 0.5 * (l as f64 + r as f64);
            let mut s = 0.5 * (l as f64 - r as f64);
            for b in &mut self.mid_eq {
                m = b.tick(m);
            }
            for b in &mut self.side_eq {
                s = b.tick(s);
            }
            let coherence = &mut self.coherence;
            let [mid] = self
                .stft
                .tick([l, r, m as f32], |i, o| coherence.apply(i, o));
            let side = self.side_delay.process(s, latency) as f32;
            *f = [mid + side, mid - side];
        }
    }

    fn latency(&self) -> usize {
        self.stft.latency()
    }

    fn tail(&self) -> usize {
        cal::VOCAL_FFT + 4800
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
        assert!((20.0 * c[0].magnitude(3500.0).log10() - 1.75).abs() < 0.01);
        assert!((20.0 * c[1].magnitude(6500.0).log10() + 1.0).abs() < 0.01);
        assert!((20.0 * c[2].magnitude(10500.0).log10() - 0.75).abs() < 0.01);
        assert!(chain_db(&c, 100.0).abs() < 0.01);
        assert!((chain_db(&c, 23900.0) - 5.0).abs() < 0.05);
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
    fn vocal_weight_peak_matches_the_spec() {
        let (best_f, best_v) = (20..20000)
            .map(|f| (f as f64, vocal_weight(f as f64)))
            .fold((0.0, 0.0), |acc, v| if v.1 > acc.1 { v } else { acc });
        assert!((best_v - 0.669).abs() < 0.001, "peak {best_v}");
        assert!((best_f - 2055.0).abs() < 10.0, "at {best_f}");
        assert!(cal::VOCAL_MAX_DB * best_v < 2.69);
    }

    #[test]
    fn clarity_static_and_dynamic_bands() {
        let c = clarity_static_coeffs();
        for (i, &(f, g, _)) in cal::CLARITY_PEAKS.iter().enumerate() {
            assert!((20.0 * c[i].magnitude(f).log10() - g).abs() < 0.01);
        }
        assert!((20.0 * c[3].magnitude(23900.0).log10() - 1.8).abs() < 0.02);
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
