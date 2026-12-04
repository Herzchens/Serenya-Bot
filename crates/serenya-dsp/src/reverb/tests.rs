use super::special::{Ambient, FreezeCycle, Gate, Infinite, REVERSE_LATENCY, Reverse};
use super::special::{ambient_ratio, reversed_response};
use super::*;
use crate::calibration::reverb as cal;

/// RMS-based RT60 estimate from the Schroeder integral between -5 and -25 dB.
fn rt60(response: &[f64]) -> f64 {
    let mut energy = vec![0.0; response.len()];
    let mut sum = 0.0;
    for (e, v) in energy.iter_mut().zip(response).rev() {
        sum += v * v;
        *e = sum;
    }
    let level = |i: usize| 10.0 * (energy[i] / energy[0]).log10();
    let at = |db: f64| (0..energy.len()).find(|&i| level(i) < db).unwrap();
    3.0 * (at(-25.0) - at(-5.0)) as f64 / FS
}

fn fdn_response(fdn: &mut Fdn, frames: usize) -> Vec<f64> {
    (0..frames)
        .map(|n| {
            let x = if n == 0 { 1.0 } else { 0.0 };
            fdn.tick([x, x])[0]
        })
        .collect()
}

#[test]
fn hadamard_is_orthonormal() {
    for i in 0..LINES {
        let mut a = [0.0; LINES];
        a[i] = 1.0;
        hadamard(&mut a);
        assert!((a.iter().map(|v| v * v).sum::<f64>() - 1.0).abs() < 1e-15);
        hadamard(&mut a);
        // H16/4 is symmetric and orthogonal, so it is its own inverse.
        assert!((a[i] - 1.0).abs() < 1e-15);
    }
}

#[test]
fn scaled_delay_tables_match_the_spec() {
    assert_eq!(cal::BASE_DELAYS.iter().sum::<usize>(), 37152);
    assert!(cal::BASE_DELAYS.iter().all(|&m| nearest_prime(m) == m));
    assert_eq!(
        scaled_delays(1.3),
        [
            1861, 2017, 2161, 2333, 2477, 2633, 2789, 2953, 3109, 3253, 3407, 3559, 3709, 3863,
            4013, 4159
        ]
    );
    assert_eq!(
        scaled_delays(1.6),
        [
            2287, 2477, 2663, 2861, 3049, 3251, 3433, 3623, 3821, 4003, 4177, 4391, 4567, 4751,
            4943, 5119
        ]
    );
    assert_eq!(
        scaled_delays(1.8),
        [
            2579, 2797, 3001, 3221, 3433, 3643, 3853, 4079, 4297, 4507, 4703, 4933, 5147, 5347,
            5557, 5779
        ]
    );
}

#[test]
fn attenuation_filters_satisfy_the_stability_condition() {
    let presets = [
        cal::SMALL,
        cal::MEDIUM,
        cal::LARGE,
        cal::BATHROOM,
        cal::CHAMBER,
        cal::CONCERT,
        cal::CHURCH,
        cal::CATHEDRAL,
        cal::ARENA,
        cal::CAVE,
        cal::MODULATED,
        cal::VOCAL,
        cal::SLOWED_REVERB,
    ];
    let extra = [cal::AMBIENT_T60, cal::SHIMMER_T60, cal::FREEZE_T60];
    for t60 in presets.iter().map(|p| p.t60).chain(extra) {
        assert!(
            t60[0] >= t60[1] && t60[1] >= t60[2] && t60[2] > 0.0,
            "{t60:?}"
        );
    }
    for p in presets {
        for &m in &scaled_delays(p.scale) {
            let [tl, tm, th] = p.t60;
            let (gl, gm, gh) = (
                loop_gain(m as f64, tl),
                loop_gain(m as f64, tm),
                loop_gain(m as f64, th),
            );
            let low = FirstOrder::shelf(gl / gm, 1.0, cal::SHELF_LOW_HZ);
            let high = FirstOrder::shelf(1.0, gh / gm, cal::SHELF_HIGH_HZ);
            for f in [0.0, 100.0, 400.0, 1000.0, 4000.0, 12000.0, 24000.0] {
                let g = gm * low.magnitude(f) * high.magnitude(f);
                assert!(g <= gl + 1e-12 && g < 1.0, "{m} {f}: {g}");
            }
        }
    }
}

