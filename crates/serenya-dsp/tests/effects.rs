//! Numerical behaviour of every effect through the public API.

use serenya_dsp::{Category, Effect, TransitionMixer};
use serenya_testkit::dsp::*;

use Effect::*;

fn processed() -> impl Iterator<Item = Effect> {
    Effect::ALL
        .into_iter()
        .filter(|e| e.category() != Category::Transition)
}

#[test]
fn every_effect_is_finite_and_bounded_on_test_signals() {
    let frames = 48000;
    let signals: [(&str, Vec<f32>); 6] = [
        (
            "impulse",
            stereo(frames, |n| if n == 100 { 1.0 } else { 0.0 }),
        ),
        ("sine", sine(frames, 997.0, 0.9)),
        ("noise", stereo(frames, |n| 2.0 * noise_value(n))),
        ("silence", vec![0.0; 2 * frames]),
        ("anti-phase", {
            let mut v = sine(frames, 333.0, 0.8);
            v.iter_mut().skip(1).step_by(2).for_each(|s| *s = -*s);
            v
        }),
        (
            "hostile",
            stereo(frames, |n| match n % 5000 {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => f32::NEG_INFINITY,
                3 => 1.0e30,
                4 => 1.0e-40,
                _ => 0.3 * noise_value(n),
            }),
        ),
    ];
    for effect in processed() {
        for (name, input) in &signals {
            let out = run(&mut processor(&[effect]), input, 960, true);
            assert!(!out.is_empty(), "{} {name}", effect.key());
            assert!(
                out.iter().all(|v| v.is_finite() && v.abs() <= 1.0),
                "{} {name}",
                effect.key()
            );
            if *name == "silence" {
                // Lo-fi adds its documented -60 dBFS noise floor.
                let limit = if effect == Lofi { 2.0e-3 } else { 1.0e-6 };
                assert!(rms(&out) < limit, "{} silence", effect.key());
            }
            if *name == "noise" {
                assert!(rms(&out) > 0.02, "{} is silent", effect.key());
            }
        }
    }
}

#[test]
fn output_does_not_depend_on_block_size() {
    let input = stereo(30000, |n| noise_value(n) * 0.7);
    for effect in processed() {
        let a = run(&mut processor(&[effect]), &input, 960, false);
        let b = run(&mut processor(&[effect]), &input, 137, false);
        let n = a.len().min(b.len());
        assert!(a.len().abs_diff(b.len()) < 16000, "{}", effect.key());
        let worst = a[..n]
            .iter()
            .zip(&b[..n])
            .fold(0.0_f32, |m, (x, y)| m.max((x - y).abs()));
        assert!(worst < 1.0e-5, "{}: {worst}", effect.key());
    }
}

#[test]
fn reset_and_seek_clear_all_state() {
    let noise = stereo(24000, |n| noise_value(n) * 0.7);
    let input = sine(24000, 500.0, 0.3);
    for effect in processed() {
        let fresh = run(&mut processor(&[effect]), &input, 960, false);
        let mut used = processor(&[effect]);
        run(&mut used, &noise, 960, false);
        used.reset();
        assert_eq!(
            run(&mut used, &input, 960, false),
            fresh,
            "{}",
            effect.key()
        );
        used.seek(96000);
        assert_eq!(
            run(&mut used, &input, 960, false),
            fresh,
            "{}",
            effect.key()
        );
        assert!(used.source_position(used.output_frames()) >= 96000);
    }
}

/// Lag of the strongest correlation between `x` and `y` around `expected`.
fn lag(x: &[f32], y: &[f32], expected: usize, span: usize) -> isize {
    let from = expected as isize - span as isize;
    (from..=expected as isize + span as isize)
        .map(|lag| {
            let c: f64 = x
                .iter()
                .enumerate()
                .filter_map(|(i, &v)| {
                    let j = i as isize + lag;
                    (j >= 0 && (j as usize) < y.len()).then(|| v as f64 * y[j as usize] as f64)
                })
                .sum();
            (lag, c.abs())
        })
        .fold((from, 0.0), |a, b| if b.1 > a.1 { b } else { a })
        .0
}

