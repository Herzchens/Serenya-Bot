//! Smart Mix: analyse both tracks, match the tempo of the
//! incoming one, and start it on a downbeat of the playing one.

use std::time::Duration;

use serenya_audio::{AudioError, Cuts, Mixer, Prepared};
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
/// How much of the end of the playing track is looked at for where its music
/// ends, and how much of it may be left out for that.
const ENDING_S: f64 = 40.0;
const LEFT_OUT_S: f64 = 30.0;
/// How much earlier than [`ROOM`] requires that has to be known.
pub(super) const EARLIER: Duration = Duration::from_secs(LEFT_OUT_S as u64);
/// This far below the loudest part of the ending the music is over, and this
/// far below nothing is heard at all.
const FADED_DB: f64 = 12.0;
const SILENT_DB: f64 = 45.0;
/// A longer quiet part is not a fade-out but part of the song.
const FADE_S: f64 = 20.0;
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

/// What is heard before the mix is planned.
#[derive(Default)]
pub(super) struct Around {
    /// The start of the incoming track, and where that is in its source.
    pub incoming: Option<Analysis>,
    pub from: Duration,
    /// Where the music of the outgoing one ends, if not with the track.
    pub ends: Option<Duration>,
}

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

/// When an overlap is over: its middle, where both tracks are as loud, belongs
/// where the music ends, as far as the track lasts.
pub(super) fn over_s(music_ends_s: Option<f64>, overlap_s: f64, duration_s: f64) -> f64 {
    music_ends_s.map_or(duration_s, |end| (end + overlap_s / 2.0).min(duration_s))
}

