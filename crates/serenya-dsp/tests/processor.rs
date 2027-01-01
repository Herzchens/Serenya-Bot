//! Bypass, graph swapping, timeline continuity and pause.

use serenya_dsp::{Budget, Effect, Processor, Profile};
use serenya_testkit::dsp::*;

use Effect::*;

#[test]
fn empty_profile_is_a_bit_exact_bypass() {
    let input: Vec<f32> = (0..20000).map(|n| 2.5 * noise_value(n)).collect();
    let mut p = processor(&[]);
    assert_eq!(p.latency(), 0);
    let out = run(&mut p, &input, 333, true);
    assert_eq!(out, input);
}

/// Feeds a stream in blocks, switching profiles at the given block indices.
fn with_swaps(
    first: &[Effect],
    swaps: &[(usize, &[Effect])],
    input: &[f32],
) -> (Vec<f32>, Vec<u64>) {
    let mut p = processor(first);
    let mut out = Vec::new();
    let mut positions = Vec::new();
    for (i, block) in input.chunks(1920).enumerate() {
        if let Some((_, effects)) = swaps.iter().find(|s| s.0 == i) {
            p.swap(&profile(effects)).unwrap();
        }
        let before = p.output_frames();
        p.process(block, &mut out);
        positions.extend((before..p.output_frames()).map(|k| p.source_position(k)));
    }
    let before = p.output_frames();
    p.flush(&mut out);
    positions.extend((before..p.output_frames()).map(|k| p.source_position(k)));
    (out, positions)
}

#[test]
fn swaps_between_different_latencies_stay_aligned_by_source_time() {
    // Identical channels: swap and narrower are unity gain, with 63 samples of
    // limiter latency; the empty profile has none.
    let input = stereo(48000, |n| 0.4 * noise_value(n));
    let (out, positions) = with_swaps(&[], &[(5, &[Swap]), (20, &[]), (30, &[Narrower])], &input);
    assert_eq!(out.len() / 2, positions.len());
    for (k, &source) in positions.iter().enumerate().skip(100) {
        let source = source as usize;
        if source < 48000 {
            assert!(
                (out[2 * k] - input[2 * source]).abs() < 1e-5,
                "frame {k} source {source}"
            );
        }
    }
    // Source time never goes backwards and never skips.
    assert!(
        positions
            .windows(2)
            .all(|w| w[1] >= w[0] && w[1] - w[0] <= 1)
    );
    assert_eq!(*positions.last().unwrap(), 47999);
}

#[test]
fn swap_has_no_clicks() {
    let input = sine(96000, 220.0, 0.4);
    let sequences: [(&[Effect], &[Effect]); 5] = [
        (&[], &[BassBoost]),
        (&[Chamber], &[]),
        (&[Surround], &[Chamber]),
        (&[Nightcore], &[]),
        (&[], &[Slowed]),
    ];
    for (a, b) in sequences {
        let (out, _) = with_swaps(a, &[(20, b)], &input);
        let x = left(&out);
        // A 220 Hz sine moves at most 0.0115 per sample before processing.
        let jump = x[10000..x.len() - 20000]
            .windows(2)
            .fold(0.0_f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(jump < 0.06, "{a:?} -> {b:?}: {jump}");
    }
}

#[test]
fn swap_to_and_from_a_long_latency_graph() {
    let input = stereo(4 * 48000, |n| 0.4 * noise_value(n));
    let (out, positions) = with_swaps(&[], &[(40, &[Reverse]), (140, &[])], &input);
    assert_eq!(out.len() / 2, positions.len());
    assert!(
        positions
            .windows(2)
            .all(|w| w[1] >= w[0] && w[1] - w[0] <= 1)
    );
    // Nothing of the track is lost.
    assert_eq!(*positions.last().unwrap(), 4 * 48000 - 1);
    assert!(out.len() >= input.len());
}

#[test]
fn speed_swaps_keep_the_timeline_continuous() {
    let input = sine(3 * 48000, 330.0, 0.3);
    let (_, positions) = with_swaps(&[Nightcore], &[(20, &[Slowed]), (50, &[])], &input);
    for w in positions.windows(2) {
        assert!(
            w[1] + 4000 >= w[0] && w[1] <= w[0] + 4000,
            "jump {} -> {}",
            w[0],
            w[1]
        );
    }
    assert!(positions.last().unwrap().abs_diff(3 * 48000) < 2000);
}

#[test]
fn a_second_swap_during_a_crossfade_is_queued() {
    let input = sine(960, 440.0, 0.3);
    let mut p = processor(&[]);
    let mut out = Vec::new();
    p.process(&input, &mut out);
    p.swap(&profile(&[Chamber])).unwrap();
    assert!(p.is_swapping());
    p.swap(&profile(&[Mono])).unwrap();
    assert_eq!(*p.profile(), profile(&[Mono]));
    assert_eq!(p.latency(), 63);
    for _ in 0..20 {
        p.process(&input, &mut out);
    }
    assert!(!p.is_swapping());
    // Mono of a centred sine is the sine itself.
    let n = out.len() - 1920;
    let source = p.source_position((n / 2) as u64) as usize % 960;
    assert!((out[n] - input[2 * source]).abs() < 1e-4);
}

#[test]
fn transition_only_changes_do_not_rebuild_the_graph() {
    let mut p = processor(&[Chamber]);
    let mut out = Vec::new();
    p.process(&sine(960, 440.0, 0.3), &mut out);
    p.swap(&profile(&[Chamber, FadeOut])).unwrap();
    assert!(!p.is_swapping());
    p.swap(&Profile::new()).unwrap();
    assert!(p.is_swapping());
}

#[test]
fn flush_during_a_swap_terminates_and_keeps_the_programme() {
    let input = stereo(9600, |n| 0.4 * noise_value(n));
    for target in [&[Reverse][..], &[SuperSlowed][..], &[Cathedral][..]] {
        let mut p = processor(&[]);
        let mut out = Vec::new();
        p.process(&input, &mut out);
        p.swap(&profile(target)).unwrap();
        p.flush(&mut out);
        assert!(!p.is_swapping(), "{target:?}");
        assert!(out.len() >= input.len(), "{target:?}");
        assert!(out.len() < 2 * 48000 * 12);
    }
}

#[test]
fn compatible_effects_stack() {
    let all = [
        ThreeD, BassBoost, Widener, Chamber, Nightcore, FadeIn, FadeOut,
    ];
    let mut p = processor(&all);
    // Longer than both fades, and enough input to leave the fade-in behind.
    p.set_track_duration(Some(48000 * 60));
    let out = run(&mut p, &stereo(48000 * 4, noise_value), 960, true);
    assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 0.98));
    assert!(rms(&out) > 0.01);
}