#[test]
fn reported_latency_matches_the_direct_path() {
    let start = 12000;
    let burst = stereo(start + 2048, |n| {
        if n >= start {
            0.4 * noise_value(n)
        } else {
            0.0
        }
    });
    let mut input = burst.clone();
    input.resize(2 * 60000, 0.0);
    for effect in processed() {
        // These change the signal or the time axis; covered separately.
        if effect.category() == Category::Speed {
            continue;
        }
        let mut p = processor(&[effect]);
        let latency = p.latency();
        let out = run(&mut p, &input, 960, true);
        let found = lag(&left(&burst), &left(&out), latency, 300);
        // The wow of lo-fi and the measured responses move the peak a little.
        let tolerance = match effect {
            Lofi => 40,
            Surround => 4,
            // The way around the head.
            SixteenD => 6,
            _ => 3,
        };
        assert!(
            found.abs_diff(latency as isize) <= tolerance,
            "{}: reported {latency}, measured {found}",
            effect.key()
        );
        assert!(
            p.source_position(latency as u64 + 5000).abs_diff(5000) <= 1,
            "{}",
            effect.key()
        );
        assert!(
            out.len() / 2 >= input.len() / 2 + latency,
            "{}",
            effect.key()
        );
    }
}

/// `(key, speed)` for the length-changing effects.
const SPEEDS: [(Effect, f64); 7] = [
    (Nightcore, 1.25),
    (Daycore, 0.85),
    (Slowed, 0.85),
    (SuperSlowed, 0.70),
    (SpedUp, 1.25),
    (Tempo, 1.10),
    (SlowedReverb, 0.85),
];

#[test]
fn speed_effects_have_the_specified_duration() {
    let frames = 5 * 48000;
    let input = sine(frames, 440.0, 0.4);
    for (effect, speed) in SPEEDS {
        let mut p = processor(&[effect]);
        assert!((p.rate() - speed).abs() < 1e-12);
        let latency = p.latency();
        let mut out = Vec::new();
        for block in input.chunks(1920) {
            p.process(block, &mut out);
        }
        let before = out.len() / 2;
        p.flush(&mut out);
        let total = out.len() / 2;
        let content = (frames as f64 / speed).round() as usize + latency;
        assert!(before <= content, "{}", effect.key());
        if effect == SlowedReverb {
            assert!(total > content + 24000, "reverb tail is missing");
        } else {
            assert!(
                total >= content && total <= content + 3000,
                "{}: {total} vs {content}",
                effect.key()
            );
        }
        // Availability lag stays below half a second of input.
        assert!(content - before < 24000, "{}", effect.key());
    }
}

#[test]
fn speed_effects_keep_or_shift_pitch_as_specified() {
    let input = sine(3 * 48000, 440.0, 0.4);
    let cases = [
        (Nightcore, 550.0),
        (Daycore, 374.0),
        (Slowed, 440.0),
        (SuperSlowed, 440.0),
        (SpedUp, 440.0),
        (Tempo, 440.0),
        (Pitch, 440.0 * 2.0_f64.powf(2.0 / 12.0)),
    ];
    for (effect, expected) in cases {
        let out = left(&run(&mut processor(&[effect]), &input, 960, false));
        let section = &out[48000..48000 + 24000];
        let found = dominant(section, 300.0, 700.0);
        assert!(
            (found - expected).abs() <= 1.5,
            "{}: {found} != {expected}",
            effect.key()
        );
        let level = tone_level(section, found);
        assert!((0.3..0.5).contains(&level), "{}: {level}", effect.key());
    }
}

