//! The Smart Mix mixer against signals whose result is known.

use serenya_dsp::SmartMixer;
use serenya_testkit::dsp::{FS, noise_value, sine, stereo};

const SECOND: usize = 48_000;

fn mix(mixer: &mut SmartMixer, outgoing: &[f32], incoming: &[f32]) -> Vec<f32> {
    let mut out = Vec::new();
    for (a, b) in outgoing.chunks(1_920).zip(incoming.chunks(1_920)) {
        mixer.mix(a, b, &mut out);
    }
    out
}

fn rms(samples: &[f32]) -> f64 {
    let sum: f64 = samples.iter().map(|&v| f64::from(v).powi(2)).sum();
    (sum / samples.len() as f64).sqrt()
}

/// Left channel of the stretch between two points of a second.
fn part(signal: &[f32], from: f64, to: f64) -> &[f32] {
    &signal[(from * FS) as usize * 2..(to * FS) as usize * 2]
}

#[test]
fn identical_tracks_keep_their_level_in_every_band() {
    // Including both crossover frequencies.
    for hz in [40.0, 150.0, 1_000.0, 4_000.0, 12_000.0] {
        let tone = sine(4 * SECOND, hz, 0.3);
        let out = mix(&mut SmartMixer::new(4 * SECOND, 1.0), &tone, &tone);
        for start in [0.5, 1.75, 3.0] {
            let ratio = rms(part(&out, start, start + 0.5)) / rms(part(&tone, start, start + 0.5));
            assert!((ratio - 1.0).abs() < 0.03, "{hz} Hz at {start} s: {ratio}");
        }
    }
}

#[test]
fn starts_as_the_outgoing_and_ends_as_the_incoming_track() {
    let outgoing = sine(2 * SECOND, 330.0, 0.4);
    let incoming = stereo(2 * SECOND, |n| 0.3 * noise_value(n));
    let out = mix(&mut SmartMixer::new(SECOND, 1.5), &outgoing, &incoming);
    assert_eq!(out.len(), outgoing.len());
    // The band-split sum fades in and out over 20 ms (960 frames), so the
    // distance from the plain signal is bounded by how far that fade is.
    let end = 2 * SECOND;
    for frame in 0..48 {
        let bound = 1e-3 + frame as f32 / 960.0;
        for i in [2 * frame, 2 * frame + 1] {
            assert!((out[i] - outgoing[i]).abs() < bound, "start, frame {frame}");
            let last = end - 1 - i;
            assert!(
                (out[last] - incoming[last]).abs() < bound,
                "end, frame {frame}"
            );
        }
    }
    assert_eq!(&out[end..], &incoming[end..]);
}

#[test]
fn loudness_match_applies_early_and_is_released() {
    let silence = vec![0.0; 2 * 4 * SECOND];
    let tone = sine(4 * SECOND, 1_000.0, 0.2);
    let plain = mix(&mut SmartMixer::new(4 * SECOND, 1.0), &silence, &tone);
    let boosted = mix(&mut SmartMixer::new(4 * SECOND, 2.0), &silence, &tone);
    let ratio =
        |from: f64| rms(part(&boosted, from, from + 0.1)) / rms(part(&plain, from, from + 0.1));
    assert!((ratio(1.0) - 2.0).abs() < 0.05, "{}", ratio(1.0));
    assert!(
        (ratio(3.0) - 2.0_f64.powf(0.45)).abs() < 0.05,
        "{}",
        ratio(3.0)
    );
    assert!((ratio(3.89) - 1.0).abs() < 0.06, "{}", ratio(3.89));
}

#[test]
fn hostile_input_stays_finite_and_below_full_scale() {
    let bad = stereo(SECOND, |n| match n % 5 {
        0 => f32::NAN,
        1 => f32::INFINITY,
        2 => 40.0,
        3 => -40.0,
        _ => 1e-40,
    });
    let out = mix(&mut SmartMixer::new(SECOND / 2, 2.0), &bad, &bad);
    assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
}
