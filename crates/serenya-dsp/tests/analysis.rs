//! Tempo, downbeat, loudness and the Smart Mix plan against signals whose
//! answers are known. How well real music is analysed is not covered.

use serenya_dsp::{Analysis, Bar, TrackAnalyzer, smart_plan};
use serenya_testkit::dsp::{FS, noise_value, sine, stereo};

/// A 4/4 beat: a click on every beat and a kick on the first of each bar,
/// starting at `first` seconds, over a little noise.
fn drums(seconds: f64, bpm: f64, first: f64) -> Vec<f32> {
    let beat = 60.0 / bpm;
    stereo((seconds * FS) as usize, |n| {
        let t = n as f64 / FS - first;
        let mut x = 0.01 * noise_value(n);
        if t >= 0.0 {
            let since = t.rem_euclid(beat);
            let index = (t / beat).floor() as u64;
            if since < 0.03 {
                x += noise_value(n) * (-since / 0.008).exp() as f32;
                if index.is_multiple_of(4) {
                    x += 0.8 * (std::f64::consts::TAU * 60.0 * since).sin() as f32;
                }
            }
        }
        x
    })
}

fn analyse(audio: &[f32]) -> Option<Analysis> {
    let mut analyzer = TrackAnalyzer::new();
    // Block boundaries must not matter.
    for block in audio.chunks(2 * 961) {
        analyzer.push(block);
    }
    analyzer.finish()
}

/// Distance from `time` to the nearest downbeat of the grid.
fn off_grid(time: f64, first: f64, bar: f64) -> f64 {
    let rest = (time - first).rem_euclid(bar);
    rest.min(bar - rest)
}

#[test]
fn tempo_and_downbeat_of_a_drum_pattern() {
    for (bpm, first) in [
        (87.0, 0.40),
        (100.0, 0.0),
        (120.0, 0.73),
        (128.0, 1.10),
        (150.0, 0.25),
    ] {
        let found = analyse(&drums(24.0, bpm, first)).expect("a result");
        assert!((found.bpm / bpm - 1.0).abs() < 0.005, "{bpm}: {found:?}");
        assert!(found.confidence > 0.5, "{bpm}: {found:?}");
        let error = off_grid(found.downbeat_s, first, 240.0 / bpm);
        assert!(error < 0.04, "{bpm} at {first}: off by {error}, {found:?}");
    }
}

#[test]
fn long_input_keeps_the_latest_window_and_absolute_time() {
    let (bpm, first) = (124.0, 0.5);
    let found = analyse(&drums(75.0, bpm, first)).unwrap();
    assert!(found.downbeat_s > 40.0, "{found:?}");
    assert!(
        off_grid(found.downbeat_s, first, 240.0 / bpm) < 0.04,
        "{found:?}"
    );
}

#[test]
fn noise_silence_and_short_input_give_no_usable_tempo() {
    let noise = stereo(24 * 48_000, noise_value);
    assert!(analyse(&noise).is_none_or(|a| a.confidence < 0.1));
    assert!(analyse(&vec![0.0; 2 * 24 * 48_000]).is_none());
    assert!(analyse(&drums(3.0, 120.0, 0.0)).is_none());
}

#[test]
fn loudness_matches_the_reference_tone() {
    // BS.1770: a full scale 997 Hz sine in both channels reads 0 LUFS.
    let mut analyzer = TrackAnalyzer::new();
    analyzer.push(&drums(12.0, 120.0, 0.0));
    let quiet = analyzer.finish().unwrap().lufs;
    let doubled: Vec<f32> = drums(12.0, 120.0, 0.0).iter().map(|v| v * 2.0).collect();
    let loud = analyse(&doubled).unwrap().lufs;
    assert!((loud - quiet - 6.02).abs() < 0.05, "{quiet} {loud}");
    // A tone with one onset per second still has a loudness.
    let tone: Vec<f32> = sine(12 * 48_000, 997.0, 1.0)
        .iter()
        .enumerate()
        .map(|(i, v)| if (i / 2) % 48_000 < 47_000 { *v } else { 0.0 })
        .collect();
    let lufs = analyse(&tone).expect("periodic gaps").lufs;
    assert!(lufs.abs() < 0.2, "{lufs}");
}

fn track(bpm: f64, confidence: f64, lufs: f64) -> Analysis {
    Analysis {
        bpm,
        confidence,
        downbeat_s: 0.0,
        bar: Bar::default(),
        lufs,
    }
}

