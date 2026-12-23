use super::special::reversed_response;
use super::special::{FreezeCycle, Gate, Infinite, REVERSE_LATENCY, Reverse, Shimmer};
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

/// Rooms and everything else made of the same parts.
const SPACES: [(&str, Space); 16] = [
    ("small", cal::SMALL),
    ("medium", cal::MEDIUM),
    ("large", cal::LARGE),
    ("bathroom", cal::BATHROOM),
    ("chamber", cal::CHAMBER),
    ("concert", cal::CONCERT),
    ("church", cal::CHURCH),
    ("cathedral", cal::CATHEDRAL),
    ("arena", cal::ARENA),
    ("cave", cal::CAVE),
    ("modulated", cal::MODULATED),
    ("vocal", cal::VOCAL),
    ("ambient", cal::AMBIENT),
    ("shimmer", cal::SHIMMER),
    ("infinite", cal::INFINITE),
    ("slowed", cal::SLOWED_REVERB),
];

/// A network whose lines stand still.
fn network(longest: usize, t60: [f64; 3]) -> Fdn {
    Fdn::new(longest, t60, (4, 0.0))
}

fn fdn_response(fdn: &mut Fdn, frames: usize) -> Vec<f64> {
    (0..frames)
        .map(|n| {
            let x = if n == 0 { 1.0 } else { 0.0 };
            f64::from(listen(&fdn.tick(&spread([x, x]), 0.0))[0])
        })
        .collect()
}

#[test]
fn hadamard_is_orthonormal() {
    for i in 0..LINES {
        let mut a = [0.0; LINES];
        a[i] = 1.0;
        hadamard(&mut a);
        assert_eq!(a.iter().map(|v| v * v).sum::<f32>(), 1.0);
        hadamard(&mut a);
        // H16/4 is symmetric and orthogonal, so it is its own inverse.
        assert_eq!(a[i], 1.0);
    }
}

#[test]
fn line_lengths_have_nothing_in_common() {
    for (name, space) in SPACES {
        let m = line_lengths(space.longest);
        assert!(m.iter().all(|&m| is_prime(m)), "{name}: {m:?}");
        // Equal steps in ratio: the distances between them keep changing.
        for w in m.windows(2) {
            let ratio = w[0] as f64 / w[1] as f64;
            assert!((1.03..1.1).contains(&ratio), "{name}: {ratio}");
        }
        // Schroeder: enough resonances for the length of the tail.
        let total = m.iter().sum::<usize>() as f64;
        assert!(total > 0.15 * space.t60[1] * FS, "{name}: {total}");
    }
}

#[test]
fn attenuation_filters_satisfy_the_stability_condition() {
    for (name, space) in SPACES {
        let [tl, tm, th] = space.t60;
        for &m in &line_lengths(space.longest) {
            let (gl, gm, gh) = (
                loop_gain(m as f64, tl),
                loop_gain(m as f64, tm),
                loop_gain(m as f64, th),
            );
            let low = FirstOrder::shelf(gl / gm, 1.0, cal::SHELF_LOW_HZ);
            let high = FirstOrder::shelf(1.0, gh / gm, cal::SHELF_HIGH_HZ);
            for f in [0.0, 100.0, 400.0, 1000.0, 4000.0, 12000.0, 24000.0] {
                let g = gm * low.magnitude(f) * high.magnitude(f);
                assert!(g < 0.999, "{name} {m} {f}: {g}");
            }
        }
    }
}

/// Response of the wet signal to one sample on both channels.
fn response(space: Space, seconds: f64) -> Vec<[f64; 2]> {
    let mut reverb = RoomReverb::new(space);
    (0..(seconds * FS) as usize)
        .map(|n| reverb.wet(if n == 0 { [1.0; 2] } else { [0.0; 2] }))
        .collect()
}

#[test]
fn every_room_is_heard() {
    for (name, space) in SPACES {
        let h = response(space, 1.5 * space.t60[0]);
        let energy: f64 = h.iter().map(|v| v[0] * v[0] + v[1] * v[1]).sum::<f64>() / 2.0;
        let db = 10.0 * energy.log10();
        // As loud as what went in, less what the send filter keeps out.
        assert!((-6.5..1.0).contains(&db), "{name}: {db:.1} dB");
        assert!(space.wet_db + db > -10.0, "{name}: lost behind the music");
    }
}

#[test]
fn rooms_leave_the_bass_alone_and_differ_at_the_ears() {
    for (name, space) in SPACES {
        let h = response(space, 2.0);
        let band = |low: f64, high: f64| {
            let mut f = Biquad::new(Coeffs::bandpass_edges(low, high));
            let mut g = f;
            let sum: f64 = h.iter().map(|v| g.tick(f.tick(v[0])).powi(2)).sum();
            sum / (high - low)
        };
        let bass = 10.0 * (band(40.0, 80.0) / band(700.0, 1400.0)).log10();
        assert!(bass < -9.0, "{name}: bass at {bass:.1} dB");
        let sum = |f: &dyn Fn(&[f64; 2]) -> f64| h.iter().map(f).sum::<f64>();
        let both = (sum(&|v| v[0] * v[0]) * sum(&|v| v[1] * v[1])).sqrt();
        let correlation = sum(&|v| v[0] * v[1]) / both;
        assert!(correlation.abs() < 0.3, "{name}: {correlation}");
    }
}