#[test]
fn speed_timeline_maps_events_to_source_time() {
    let starts = [48000_usize, 144_000];
    let input = stereo(4 * 48000, |n| {
        starts
            .iter()
            .find(|&&s| n >= s && n < s + 960)
            .map_or(0.0, |_| 1.4 * noise_value(n))
    });
    for (effect, speed) in SPEEDS {
        if effect == SlowedReverb {
            continue;
        }
        let mut p = processor(&[effect]);
        let out = left(&run(&mut p, &input, 960, true));
        for start in starts {
            let centre = start + 480;
            let expected = (centre as f64 / speed) as usize + p.latency();
            let window = expected - 6000..expected + 6000;
            let (mut weight, mut moment) = (0.0_f64, 0.0_f64);
            for i in window {
                let e = (out[i] as f64).powi(2);
                weight += e;
                moment += e * i as f64;
            }
            assert!(weight > 1.0, "{}: no event", effect.key());
            let centroid = (moment / weight) as u64;
            let source = p.source_position(centroid);
            assert!(
                source.abs_diff(centre as u64) < 1500,
                "{}: {source} vs {centre}",
                effect.key()
            );
        }
    }
}

/// Gain in dB of a stationary tone through one effect.
fn gain_db(effect: Effect, hz: f64, amplitude: f32, anti_phase: bool) -> f64 {
    let mut input = sine(48000, hz, amplitude);
    if anti_phase {
        input.iter_mut().skip(1).step_by(2).for_each(|s| *s = -*s);
    }
    let out = left(&run(&mut processor(&[effect]), &input, 960, false));
    20.0 * (tone_level(&out[24000..40000], hz) / amplitude as f64).log10()
}

#[test]
fn enhancement_frequency_responses() {
    // EN01: flat below the shelves, +7.5 dB far above them, 1 dB of headroom.
    assert!((gain_db(TrebleBoost, 100.0, 0.1, false) + 1.0).abs() < 0.1);
    let top = gain_db(TrebleBoost, 20000.0, 0.1, false);
    assert!((top - 6.5).abs() < 0.3, "{top}");
    // A pure 7 kHz tone is all band energy, so the de-esser cuts 4 dB from the
    // static response there.
    let ess = gain_db(TrebleBoost, 7000.0, 0.1, false);
    let reference = gain_db(TrebleBoost, 3500.0, 0.1, false);
    assert!(ess < reference + 0.5, "{ess} {reference}");

    // The bass stands out by 8 dB, and what lies above it is not muddied.
    let bass = gain_db(BassBoost, 50.0, 0.1, false);
    let high = gain_db(BassBoost, 5000.0, 0.1, false);
    assert!((7.0..9.0).contains(&(bass - high)), "{bass} {high}");
    assert!(gain_db(BassBoost, 320.0, 0.1, false) < high - 0.5);

    // EN03 static cuts and boosts.
    assert!(gain_db(Clarity, 260.0, 0.1, false) < -2.0);
    assert!(gain_db(Clarity, 18000.0, 0.1, false) > 1.5);

    // EN02: more presence and less boxiness in the middle, where voices are.
    let presence = gain_db(VocalBoost, 2800.0, 0.1, false);
    let boxiness = gain_db(VocalBoost, 280.0, 0.1, false);
    assert!((2.0..3.0).contains(&presence), "{presence}");
    assert!((-4.5..-3.0).contains(&boxiness), "{boxiness}");
    assert!((gain_db(VocalBoost, 280.0, 0.1, true) + 1.0).abs() < 0.1);
}