#[test]
fn plan_folds_octaves_bounds_stretch_and_matches_loudness() {
    let plan = smart_plan(&track(128.0, 0.9, -10.0), &track(64.0, 0.9, -16.0)).unwrap();
    assert!((plan.stretch - 1.0).abs() < 1e-12);
    assert!((plan.overlap_s - 16.0 * 60.0 / 128.0).abs() < 1e-12);
    assert!((plan.gain_incoming - 10.0_f64.powf(6.0 / 20.0)).abs() < 1e-12);

    let plan = smart_plan(&track(120.0, 0.9, -30.0), &track(124.0, 0.9, -8.0)).unwrap();
    assert!((plan.stretch - 120.0 / 124.0).abs() < 1e-12);
    // Never more than 6 dB either way.
    assert!((plan.gain_incoming - 10.0_f64.powf(-6.0 / 20.0)).abs() < 1e-12);

    assert!(smart_plan(&track(120.0, 0.9, -10.0), &track(140.0, 0.9, -10.0)).is_none());
    assert!(smart_plan(&track(120.0, 0.19, -10.0), &track(120.0, 0.9, -10.0)).is_none());
    assert!(smart_plan(&track(120.0, 0.9, -10.0), &track(0.0, 0.9, -10.0)).is_none());
}

/// A soft kick on every beat, the third of the bar the loudest, a snare on two
/// and four, bells after every third sixteenth of the bar, and another chord
/// with every bar.
fn syncopated(seconds: f64, bpm: f64, first: f64, drums: f32, bells: f32) -> Vec<f32> {
    let beat = 60.0 / bpm;
    stereo((seconds * FS) as usize, |n| {
        let t = n as f64 / FS - first;
        if t < 0.0 {
            return 0.0;
        }
        let tone = |hz: f64, t: f64| (std::f64::consts::TAU * hz * t).sin() as f32;
        let fade = |since: f64, seconds: f64| (-since / seconds).exp() as f32;
        let index = (t / beat).floor() as u64;
        let since = t.rem_euclid(beat);
        let kick = if index % 4 == 2 { 0.3 } else { 0.15 };
        let snare = if index.is_multiple_of(2) { 0.0 } else { 0.1 };
        let bar = t.rem_euclid(4.0 * beat);
        let bell = (0..5)
            .map(|k| bar - f64::from(k) * 0.75 * beat)
            .filter(|since| *since >= 0.0)
            .fold(f64::MAX, f64::min);
        let chord = [220.0, 330.0, 1_900.0, 440.0][(index / 4 % 4) as usize];
        drums * kick * tone(55.0, since) * fade(since, 0.06)
            + drums * snare * noise_value(n) * fade(since, 0.03)
            + bells * noise_value(n) * fade(bell, 0.01)
            + 0.05 * tone(chord, t)
    })
}

#[test]
fn a_dotted_rhythm_is_not_taken_for_the_beat() {
    for bpm in [90.0, 96.0, 104.0] {
        let found = analyse(&syncopated(30.0, bpm, 0.0, 0.1, 0.6)).unwrap();
        let octaves = (found.bpm / bpm).log2();
        assert!((octaves - octaves.round()).abs() < 0.01, "{bpm}: {found:?}");
        assert!(found.confidence > 0.2, "{bpm}: {found:?}");
    }
}

#[test]
fn a_bar_starts_where_the_sound_changes_and_not_on_the_loudest_kick() {
    let (bpm, first) = (112.0, 0.6);
    let found = analyse(&syncopated(45.0, bpm, first, 1.0, 0.0)).unwrap();
    assert!((found.bpm / bpm - 1.0).abs() < 0.005, "{found:?}");
    let error = off_grid(found.downbeat_s, first, 240.0 / bpm);
    assert!(error < 0.04, "off by {error}, {found:?}");
}

#[test]
fn the_plan_puts_the_drums_of_both_tracks_together() {
    let kick = [0.5, -0.5, 0.5, -0.5];
    let snare = [-0.5, 0.5, -0.5, 0.5];
    let outgoing = Analysis {
        bar: Bar {
            low: kick,
            high: snare,
            change: [0.2, 0.0, -0.1, -0.1],
        },
        ..track(120.0, 0.9, -10.0)
    };
    // The bars of this one were counted from a snare.
    let incoming = Analysis {
        bar: Bar {
            low: snare,
            high: kick,
            change: [0.1, 0.0, -0.1, 0.0],
        },
        ..track(120.0, 0.9, -10.0)
    };
    let plan = smart_plan(&outgoing, &incoming).unwrap();
    assert_eq!(plan.outgoing_beat, 0);
    assert_eq!(plan.incoming_beat % 2, 1, "{plan:?}");
}
