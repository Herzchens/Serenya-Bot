//! The experimental Smart Mix: analyse both tracks, match the tempo of the
//! incoming one, and start it on a downbeat of the playing one.

use std::time::Duration;

use serenya_audio::{Mixer, Prepared};
use serenya_dsp::{
    Analysis, BEAT_STRETCH_UNITS, BeatStretch, Budget, SAMPLE_RATE, SmartMixer, TrackAnalyzer,
    smart_plan,
};

use super::filters::{FilterControl, Heard};

/// How far before the end the mix is planned: the longest overlap (16 beats at
/// 60 BPM) and room to line it up.
pub(super) const ROOM: Duration = Duration::from_secs(22);
/// Shorter tracks would hardly be heard alone.
pub(super) const MIN_DURATION: Duration = Duration::from_secs(60);
/// How much of the incoming track is analysed, and how long that may take: a
/// slow source is judged by less rather than missing its cue.
const AHEAD: usize = 30 * SAMPLE_RATE as usize;
const LISTEN_LIMIT: Duration = Duration::from_secs(5);
/// Least time between planning and the first mixed frame, in seconds.
const NOTICE_S: f64 = 1.5;
/// Tempo differences below this are left as they are.
const SAME_TEMPO: f64 = 0.003;
/// One reader chunk, in seconds.
const CHUNK_S: f64 = 0.02;

/// Where and how the incoming track comes in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Alignment {
    /// Position of the outgoing track at which the overlap starts.
    pub at_s: f64,
    /// Position in the incoming track heard there.
    pub start_s: f64,
    pub stretch: f64,
    pub overlap_s: f64,
    pub gain: f64,
}

/// `outgoing.downbeat_s` is in track time, `now_s` a position of that track on
/// the reader's 20 ms grid. `None` when the tracks cannot be beat matched.
pub(super) fn align(
    outgoing: &Analysis,
    incoming: &Analysis,
    duration_s: f64,
    now_s: f64,
) -> Option<Alignment> {
    let plan = smart_plan(outgoing, incoming)?;
    let bar = 4.0 * outgoing.beat_s();
    let latest = duration_s - plan.overlap_s - 0.2;
    let first = outgoing.downbeat_s + plan.outgoing_beat as f64 * outgoing.beat_s();
    let downbeat = first + ((latest - first) / bar).floor() * bar;
    if downbeat < now_s + NOTICE_S {
        return None;
    }
    let at_s = now_s + ((downbeat - now_s) / CHUNK_S).round() * CHUNK_S;
    // The overlap starts on the grid, so the incoming track is offset by the
    // same amount, in its own time.
    let incoming_bar = 4.0 * incoming.beat_s();
    let first = incoming.downbeat_s + plan.incoming_beat as f64 * incoming.beat_s();
    let mut start_s = first.rem_euclid(incoming_bar) + (at_s - downbeat) * plan.stretch;
    // Within half a chunk of the start counts as the start itself.
    if start_s < -CHUNK_S / 2.0 {
        start_s += incoming_bar;
    }
    let start_s = start_s.max(0.0);
    Some(Alignment {
        at_s,
        start_s,
        stretch: plan.stretch,
        overlap_s: plan.overlap_s,
        gain: plan.gain_incoming,
    })
}

/// Analyses the start of a track not yet played and rewinds it.
pub(super) async fn listen(pipeline: &Prepared) -> Option<Analysis> {
    if !pipeline.seekable() {
        return None;
    }
    let mut analyzer = TrackAnalyzer::from_start();
    let read = pipeline.read_ahead(AHEAD, |samples| analyzer.push(samples));
    let _ = tokio::time::timeout(LISTEN_LIMIT, read).await;
    pipeline.seek(Duration::ZERO).await.ok()?;
    analyzer.finish()
}

struct Blend(SmartMixer);