#[test]
fn stereo_effects() {
    let frames = 24000;
    let input: Vec<f32> = (0..frames)
        .flat_map(|n| [0.3 * noise_value(n), 0.3 * noise_value(n + 77777)])
        .collect();
    let get = |effect: Effect| {
        let mut p = processor(&[effect]);
        let latency = p.latency();
        let out = run(&mut p, &input, 960, false);
        (out, latency)
    };
    let check = |effect: Effect, expected: &dyn Fn(f32, f32) -> [f32; 2]| {
        let (out, latency) = get(effect);
        for n in 1000..frames - latency {
            let want = expected(input[2 * n], input[2 * n + 1]);
            for c in 0..2 {
                let got = out[2 * (n + latency) + c];
                assert!((got - want[c]).abs() < 1e-6, "{} at {n}", effect.key());
            }
        }
    };
    check(Swap, &|l, r| [r, l]);
    check(Mono, &|l, r| [0.5 * (l + r); 2]);
    check(Narrower, &|l, r| [0.75 * l + 0.25 * r, 0.25 * l + 0.75 * r]);
    // Wider, but the same in mono, and the bass stays in the middle.
    let (wide, _) = get(Widener);
    let trim = 10.0_f32.powf(-1.5 / 20.0);
    let latency = processor(&[Widener]).latency();
    for n in 1000..frames - latency {
        let mono = |x: &[f32], n: usize| x[2 * n] + x[2 * n + 1];
        assert!((mono(&wide, n + latency) - trim * mono(&input, n)).abs() < 1e-5);
    }
    let sides = gain_db(Widener, 3000.0, 0.1, true) - gain_db(Widener, 40.0, 0.1, true);
    assert!((5.0..7.0).contains(&sides), "{sides}");

    let centred = sine(24000, 800.0, 0.2);
    for (effect, louder) in [(LeftPan, 0), (RightPan, 1)] {
        let out = run(&mut processor(&[effect]), &centred, 960, false);
        let level = |c: usize| rms(&out[c..].iter().step_by(2).copied().collect::<Vec<_>>());
        assert!(level(louder) > 2.5 * level(1 - louder));
        // Constant power.
        let total = (level(0).powi(2) + level(1).powi(2)).sqrt();
        let reference = rms(&centred) * 2.0_f64.sqrt();
        assert!((total / reference - 1.0).abs() < 0.02);
        // An instrument on the other side moves over and is not lost.
        let mut far = sine(24000, 800.0, 0.2);
        far.iter_mut()
            .skip(louder)
            .step_by(2)
            .for_each(|v| *v = 0.0);
        let out = run(&mut processor(&[effect]), &far, 960, false);
        assert!(rms(&out) > 0.7 * rms(&far), "{}", effect.key());
    }

    // ST01 keeps the mid signal and narrows low-frequency side content.
    let side = gain_db(Enhancer, 60.0, 0.2, true);
    assert!(side < -1.0, "{side}");
    assert!(gain_db(Enhancer, 60.0, 0.2, false).abs() < 0.05);
    assert!(gain_db(Enhancer, 5000.0, 0.2, true) > 0.5);
}

#[test]
fn panners_move_the_image_at_the_preset_rate() {
    let input = sine(48000 * 13, 600.0, 0.2);
    for (effect, period) in [(AutoPan, 5.0), (EightD, 12.5)] {
        let out = run(&mut processor(&[effect]), &input, 960, false);
        let level = |seconds: f64, channel: usize| {
            let start = (seconds * FS) as usize;
            let x: Vec<f32> = (start..start + 2400)
                .map(|n| out[2 * n + channel])
                .collect();
            rms(&x)
        };
        // A quarter period favours one side, three quarters the other.
        let a = (level(period / 4.0, 0), level(period / 4.0, 1));
        let b = (level(3.0 * period / 4.0, 0), level(3.0 * period / 4.0, 1));
        assert!(
            (a.0 - a.1) * (b.0 - b.1) < 0.0,
            "{}: {a:?} {b:?}",
            effect.key()
        );
        assert!((a.0 - a.1).abs() > 0.4 * a.0.max(a.1), "{}", effect.key());
    }
}