#[test]
fn the_chosen_tempo_sets_the_length_across_the_whole_range() {
    for (hundredths, speed) in [(10_u16, 0.1_f64), (125, 1.25), (300, 3.0)] {
        let mut profile = serenya_dsp::Profile::new();
        profile.set_tempo(hundredths).unwrap();
        let budget = serenya_dsp::Budget::new(1_000);
        let mut processor = serenya_dsp::Processor::new(&profile, &budget).unwrap();
        let seconds = 4;
        let frames = 48_000 * seconds;
        let input: Vec<f32> = (0..frames * 2)
            .map(|i| ((i / 2) as f32 * 0.05).sin() * 0.3)
            .collect();
        let mut out = Vec::new();
        for chunk in input.chunks(1_920) {
            processor.process(chunk, &mut out);
        }
        processor.flush(&mut out);
        let produced = (out.len() / 2) as f64;
        let expected = frames as f64 / speed;
        assert!(
            (produced - expected).abs() < expected * 0.03 + 4_800.0,
            "{speed}: {produced} of {expected}"
        );
        assert!(
            out.iter().all(|s| s.is_finite() && s.abs() <= 1.0),
            "{speed}"
        );
    }
}

/// A new number for the tempo is a new speed, though the effect stays the same.
#[test]
fn another_tempo_is_heard_without_leaving_the_effect() {
    let tempo = |hundredths| {
        let mut profile = Profile::new();
        profile.set_tempo(hundredths).unwrap();
        profile
    };
    let second = vec![0.1; 2 * 48_000];
    let mut p = Processor::new(&tempo(30), &Budget::new(1000)).unwrap();
    let mut out = Vec::new();
    p.process(&second, &mut out);
    for (hundredths, speed) in [(50, 0.5), (200, 2.0), (30, 0.3)] {
        p.swap(&tempo(hundredths)).unwrap();
        assert_eq!(p.rate(), speed);
        // Long enough for the old graph to have been faded out.
        p.process(&second, &mut out);
        assert!(!p.is_swapping());
        out.clear();
        p.process(&second, &mut out);
        let played = out.len() as f64 / 2.0 / 48_000.0;
        assert!(
            (played - 1.0 / speed).abs() < 0.1 / speed,
            "{speed}: {played} s"
        );
    }
}

/// A change right before, in and right after the last sample of a packet, with
/// the next one following before the first is through.
#[test]
fn changes_around_the_edge_of_a_packet_lose_nothing() {
    let input = stereo(48_000, |n| 0.4 * noise_value(n));
    let kinds: [&[Effect]; 6] = [
        &[],
        &[Nightcore],
        &[SixteenD],
        &[Swap],
        &[SlowedReverb],
        &[ThreeD],
    ];
    for edge in [1, 2, 958, 959, 960, 961, 962, 1919, 1920, 1921] {
        for gap in [0, 1, 959, 960, 961] {
            for first in 0..kinds.len() {
                let what = format!("at {edge}, {gap} later, from {first}");
                let mut p = processor(kinds[first]);
                let mut out = Vec::new();
                let (start, rest) = input.split_at(2 * (9_600 + edge));
                let (between, rest) = rest.split_at(2 * gap);
                p.process(start, &mut out);
                p.swap(&profile(kinds[(first + 1) % kinds.len()])).unwrap();
                p.process(between, &mut out);
                p.swap(&profile(kinds[(first + 2) % kinds.len()])).unwrap();
                for block in rest.chunks(1_920) {
                    p.process(block, &mut out);
                }
                p.flush(&mut out);
                assert!(
                    out.iter().all(|s| s.is_finite() && s.abs() <= 1.0),
                    "{what}"
                );
                let frames = p.output_frames();
                assert_eq!(out.len() as u64 / 2, frames, "{what}");
                let mut last = 0;
                for frame in 0..frames {
                    let source = p.source_position(frame);
                    assert!(
                        source >= last && source - last <= 3,
                        "{what}: {last} to {source}"
                    );
                    last = source;
                }
                assert!(last + 480 >= 48_000, "{what}: ends at {last}");
            }
        }
    }
}