impl Mixer for Blend {
    fn mix(&mut self, outgoing: &[f32], incoming: &[f32], out: &mut Vec<f32>) {
        self.0.mix(outgoing, incoming, out);
    }

    fn is_done(&self) -> bool {
        self.0.is_done()
    }
}

/// A planned overlap: splice `mixer` at `at`.
pub(super) struct Planned {
    pub at: Duration,
    pub mixer: Box<dyn Mixer>,
}

/// Cues `pipeline` for the mix. `None` leaves it untouched at its start, or
/// rewound to it.
pub(super) async fn plan(
    heard: Option<Heard>,
    incoming: Option<Analysis>,
    pipeline: &Prepared,
    control: &FilterControl,
    budget: &Budget,
    duration: Duration,
    now: impl Fn() -> Duration,
) -> Option<Planned> {
    let alignment = align(
        &heard?.analysis,
        &incoming?,
        duration.as_secs_f64(),
        now().as_secs_f64(),
    )?;
    let rate = f64::from(SAMPLE_RATE);
    if (alignment.stretch - 1.0).abs() > SAME_TEMPO {
        let reservation = budget.try_reserve(BEAT_STRETCH_UNITS).ok()?;
        let boundary = (alignment.overlap_s * alignment.stretch * rate).round() as u64;
        control.stretch(BeatStretch::new(alignment.stretch, boundary), reservation);
    }
    let start = Duration::from_secs_f64(alignment.start_s);
    if pipeline.seek(start).await.is_err() {
        // A jump back also removes the stretch.
        pipeline.seek(Duration::ZERO).await.ok();
        return None;
    }
    let frames = (alignment.overlap_s * rate).round() as usize;
    Some(Planned {
        at: Duration::from_secs_f64(alignment.at_s),
        mixer: Box::new(Blend(SmartMixer::new(frames, alignment.gain))),
    })
}

#[cfg(test)]
mod tests {
    use serenya_dsp::Bar;

    use super::*;

    fn analysis(bpm: f64, downbeat_s: f64, lufs: f64) -> Analysis {
        Analysis {
            bpm,
            confidence: 0.9,
            downbeat_s,
            bar: Bar::default(),
            lufs,
        }
    }

    #[test]
    fn the_overlap_starts_on_a_downbeat_of_both_tracks() {
        let outgoing = analysis(120.0, 150.5, -14.0);
        let incoming = analysis(125.0, 4.4, -14.0);
        let a = align(&outgoing, &incoming, 200.0, 178.0).unwrap();
        // 16 beats at 120 BPM; the last outgoing bar line that still fits.
        assert!((a.overlap_s - 8.0).abs() < 1e-9);
        assert!((a.at_s - 190.5).abs() < 0.011, "{}", a.at_s);
        assert!((a.stretch - 0.96).abs() < 1e-9);
        // The incoming track starts within 10 ms of its own bar line.
        let bar = 4.0 * 60.0 / 125.0;
        let off = (a.start_s - 4.4).rem_euclid(bar);
        assert!(off.min(bar - off) < 0.011, "{off}");
        assert!(a.start_s >= 0.0 && a.start_s < bar + 0.011);
    }

    #[test]
    fn a_rounding_error_does_not_skip_a_bar_of_the_incoming_track() {
        let outgoing = analysis(120.0, 48.000_02, -14.0);
        let incoming = analysis(120.0, 0.0, -14.0);
        let a = align(&outgoing, &incoming, 70.0, 48.06).unwrap();
        assert!(a.start_s < CHUNK_S, "{}", a.start_s);
    }

    #[test]
    fn there_is_no_plan_without_notice_or_matching_tempo() {
        let outgoing = analysis(120.0, 150.5, -14.0);
        assert_eq!(
            align(&outgoing, &analysis(120.0, 0.0, -14.0), 200.0, 190.0),
            None
        );
        assert_eq!(
            align(&outgoing, &analysis(140.0, 0.0, -14.0), 200.0, 100.0),
            None
        );
    }
}