/// The outgoing track as it is heard: its downbeat, its length, a position on
/// the reader's 20 ms grid, and where the music is over before the track is.
/// `None` when the tracks cannot be beat matched.
pub(super) fn align(
    outgoing: &Analysis,
    incoming: &Analysis,
    music_ends_s: Option<f64>,
    duration_s: f64,
    now_s: f64,
) -> Option<Alignment> {
    let plan = smart_plan(outgoing, incoming)?;
    let bar = 4.0 * outgoing.beat_s();
    let end_s = over_s(music_ends_s, plan.overlap_s, duration_s);
    let latest = end_s - plan.overlap_s - 0.2;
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

/// Analyses the start of a track not yet played, opened at `from`, and rewinds it. After an error
/// the pipeline is not at its start and must not be played.
pub(super) async fn listen(
    pipeline: &Prepared,
    from: Duration,
) -> Result<Option<Analysis>, AudioError> {
    if !pipeline.seekable() {
        return Ok(None);
    }
    let mut analyzer = TrackAnalyzer::from_start();
    let read = pipeline.read_ahead(AHEAD, |samples| analyzer.push(samples));
    // What was heard until then is analysed all the same.
    let _ = tokio::time::timeout(LISTEN_LIMIT, read).await;
    pipeline.seek(from).await?;
    Ok(analyzer.finish())
}

/// Levels of the end of a track, half a second each.
#[derive(Default)]
struct Ending {
    levels: Vec<f64>,
    sum: f64,
    filled: usize,
}

impl Ending {
    const LEVEL_S: f64 = 0.5;
    const LEVEL: usize = SAMPLE_RATE as usize / 2;
    /// Levels looked at together, so that a pause between two beats is no end.
    const TOGETHER: usize = 3;

    fn push(&mut self, interleaved: &[f32]) {
        for [l, r] in interleaved.as_chunks::<2>().0 {
            self.sum += f64::from(l * l + r * r);
            self.filled += 1;
            if self.filled == Self::LEVEL {
                self.levels.push(self.sum / Self::LEVEL as f64);
                (self.sum, self.filled) = (0.0, 0);
            }
        }
    }

    /// Where the music of a track of `duration_s` ends, whose audio was pushed
    /// from `from_s` on. `None` when that is its end or cannot be told.
    fn at_s(&self, from_s: f64, duration_s: f64) -> Option<f64> {
        let heard_s = self.levels.len() as f64 * Self::LEVEL_S;
        if from_s + heard_s < duration_s - 5.0 {
            return None;
        }
        let parts = self.levels.windows(Self::TOGETHER);
        let parts: Vec<f64> = parts.map(|part| part.iter().sum()).collect();
        let loudest = parts.iter().copied().reduce(f64::max)?;
        let last_above = |db: f64| {
            let over = loudest * 10.0_f64.powf(-db / 10.0);
            let last = parts.iter().rposition(|part| *part > over)?;
            Some(from_s + (last + Self::TOGETHER) as f64 * Self::LEVEL_S)
        };
        let end_s = last_above(FADED_DB)?;
        let quiet_s = last_above(SILENT_DB)? - end_s;
        let left_out = Self::LEVEL_S..=LEFT_OUT_S;
        let is_over = quiet_s <= FADE_S && left_out.contains(&(duration_s - end_s));
        is_over.then_some(end_s)
    }
}

/// Where the music of a track ends, if it fades out or falls silent before the
/// track does. `pipeline` is one of its own, opened for this, without `cuts`.
pub(super) async fn ending(
    pipeline: &Prepared,
    duration: Duration,
    cuts: &Cuts,
) -> Option<Duration> {
    // Counted in what is heard, as if nothing had been cut out.
    let heard = duration.saturating_sub(cuts.total(duration));
    let listened = heard.min(Duration::from_secs_f64(ENDING_S));
    let from_s = (heard - listened).as_secs_f64();
    if !pipeline.seekable() {
        return None;
    }
    let mut ending = Ending::default();
    let listen = async {
        pipeline.seek(cuts.before(duration, listened)).await.ok()?;
        let frames = 2 * ENDING_S as usize * SAMPLE_RATE as usize;
        pipeline.read_ahead(frames, |s| ending.push(s)).await;
        Some(())
    };
    tokio::time::timeout(LISTEN_LIMIT, listen).await.ok()??;
    let end = Duration::from_secs_f64(ending.at_s(from_s, heard.as_secs_f64())?);
    Some(cuts.before(duration, heard.saturating_sub(end)))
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

/// Cues `pipeline` for the mix where the music ends, or at the end of the track
/// when that is too near by now. `None` leaves it untouched at its start, or
/// rewound to it. After an error it is somewhere else and must not be played.
pub(super) async fn plan(
    heard: Option<Heard>,
    around: Around,
    pipeline: &Prepared,
    control: &FilterControl,
    budget: &Budget,
    duration: Duration,
    now: impl Fn() -> Duration,
) -> Result<Option<Planned>, AudioError> {
    let Some((heard, incoming)) = heard.zip(around.incoming) else {
        return Ok(None);
    };
    // Beats and overlaps are timed as they are heard, positions in the track.
    // `speeds` leads from the one to the other.
    let speeds = (heard.speed, control.speed());
    let mut outgoing = heard.analysis;
    outgoing.downbeat_s /= speeds.0;
    // The end of the file when that of the music is too near by now.
    let as_heard = |at: Duration| at.as_secs_f64() / speeds.0;
    let (ends_s, duration_s) = (around.ends.map(as_heard), as_heard(duration));
    let at = |end_s| align(&outgoing, &incoming, end_s, duration_s, as_heard(now()));
    let Some(alignment) = at(ends_s).or_else(|| at(None)) else {
        return Ok(None);
    };
    let rate = f64::from(SAMPLE_RATE);
    if (alignment.stretch - 1.0).abs() > SAME_TEMPO {
        // The host has no processing time to spare for it.
        let Ok(reservation) = budget.try_reserve(BEAT_STRETCH_UNITS) else {
            return Ok(None);
        };
        let boundary = alignment.overlap_s * alignment.stretch * speeds.1 * rate;
        let boundary = boundary.round() as u64;
        control.stretch(BeatStretch::new(alignment.stretch, boundary), reservation);
    }
    let start = around.from + Duration::from_secs_f64(alignment.start_s * speeds.1);
    if let Err(error) = pipeline.seek(start).await {
        tracing::debug!(%error, "cannot go to where the mix starts");
        // A jump back also removes the stretch.
        pipeline.seek(around.from).await?;
        return Ok(None);
    }
    let frames = (alignment.overlap_s * rate).round() as usize;
    Ok(Some(Planned {
        at: Duration::from_secs_f64(alignment.at_s * speeds.0),
        mixer: Box::new(Blend(SmartMixer::new(frames, alignment.gain))),
    }))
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
        let a = align(&outgoing, &incoming, None, 200.0, 178.0).unwrap();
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

    /// Regression: the overlap was over where the music ends, so the next track
    /// was as loud as one that does not fade out while that still played on.
    #[test]
    fn the_music_ends_in_the_middle_of_the_overlap() {
        let (outgoing, incoming) = (analysis(120.0, 0.0, -14.0), analysis(120.0, 0.0, -14.0));
        let middle = |ends_s, duration_s| {
            let a = align(&outgoing, &incoming, ends_s, duration_s, 100.0).unwrap();
            assert!(a.at_s + a.overlap_s < duration_s);
            a.at_s + a.overlap_s / 2.0
        };
        // To the bar, which lasts two seconds.
        assert!((184.0 - middle(Some(184.0), 200.0)).abs() <= 2.3);
        assert!(middle(Some(184.0), 200.0) > 181.9);
        // Hardly anything is left after the music: as late as possible.
        assert!((middle(Some(198.0), 200.0) - middle(None, 200.0)).abs() < 1e-9);
    }

    /// `level` gives the amplitude at a second of the ending.
    fn ends_at(level: impl Fn(f64) -> f32) -> Option<f64> {
        let mut ending = Ending::default();
        for n in 0..40 * 100 {
            let v = level(f64::from(n) / 100.0);
            ending.push(&[v; 2 * SAMPLE_RATE as usize / 100]);
        }
        ending.at_s(160.0, 200.0)
    }

    #[test]
    fn the_music_ends_where_it_fades_or_falls_silent() {
        // 3 dB a second from the 20th second on.
        let faded = ends_at(|t| 0.3 * 10.0_f32.powf(-3.0 * (t as f32 - 20.0).max(0.0) / 20.0));
        assert!((183.0..186.0).contains(&faded.unwrap()), "{faded:?}");
        let silent = ends_at(|t| if t < 33.0 { 0.3 } else { 0.0 });
        assert!((193.0..=194.5).contains(&silent.unwrap()), "{silent:?}");
        let long = ends_at(|t| if t < 13.0 { 0.3 } else { 0.0 });
        assert!((173.0..=174.5).contains(&long.unwrap()), "{long:?}");
        // Pauses, and a track that is as loud as before to its end.
        assert_eq!(ends_at(|t| if t % 1.0 < 0.3 { 0.3 } else { 0.0 }), None);
    }

    #[test]
    fn a_long_quiet_part_belongs_to_the_song() {
        assert_eq!(ends_at(|t| if t < 15.0 { 0.3 } else { 0.03 }), None);
        assert_eq!(ends_at(|_| 0.0), None);
        // Nothing is known of an end that was not heard.
        let mut ending = Ending::default();
        ending.push(&[0.3; 20 * SAMPLE_RATE as usize]);
        assert_eq!(ending.at_s(160.0, 200.0), None);
    }

    #[test]
    fn a_rounding_error_does_not_skip_a_bar_of_the_incoming_track() {
        let outgoing = analysis(120.0, 48.000_02, -14.0);
        let incoming = analysis(120.0, 0.0, -14.0);
        let a = align(&outgoing, &incoming, None, 70.0, 48.06).unwrap();
        assert!(a.start_s < CHUNK_S, "{}", a.start_s);
    }

    #[test]
    fn there_is_no_plan_without_notice_or_matching_tempo() {
        let outgoing = analysis(120.0, 150.5, -14.0);
        assert_eq!(
            align(&outgoing, &analysis(120.0, 0.0, -14.0), None, 200.0, 190.0),
            None
        );
        assert_eq!(
            align(&outgoing, &analysis(140.0, 0.0, -14.0), None, 200.0, 100.0),
            None
        );
    }
}