/// A changed volume starts the filters anew a moment before it is heard.
#[test]
fn what_sounds_otherwise_after_a_restart_says_so() {
    const LEAD: usize = 3840;
    let rate = 48_000;
    let mut low = 0.0;
    let input: Vec<f32> = (0..rate * 6)
        .flat_map(|n| {
            low += (noise_value(n) - low) * 0.1;
            let t = n as f32 / rate as f32;
            let beat = (1.0 - (t * 2.0).fract()).powi(4);
            let tone = |hz: f32| (t * hz * std::f32::consts::TAU).sin();
            let sample = low * beat + 0.15 * tone(220.0) + 0.1 * tone(1330.0);
            [sample * 0.8, sample * 0.7]
        })
        .collect();
    for effect in Effect::ALL {
        let heard = |from: usize| {
            let mut p = processor(&[effect]);
            p.set_track_duration(Some(200 * rate as u64));
            p.seek(from as u64);
            run(&mut p, &input[from * 2..], 960, true)
        };
        let from = rate * 337 / 100;
        let (whole, again) = (heard(0), heard(from));
        let shared = whole.len().min(again.len());
        let after = shared - LEAD * 3;
        let (whole, again) = (&whole[whole.len() - after..], &again[again.len() - after..]);
        let part = 0..9600;
        let energy: f32 = whole[part.clone()].iter().map(|s| s * s).sum();
        let pairs = whole[part.clone()].iter().zip(&again[part]);
        let error: f32 = pairs.map(|(a, b)| (a - b).powi(2)).sum();
        let ratio = 10.0 * (error / energy).log10();
        // What starts anew must not be heard, and nothing waits without need.
        // In between either is right.
        let remembers = effect.remembers();
        assert!(remembers || ratio < -25.0, "{effect:?}: {ratio} dB");
        assert!(!remembers || ratio > -30.0, "{effect:?}: {ratio} dB");
    }
}

#[test]
fn the_tail_goes_on_where_the_track_ended() {
    let track = stereo(96_000, |n| 0.5 * noise_value(n));
    let silence = vec![0.0; 2 * 48_000];
    for effect in [BassBoost, ThreeD, SmallRoom, Arena, Plate, Spring, Shimmer] {
        let flushed = run(&mut processor(&[effect]), &track, 960, true);
        // The same as if silence had followed the track.
        let mut endless = processor(&[effect]);
        let mut expected = run(&mut endless, &track, 960, false);
        endless.process(&silence, &mut expected);
        let length = flushed.len().min(expected.len());
        assert!(length > track.len(), "{effect:?}");
        assert!(flushed[..length] == expected[..length], "{effect:?}");
    }
}

#[test]
fn a_reset_forgets_where_the_last_track_began() {
    let mut p = processor(&[FadeIn]);
    p.set_track_start(480_000);
    p.reset();
    let out = run(&mut p, &vec![0.5; 2 * 96_000], 960, false);
    assert!(rms(&out) > 0.1, "{}", rms(&out));
}

#[test]
fn a_fast_tempo_does_not_cut_the_tail_short() {
    // Low notes stay the longest.
    let track = sine(96_000, 300.0, 0.9);
    let mut profile = profile(&[Cathedral]);
    profile.set_tempo(300).unwrap();
    let mut p = Processor::new(&profile, &Budget::new(u32::MAX)).unwrap();
    let out = run(&mut p, &track, 960, true);
    let tail = left(&out).split_off(96_000 / 3);
    // It may only end at its full length, seven seconds, or in silence.
    let last = rms(&tail[tail.len() - 4_800..]);
    assert!(
        tail.len() >= 7 * 48_000 || last < 1.0e-4,
        "{} frames, {last}",
        tail.len()
    );
}

#[test]
fn the_output_capacity_covers_every_tempo() {
    let input = sine(48_000, 440.0, 0.2);
    for tempo in [10, 50, 300] {
        let mut profile = Profile::new();
        profile.set_tempo(tempo).unwrap();
        let mut p = Processor::new(&profile, &Budget::new(u32::MAX)).unwrap();
        let mut out = Vec::new();
        p.process(&input, &mut out);
        let capacity = Processor::output_capacity(48_000);
        assert!(
            out.len() <= capacity,
            "{tempo}: {} of {capacity}",
            out.len()
        );
    }
}