/// The legacy chain computed directly from the FFmpeg filter definitions.
#[test]
fn eight_d_reproduces_the_legacy_chain() {
    let frames = 48000;
    let input = stereo(frames, |n| 0.6 * noise_value(n));
    let mut p = processor(&[EightD]);
    let latency = p.latency();
    let out = run(&mut p, &input, 960, false);
    let pulsed = |n: usize, c: usize| {
        let offset = if c == 0 { 0.0 } else { 0.5 };
        let lfo = (std::f64::consts::TAU * (n as f64 * 0.08 / FS + offset)).sin() * 0.85;
        input[2 * n + c] as f64 * (lfo * 0.5 + 0.85 / 2.0 + (1.0 - 0.85))
    };
    for n in 0..frames - latency {
        for c in 0..2 {
            let echo = if n >= 1920 { pulsed(n - 1920, c) } else { 0.0 };
            let want = ((pulsed(n, c) * 0.8 + echo * 0.4) * 0.88).clamp(-1.0, 1.0);
            assert!((out[2 * (n + latency) + c] as f64 - want).abs() < 1e-6);
        }
    }
}

#[test]
fn reverbs_are_stable_and_decay() {
    let second = 48000;
    let burst = stereo(14 * second, |n| {
        if n < 4800 { 0.8 * noise_value(n) } else { 0.0 }
    });
    for effect in processed().filter(|e| e.category() == Category::Reverb) {
        if effect == Infinite {
            continue;
        }
        let out = left(&run(&mut processor(&[effect]), &burst, 960, false));
        let level = |a: usize, b: usize| rms(&out[a * second / 10..b * second / 10]);
        let early = level(1, 15);
        let late = level(120, 135);
        assert!(early > 1.0e-3, "{}: no reverb ({early})", effect.key());
        assert!(late < early * 0.05, "{}: {late} vs {early}", effect.key());
    }
}

#[test]
fn reverb_tail_lengths_follow_rt60_order() {
    let tail = |effect: Effect| {
        let mut p = processor(&[effect]);
        let mut input = stereo(4800, |n| 0.8 * noise_value(n));
        input.resize(2 * 9600, 0.0);
        let out = run(&mut p, &input, 960, true);
        out.len() / 2
    };
    let small = tail(SmallRoom);
    let chamber = tail(Chamber);
    let concert = tail(ConcertHall);
    let cathedral = tail(Cathedral);
    assert!(small < chamber && chamber < concert && concert < cathedral);
    // Bounded by the preset RT60.
    assert!(cathedral < 8 * 48000);
}

#[test]
fn infinite_reverb_holds_the_tail_while_frozen() {
    // Signal during capture, then silence: the tail stays through the freeze.
    let input = stereo(48000 * 10, |n| {
        if n < 48000 * 4 {
            0.3 * noise_value(n)
        } else {
            0.0
        }
    });
    let out = left(&run(&mut processor(&[Infinite]), &input, 960, false));
    let level = |s: f64| rms(&out[(s * FS) as usize..(s * FS) as usize + 24000]);
    let (a, b) = (level(5.0), level(9.0));
    assert!(a > 1.0e-3, "{a}");
    assert!((b / a - 1.0).abs() < 0.25, "{a} {b}");
}

#[test]
fn fades_follow_track_position() {
    let duration = 20 * 48000;
    let input = stereo(duration, |_| 0.5);
    let mut p = processor(&[FadeIn, FadeOut]);
    assert_eq!(p.latency(), 0);
    p.set_track_duration(Some(duration as u64));
    let out = left(&run(&mut p, &input, 960, true));
    assert_eq!(out.len(), duration);
    assert!(out[0].abs() < 1e-6);
    assert!(
        (out[72000] - 0.25).abs() < 1e-3,
        "half way into the fade in"
    );
    assert_eq!(out[5 * 48000], 0.5);
    assert!((out[duration - 120_000] - 0.25).abs() < 1e-3);
    assert!(out[duration - 1].abs() < 1e-6);
    // Seeking past the fade-in does not fade in again.
    p.seek(10 * 48000);
    let out = left(&run(&mut p, &input[..9600], 960, false));
    assert_eq!(out[0], 0.5);
}