#[test]
fn fdn_decay_follows_the_requested_rt60() {
    // A flat RT60 must be reproduced closely.
    for t60 in [0.6, 1.5, 3.0] {
        let mut fdn = Fdn::new(1.0, [t60; 3]);
        let h = fdn_response(&mut fdn, (t60 * 1.2 * FS) as usize);
        let measured = rt60(&h);
        assert!((measured / t60 - 1.0).abs() < 0.08, "{t60}: {measured}");
    }
}

#[test]
fn fdn_high_frequencies_decay_faster() {
    let mut fdn = Fdn::new(1.0, cal::CHAMBER.t60);
    let h = fdn_response(&mut fdn, 96000);
    let band = |fc: f64| {
        let [mut high_pass, mut low_pass] = [
            Biquad::new(Coeffs::bandpass_edges(fc / 1.2, fc * 1.2)),
            Biquad::new(Coeffs::bandpass_edges(fc / 1.2, fc * 1.2)),
        ];
        let filtered: Vec<f64> = h
            .iter()
            .map(|&v| low_pass.tick(high_pass.tick(v)))
            .collect();
        rt60(&filtered)
    };
    let (low, high) = (band(150.0), band(10000.0));
    assert!((low / cal::CHAMBER.t60[0] - 1.0).abs() < 0.15, "{low}");
    assert!((high / cal::CHAMBER.t60[2] - 1.0).abs() < 0.15, "{high}");
}

/// Deterministic pseudo noise.
fn noise(n: usize) -> f64 {
    ((n as f64 * 12.9898).sin() * 43758.5453).fract() * 0.5
}

#[test]
fn freeze_conserves_state_energy() {
    // RV12 table: transition with input off, long freeze, release.
    let cycle = FreezeCycle {
        capture: 24000,
        transition: 24000,
        hold: 480_000,
    };
    assert!(cycle.transition > 3203 * 4);
    let mut fdn = Fdn::new(1.0, cal::FREEZE_T60);
    for n in 0..cycle.capture {
        fdn.tick([noise(n), noise(n + 1)]);
    }
    // Transition without input: energy never grows.
    let mut last = fdn.total_energy();
    assert!(last > 0.0);
    for t in 0..cycle.transition {
        let q = cycle.q(cycle.capture + t);
        fdn.tick_frozen([0.0; 2], q);
        if t % 64 == 0 {
            let e = fdn.total_energy();
            assert!(e <= last * (1.0 + 1e-9), "grew at {t}: {e} > {last}");
            last = e;
        }
    }
    // Freeze: line energy and filter states are constant.
    let start = fdn.total_energy();
    let lines = fdn.line_energy();
    for t in 0..cycle.hold {
        let out = fdn.tick_frozen([0.0; 2], 1.0);
        assert!(out[0].is_finite() && out[1].is_finite());
        if t % 48000 == 0 {
            assert!((fdn.line_energy() / lines - 1.0).abs() < 1e-9);
        }
    }
    assert!((fdn.total_energy() / start - 1.0).abs() < 1e-9);
    // Release without input: decays following RT60.
    let mut last = fdn.total_energy();
    for t in 0..cycle.transition {
        let q = cycle.q(cycle.capture + cycle.transition + cycle.hold + t);
        fdn.tick_frozen([0.0; 2], q);
        if t % 4800 == 4799 {
            let e = fdn.total_energy();
            assert!(e <= last * (1.0 + 1e-9));
            last = e;
        }
    }
    for n in 0..4 * 48000 {
        fdn.tick([0.0; 2]);
        if n % 4800 == 4799 {
            let e = fdn.total_energy();
            assert!(e < last);
            last = e;
        }
    }
    assert!(last < start * 1e-4);
}

