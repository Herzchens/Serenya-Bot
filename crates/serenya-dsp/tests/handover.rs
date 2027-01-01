//! Stretch-then-source playback of an incoming track.

use serenya_dsp::BeatStretch;
use serenya_testkit::dsp::{noise_value, sine, stereo};

const SECOND: usize = 48_000;

fn run(stretch: &mut BeatStretch, input: &[f32]) -> Vec<f32> {
    let mut out = Vec::new();
    for block in input.chunks(1_920) {
        stretch.process(block, &mut out);
    }
    out
}

#[test]
fn continues_as_the_source_after_the_boundary() {
    let input = stereo(6 * SECOND, |n| 0.3 * noise_value(n));
    for speed in [0.94, 1.0, 1.06] {
        let mut stretch = BeatStretch::new(speed, 2 * SECOND as u64);
        let mut out = run(&mut stretch, &input);
        stretch.flush(&mut out);
        let switch = (2.0 * SECOND as f64 / speed).ceil() as usize;
        let expected = switch + 4 * SECOND;
        assert_eq!(out.len() / 2, expected, "speed {speed}");
        assert_eq!(&out[2 * switch..], &input[4 * SECOND..], "speed {speed}");
        assert_eq!(stretch.source_frame(switch as u64), 2 * SECOND as u64);
        assert_eq!(
            stretch.source_frame(switch as u64 + 100),
            2 * SECOND as u64 + 100
        );
    }
}

#[test]
fn changes_tempo_but_not_pitch_before_the_boundary() {
    let input = sine(6 * SECOND, 440.0, 0.4);
    let mut stretch = BeatStretch::new(1.05, 4 * SECOND as u64);
    let out = run(&mut stretch, &input);
    let left: Vec<f32> = out
        .iter()
        .step_by(2)
        .skip(SECOND)
        .take(SECOND)
        .copied()
        .collect();
    let crossings = left
        .windows(2)
        .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
        .count();
    assert!((437..=443).contains(&crossings), "{crossings} Hz");
    assert_eq!(stretch.source_frame(48_000), 50_400);
}

#[test]
fn a_track_that_ends_around_the_boundary_gets_no_silence() {
    let boundary = 2 * SECOND;
    for speed in [0.94, 1.0, 1.06] {
        let switch = (boundary as f64 / speed).ceil() as usize;
        for (frames, expected) in [
            (SECOND, (SECOND as f64 / speed).round() as usize),
            (boundary, switch),
            (boundary + 700, switch + 700),
        ] {
            let mut stretch = BeatStretch::new(speed, boundary as u64);
            let input = stereo(frames, |n| 0.3 * noise_value(n));
            let mut out = run(&mut stretch, &input);
            stretch.flush(&mut out);
            assert_eq!(out.len() / 2, expected, "{frames} frames at {speed}");
            assert_eq!(
                out.get(2 * switch..).unwrap_or_default(),
                input.get(2 * boundary..).unwrap_or_default()
            );
        }
    }
}