#[test]
fn transition_mixer_crossfades_and_compensates() {
    assert!(TransitionMixer::new(SmartMix).is_none());
    assert!(TransitionMixer::new(FadeIn).is_none());
    for (effect, seconds) in [(Crossfade, 5), (Smooth, 8)] {
        let mut mixer = TransitionMixer::new(effect).unwrap();
        let length = mixer.length_frames();
        assert_eq!(length, seconds * 48000);
        let tail = sine(length + 4800, 300.0, 0.4);
        let head = sine(length + 4800, 1100.0, 0.4);
        let mut out = Vec::new();
        for (a, b) in tail.chunks(1920).zip(head.chunks(1920)) {
            mixer.mix(a, b, &mut out);
        }
        assert!(mixer.is_done());
        let out = left(&out);
        let level = |at: usize, hz: f64| tone_level(&out[at..at + 4800], hz);
        assert!((level(0, 300.0) - 0.4).abs() < 0.01);
        assert!(level(0, 1100.0) < 0.02);
        let half = length / 2 - 2400;
        let expected = 0.4 * std::f64::consts::FRAC_1_SQRT_2;
        assert!((level(half, 300.0) - expected).abs() < 0.02);
        assert!((level(half, 1100.0) - expected).abs() < 0.02);
        assert!((level(length, 1100.0) - 0.4).abs() < 0.01);
    }
    // Identical signals: equal power would add 3 dB; the compensation does not.
    let mut smooth = TransitionMixer::new(Smooth).unwrap();
    let mut plain = TransitionMixer::new(Crossfade).unwrap();
    let measure = |mixer: &mut TransitionMixer| {
        let x = sine(mixer.length_frames(), 400.0, 0.4);
        let mut out = Vec::new();
        mixer.mix(&x, &x, &mut out);
        let half = mixer.length_frames() / 2;
        tone_level(&left(&out)[half - 2400..half + 2400], 400.0)
    };
    assert!((measure(&mut smooth) - 0.4).abs() < 0.01);
    assert!((measure(&mut plain) - 0.4 * std::f64::consts::SQRT_2).abs() < 0.01);
}

/// Level of the wide-band parts of `out` against `reference`, in dB.
fn level_db(out: &[f32], reference: &[f32]) -> f64 {
    20.0 * (rms(out) / rms(reference)).log10()
}

#[test]
fn voices_keep_their_colour_in_spatial_effects() {
    for effect in [ThreeD, Surround] {
        let gains: Vec<f64> = (0..36)
            .map(|step| 120.0 * 2.0_f64.powf(f64::from(step) / 6.0))
            .map(|hz| gain_db(effect, hz, 0.1, false))
            .collect();
        // Reflections ripple a little; averaged over an octave nothing is left.
        let octave: Vec<f64> = gains
            .windows(6)
            .map(|w| w.iter().sum::<f64>() / 6.0)
            .collect();
        let (low, high) = octave
            .iter()
            .fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(high - low < 4.0, "{}: {low:.1} to {high:.1}", effect.key());
    }
}

#[test]
fn effects_are_about_as_loud_as_the_music() {
    // Noise that falls towards the treble as music does.
    let mut state = [0.0_f32; 2];
    let input: Vec<f32> = (0..3 * 48000)
        .flat_map(|n| {
            let middle = noise_value(n);
            for (c, v) in state.iter_mut().enumerate() {
                let x = middle + 0.4 * noise_value(n + 777_777 * (c + 1));
                *v += 0.06 * (x - *v);
            }
            state.map(|v| 0.5 * v)
        })
        .collect();
    for effect in processed() {
        // The echo of 8D is quieter by design, and these two filter the noise.
        if matches!(effect, EightD | Lofi | Gated) {
            continue;
        }
        let out = run(&mut processor(&[effect]), &input, 960, false);
        let db = level_db(&out[96_000..], &input[96_000..]);
        assert!((-3.5..3.5).contains(&db), "{}: {db:.1} dB", effect.key());
    }
}