#[test]
fn freeze_with_input_during_transitions_stays_bounded() {
    let mut node = Infinite::new();
    let period = FreezeCycle::preset().period();
    let mut peak = 0.0_f64;
    for n in 0..6 * period {
        let out = node.wet([noise(n), noise(n + 3)]);
        peak = peak.max(out[0].abs()).max(out[1].abs());
        assert!(out[0].is_finite());
    }
    assert!(peak < 8.0, "{peak}");
}

#[test]
fn infinite_releases_when_the_input_ends() {
    let mut node = Infinite::new();
    let cycle = FreezeCycle::preset();
    // Stop in the middle of the frozen phase.
    for n in 0..cycle.capture + cycle.transition + 1000 {
        node.wet([noise(n); 2]);
    }
    node.end_of_input();
    let mut energy = Vec::new();
    for _ in 0..10 {
        let mut e = 0.0;
        for _ in 0..48000 {
            e += node.wet([0.0; 2])[0].powi(2);
        }
        energy.push(e);
    }
    assert!(energy[9] < energy[0] * 1e-6, "{energy:?}");
}

#[test]
fn cycle_ramp_is_continuous() {
    let c = FreezeCycle::preset();
    let mut previous = c.q(0);
    for n in 1..=c.period() {
        let q = c.q(n);
        assert!((q - previous).abs() < 2.0 / c.transition as f64);
        assert!((0.0..=1.0).contains(&q));
        previous = q;
    }
    assert_eq!(c.q(c.capture + c.transition), 1.0);
}

#[test]
fn ambient_impulse_response_is_exactly_windowed() {
    let mut ambient = Ambient::new();
    let mut reference = Ambient::new();
    let r = ambient_ratio();
    // The reference instance exposes h_H as H = (H - H_r) + H_r.
    let mut plain_diffusers = [Diffuser::new(6, 0, 1.0), Diffuser::new(6, 23, 1.0)];
    let mut plain = Fdn::new(cal::AMBIENT_SCALE, cal::AMBIENT_T60);
    for n in 0..96000 {
        let x = if n == 0 { 1.0 } else { 0.0 };
        let h = plain.tick([plain_diffusers[0].tick(x), plain_diffusers[1].tick(x)]);
        let y = ambient.wet([x; 2]);
        let window = 1.0 - r.powi(n);
        for c in 0..2 {
            assert!(
                (y[c] - window * h[c]).abs() < 1e-9,
                "{n}: {} {}",
                y[c],
                window * h[c]
            );
        }
        reference.wet([x; 2]);
    }
}

#[test]
fn modulated_fdn_matches_the_spec_and_stays_bounded() {
    let depth = |i: f64| FS * (cal::MOD_DEPTH_S.0 + cal::MOD_DEPTH_S.1 * i);
    assert!((depth(0.0) - 8.64).abs() < 1e-9);
    assert!((depth(15.0) - 19.44).abs() < 1e-9);
    for i in 0..16 {
        let hz = cal::MOD_RATE_HZ.0 + cal::MOD_RATE_HZ.1 * i as f64;
        let amplitude = cal::MOD_DEPTH_S.0 + cal::MOD_DEPTH_S.1 * i as f64;
        assert!(std::f64::consts::TAU * hz * amplitude <= 1.75e-3);
    }
    // Long-duration test: excite, then the state energy must keep decaying.
    let mut fdn = Fdn::new(cal::MODULATED.scale, cal::MODULATED.t60).modulated();
    for n in 0..48000 {
        fdn.tick([noise(n), noise(n + 7)]);
    }
    let mut last = fdn.line_energy();
    for _ in 0..30 {
        for _ in 0..24000 {
            fdn.tick([0.0; 2]);
        }
        let e = fdn.line_energy();
        assert!(e < last || e < 1e-30, "{e} >= {last}");
        last = e;
    }
    assert!(last < 1e-8);
}