/// Samples beyond one standard deviation, relative to noise: 1 is as dense as
/// noise, a few echoes are far below.
fn density(h: &[[f64; 2]], at_ms: f64) -> f64 {
    let at = (at_ms * FS / 1000.0) as usize;
    let window = &h[at - 480..at + 480];
    let deviation = (window.iter().map(|v| v[0] * v[0]).sum::<f64>() / 960.0).sqrt();
    let outside = window.iter().filter(|v| v[0].abs() > deviation).count();
    outside as f64 / 960.0 / 0.3173
}

#[test]
fn the_tail_is_dense_soon() {
    for (name, space) in SPACES {
        let settled = 1.2 * space.diffusion_ms + space.pre_delay_ms + 25.0;
        let d = density(&response(space, 1.0), settled);
        assert!(d > 0.72, "{name}: {d:.2} after {settled:.0} ms");
    }
}

#[test]
fn fdn_decay_follows_the_requested_rt60() {
    // A flat RT60 must be reproduced closely.
    for t60 in [0.6, 1.5, 3.0] {
        let mut fdn = network(3203, [t60; 3]);
        let h = fdn_response(&mut fdn, (t60 * 1.2 * FS) as usize);
        let measured = rt60(&h);
        assert!((measured / t60 - 1.0).abs() < 0.08, "{t60}: {measured}");
    }
}

#[test]
fn fdn_high_frequencies_decay_faster() {
    let mut fdn = network(3203, cal::CHAMBER.t60);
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
    let space = cal::INFINITE;
    assert!(cycle.transition > space.longest * 4);
    let mut fdn = Fdn::new(space.longest, space.t60, space.drift);
    let silence = [0.0; LINES];
    for n in 0..cycle.capture {
        fdn.tick(&spread([noise(n), noise(n + 1)]), 0.0);
    }
    // Transition without input: energy never grows.
    let mut last = fdn.line_energy();
    assert!(last > 0.0);
    for t in 0..cycle.transition {
        let q = cycle.q(cycle.capture + t);
        fdn.tick(&silence, q as f32);
        if t % 64 == 0 {
            let e = fdn.line_energy();
            assert!(e <= last * (1.0 + 1e-6), "grew at {t}: {e} > {last}");
            last = e;
        }
    }
    // Freeze: the energy stays, but for rounding.
    let lines = fdn.line_energy();
    for t in 0..cycle.hold {
        let out = fdn.tick(&silence, 1.0);
        assert!(out.iter().all(|v| v.is_finite()));
        if t % 48000 == 0 {
            assert!((fdn.line_energy() / lines - 1.0).abs() < 1e-4);
        }
    }
    // Release without input: decays following RT60.
    let mut last = fdn.line_energy();
    for t in 0..cycle.transition {
        let q = cycle.q(cycle.capture + cycle.transition + cycle.hold + t);
        fdn.tick(&silence, q as f32);
        if t % 4800 == 4799 {
            let e = fdn.line_energy();
            assert!(e <= last * (1.0 + 1e-6));
            last = e;
        }
    }
    for n in 0..4 * 48000 {
        fdn.tick(&silence, 0.0);
        if n % 4800 == 4799 {
            let e = fdn.line_energy();
            assert!(e < last);
            last = e;
        }
    }
    assert!(last < lines * 1e-4);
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
fn drifting_lines_only_lose_energy() {
    let space = cal::MODULATED;
    let mut fdn = Fdn::new(space.longest, space.t60, space.drift);
    for n in 0..48000 {
        fdn.tick(&spread([noise(n), noise(n + 7)]), 0.0);
    }
    let mut last = fdn.line_energy();
    for _ in 0..30 {
        for _ in 0..24000 {
            fdn.tick(&[0.0; LINES], 0.0);
        }
        let e = fdn.line_energy();
        assert!(e < last || e < 1e-30, "{e} >= {last}");
        last = e;
    }
    assert!(last < 1e-6, "{last}");
}

#[test]
fn shimmer_rises_and_ends() {
    let mut node = Shimmer::new();
    let mut energy = Vec::new();
    for second in 0..16 {
        let mut e = 0.0;
        for n in 0..48000 {
            let t = (second * 48000 + n) as f64 / FS;
            let x = if second < 6 {
                0.5 * (TAU * 440.0 * t).sin()
            } else {
                0.0
            };
            let y = node.wet([x; 2]);
            assert!(y[0].abs() < 8.0, "{second}: {}", y[0]);
            e += y[0] * y[0];
        }
        energy.push(e);
    }
    assert!(energy[15] < 1e-3 * energy[5], "{energy:?}");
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
    let [dry, wet] = balance(cal::REVERSE_WET_DB);
    // Dry arrives at N - 1 + B together with the end of the reversed response.
    let expected = dry + wet * h[35999];
    assert!((frames[36255][0] - expected).abs() < 1e-4);
    // Wet is the reversed response after one block.
    for n in [0, 100, 5000, 35000] {
        assert!((frames[n + 256][0] - wet * h[n]).abs() < 1e-5, "{n}");
    }
    assert!(frames.iter().all(|f| f[1].abs() < 1e-6));
}