#[test]
fn changing_the_pitch_keeps_the_stereo_image() {
    let input: Vec<f32> = (0..3 * 48000)
        .flat_map(|n| {
            let t = n as f64 / FS;
            let tone = |hz: f64, phase: f64| (std::f64::consts::TAU * hz * t + phase).sin();
            let both = 0.2 * tone(440.0, 0.0) + 0.1 * tone(987.0, 0.0);
            [
                (both + 0.05 * tone(701.0, 0.0)) as f32,
                (both + 0.05 * tone(1163.0, 0.0)) as f32,
            ]
        })
        .collect();
    let correlation = |x: &[f32]| {
        let (mut both, mut left, mut right) = (0.0_f64, 0.0_f64, 0.0_f64);
        for f in x.as_chunks::<2>().0 {
            both += f64::from(f[0]) * f64::from(f[1]);
            left += f64::from(f[0]).powi(2);
            right += f64::from(f[1]).powi(2);
        }
        both / (left * right).sqrt()
    };
    let before = correlation(&input);
    for effect in [Pitch, Slowed, SpedUp] {
        let out = run(&mut processor(&[effect]), &input, 960, false);
        let after = correlation(&out[48_000..]);
        assert!((after - before).abs() < 0.03, "{}: {after}", effect.key());
    }
}

#[test]
fn vocal_boost_makes_room_for_the_voice() {
    // A voice in the middle, a guitar at the sides in the same range.
    let input: Vec<f32> = (0..3 * 48000)
        .flat_map(|n| {
            let tone = |hz: f64| (std::f64::consts::TAU * hz * n as f64 / FS).sin() as f32;
            let (voice, guitar) = (0.2 * tone(1000.0), 0.1 * tone(1400.0));
            [voice + guitar, voice - guitar]
        })
        .collect();
    let out = run(&mut processor(&[VocalBoost]), &input, 960, false);
    let level = |x: &[f32], hz: f64| tone_level(&left(x)[48_000..144_000], hz);
    let gain = |hz: f64| 20.0 * (level(&out, hz) / level(&input, hz)).log10();
    let (voice, guitar) = (gain(1000.0), gain(1400.0));
    assert!(voice - guitar > 4.0, "{voice:.1} {guitar:.1}");
}

#[test]
fn noise_reduction_takes_the_hiss_and_leaves_the_music() {
    let seconds = 14;
    // Notes of half a second with pauses, as an old recording would have.
    let music = stereo(seconds * 48000, |n| {
        let t = n % 36_000;
        if t >= 24_000 {
            return 0.0;
        }
        let fade = (t.min(24_000 - t) as f32 / 2_400.0).min(1.0);
        let tone = |hz: f64| (std::f64::consts::TAU * hz * n as f64 / FS).sin() as f32;
        fade * (0.12 * tone(440.0) + 0.06 * tone(1320.0) + 0.03 * tone(3520.0))
    });
    // About -48 dBFS.
    let noisy: Vec<f32> = music
        .iter()
        .enumerate()
        .map(|(i, v)| v + 0.014 * noise_value(i + 5_000_000))
        .collect();
    let mut p = processor(&[Denoise]);
    let latency = 2 * p.latency();
    let out = run(&mut p, &noisy, 960, false);
    let clean = run(&mut processor(&[Denoise]), &music, 960, false);
    let settled = 10 * 2 * 48_000;
    let error = |x: &[f32], range: &dyn Fn(usize) -> bool| -> f64 {
        let kept: Vec<f32> = (settled..x.len() - latency)
            .filter(|&i| range(i / 2 % 36_000))
            .map(|i| x[i + latency] - music[i])
            .collect();
        rms(&kept)
    };
    let hiss = rms(&noisy[2 * 24_500..2 * 35_500]);
    let pause = |n: usize| (27_000..33_000).contains(&n);
    let left_over = 20.0 * (error(&out, &pause) / hiss).log10();
    assert!(left_over < -15.0, "{left_over:.1} dB");
    let changed = 20.0 * (error(&clean, &|_| true) / rms(&music)).log10();
    assert!(changed < -35.0, "{changed:.1} dB");
    // While a note plays the hiss goes down too, and the note does not.
    let playing = |n: usize| (4_000..20_000).contains(&n);
    let during = 20.0 * (error(&out, &playing) / hiss).log10();
    assert!(during < -6.0, "{during:.1} dB");
}