#[test]
fn image_sources_follow_the_geometry() {
    let room = cal::CHAMBER.room.unwrap();
    let images = image_sources(&room);
    // 6 first-order and 18 second-order images of a shoebox.
    assert_eq!(images.len(), 24);
    for image in &images {
        assert!(image.delay_s > 0.0);
        assert!(image.low < 1.0 && image.high < image.low);
    }
    let third = cal::CONCERT.room.unwrap();
    assert_eq!(image_sources(&third).len(), 62);
}

#[test]
fn lateral_pan_is_constant_power() {
    for p in [-1.0, -0.3, 0.0, 0.7, 1.0] {
        let [l, r] = lateral_pan(0.8, p);
        assert!((l * l + r * r - 0.64).abs() < 1e-12);
        assert!((r - l) * p >= 0.0);
    }
}

#[test]
fn cave_cutoffs_follow_the_spec() {
    assert!((cave_cutoff(0.0) - 6500.0).abs() < 1e-9);
    assert!((cave_cutoff(0.14) - 6500.0 / std::f64::consts::E).abs() < 1e-9);
    assert_eq!(cave_cutoff(1.0), 1200.0);
}

#[test]
fn plate_delays_are_scaled_from_the_reference_rate() {
    assert_eq!(plate::scale(142), 229);
    assert_eq!(plate::scale(4453), 7182);
    let mut p = plate::Plate::new();
    let h: Vec<f64> = (0..192_000)
        .map(|n| p.wet(if n == 0 { 1.0 } else { 0.0 })[0])
        .collect();
    let energy = |a: usize| h[a..a + 24000].iter().map(|v| v * v).sum::<f64>();
    assert!(energy(0) > 0.0);
    assert!(energy(96000) < energy(24000) * 0.1);
    assert!(energy(168_000) < energy(96000) * 0.1);
}

#[test]
fn gate_has_hysteresis_and_hold() {
    let mut gate = Gate::new();
    let level = |db: f64| 10.0_f64.powf(db / 10.0);
    let mut run = |db: f64, ms: usize| {
        let mut g = 0.0;
        for _ in 0..ms * 48 {
            g = gate.tick(level(db));
        }
        g
    };
    // Between the thresholds a closed gate stays closed.
    assert_eq!(run(-34.0, 500), 0.0);
    assert!(run(-20.0, 100) > 0.999);
    // ... and an open one stays open.
    assert!(run(-34.0, 1000) > 0.999);
    // Below the hold threshold it waits 180 ms before closing.
    assert!(run(-90.0, 150) > 0.999);
    assert_eq!(run(-90.0, 300), 0.0);
}

#[test]
fn reverse_peaks_meet_the_delayed_dry_signal() {
    assert_eq!(REVERSE_LATENCY, 36255);
    let h = reversed_response(0);
    assert_eq!(h.len(), 36000);
    assert!((h.iter().map(|v| v * v).sum::<f32>() - 1.0).abs() < 1e-3);
    let mut node = Reverse::new();
    let mut frames = vec![[0.0_f32; 2]; 40000];
    frames[0] = [1.0, 0.0];
    node.process(&mut frames);
    let mu = cal::REVERSE_MIX;
    // Dry arrives at N - 1 + B together with the end of the reversed response.
    let expected = (1.0 - mu) + mu * h[35999];
    assert!((frames[36255][0] - expected).abs() < 1e-4);
    // Wet is the reversed response after one block.
    for n in [0, 100, 5000, 35000] {
        assert!((frames[n + 256][0] - mu * h[n]).abs() < 1e-5, "{n}");
    }
    assert!(frames.iter().all(|f| f[1].abs() < 1e-6));
}