#[test]
fn sixteen_d_moves_the_middle_and_the_rest_apart() {
    let balance = |out: &[f32], from: usize| {
        let part = &out[2 * from..2 * (from + 24_000)];
        let ear = |c: usize| {
            let x: Vec<f32> = part.iter().skip(c).step_by(2).copied().collect();
            rms(&x)
        };
        20.0 * (ear(1) / ear(0)).log10()
    };
    let turn = (FS / 0.07) as usize;
    let middle = stereo(turn, |n| 0.3 * noise_value(n));
    let sides: Vec<f32> = middle
        .as_chunks::<2>()
        .0
        .iter()
        .flat_map(|f| [f[0], 0.0])
        .collect();
    let quarter = turn / 4 - 12_000;
    let middle = run(&mut processor(&[SixteenD]), &middle, 960, false);
    assert!(balance(&middle, quarter) > 3.0, "to the right first");
    assert!(balance(&middle, 3 * turn / 4 - 12_000) < -3.0, "then left");
    // A sound of the left channel starts there.
    let sides = run(&mut processor(&[SixteenD]), &sides, 960, false);
    assert!(balance(&sides, 0) < -1.0, "{}", balance(&sides, 0));
}

/// Regression: 8D cut off whatever an effect before it had lifted above full
/// scale, instead of leaving that to the limiter.
#[test]
fn eight_d_does_not_distort_what_was_boosted() {
    // Three periods in the echo of 40 ms, which then adds to it.
    let hz = 75.0;
    let input = sine(48_000 * 4, hz, 0.75);
    let out = left(&run(
        &mut processor(&[BassBoost, EightD]),
        &input,
        960,
        false,
    ));
    // The left side is loudest after a quarter of the turn of 12.5 s.
    let part = &out[48_000 * 13 / 5..48_000 * 18 / 5];
    let level = |hz: f64| {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, x) in part.iter().enumerate() {
            let turn = std::f64::consts::TAU * hz * n as f64 / FS;
            re += f64::from(*x) * turn.cos();
            im += f64::from(*x) * turn.sin();
        }
        (re * re + im * im).sqrt()
    };
    let third = 20.0 * (level(3.0 * hz) / level(hz)).log10();
    assert!(third < -40.0, "third harmonic at {third:.1} dB");
}

/// Any two that are allowed together leave music that is about as loud.
#[test]
fn effects_that_go_together_do_not_run_away() {
    let mut state = [0.0_f32; 2];
    let input: Vec<f32> = (0..2 * 48_000)
        .flat_map(|n| {
            for (c, v) in state.iter_mut().enumerate() {
                let x = noise_value(n) + 0.4 * noise_value(n + 777_777 * (c + 1));
                *v += 0.06 * (x - *v);
            }
            state.map(|v| 0.5 * v)
        })
        .collect();
    let all: Vec<Effect> = processed().collect();
    for (n, &a) in all.iter().enumerate() {
        for &b in &all[n + 1..] {
            if a.conflicts_with(b) || [a, b].iter().any(|e| matches!(e, Lofi | Gated)) {
                continue;
            }
            let out = run(&mut processor(&[a, b]), &input, 960, false);
            let db = level_db(&out[48_000..], &input[48_000..]);
            let what = format!("{} and {}: {db:.1} dB", a.key(), b.key());
            assert!(
                out.iter().all(|v| v.is_finite() && v.abs() <= 1.0),
                "{what}"
            );
            assert!((-9.0..7.0).contains(&db), "{what}");
        }
    }
}
