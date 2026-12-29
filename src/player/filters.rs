//! Runs a user's effect profile inside the audio pipeline.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serenya_dsp::{
    AdmissionError, Analysis, BeatStretch, Budget, Effect, Profile, Reservation, SAMPLE_RATE,
    TrackAnalyzer,
};
use tokio::sync::oneshot;

/// What Smart Mix knows about the audio heard so far.
#[derive(Clone, Copy, Debug)]
pub struct Heard {
    /// `downbeat_s` is a recent downbeat in track time.
    pub analysis: Analysis,
    /// Seconds of the track that are heard in one second.
    pub speed: f64,
}

struct Orders {
    /// The profile asked for last.
    asked: Profile,
    profile: Option<(Profile, oneshot::Sender<AdmissionError>)>,
    /// That profile waits until the pipeline has gone back to where it is to be
    /// heard.
    held: bool,
    analyse: Option<oneshot::Sender<Option<Heard>>>,
    end: Option<u64>,
    /// Takes effect at the next jump.
    stretch: Option<(BeatStretch, Reservation)>,
    /// The tempo is matched to another song since the last jump.
    matched: bool,
}

impl Default for Orders {
    fn default() -> Self {
        Self {
            asked: Profile::new(),
            profile: None,
            held: false,
            analyse: None,
            end: None,
            stretch: None,
            matched: false,
        }
    }
}

/// Hands changes to a running [`Filters`] without restarting audio.
#[derive(Clone, Default)]
pub struct FilterControl(Arc<Mutex<Orders>>);

impl FilterControl {
    fn orders(&self) -> MutexGuard<'_, Orders> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes effect with the next block. Answered only if there is no room for
    /// the profile, and what was heard until then stays.
    pub fn set(&self, profile: Profile) -> oneshot::Receiver<AdmissionError> {
        self.order(profile, false)
    }

    fn order(&self, profile: Profile, held: bool) -> oneshot::Receiver<AdmissionError> {
        let (refuse, refused) = oneshot::channel();
        let mut orders = self.orders();
        orders.asked = profile;
        orders.profile = Some((profile, refuse));
        orders.held = held;
        refused
    }

    /// [`set`](Self::set), but only when the pipeline releases it: to be
    /// followed by [`renew`](serenya_audio::PipelineHandle::renew).
    pub fn set_held(&self, profile: Profile) -> oneshot::Receiver<AdmissionError> {
        self.order(profile, true)
    }

    /// Whether the change to `next` may start everything anew where it is to be
    /// heard. That would also lose a tempo matched to the song before.
    pub fn may_restart(&self, next: &Profile) -> bool {
        let orders = self.orders();
        !orders.matched && orders.asked.restarts_unheard(next)
    }

    /// Seconds of the track that are heard in one second.
    pub fn speed(&self) -> f64 {
        self.orders().asked.speed()
    }

    /// Asks for the analysis; answered with the next block processed.
    pub fn analyse(&self) -> oneshot::Receiver<Option<Heard>> {
        let (reply, answer) = oneshot::channel();
        self.orders().analyse = Some(reply);
        answer
    }

    /// The track is over at frame `end`, which was not known when it began.
    pub fn end_at(&self, end: u64) {
        self.orders().end = Some(end);
    }

    /// Plays from the next jump on with a matched tempo.
    pub fn stretch(&self, stretch: BeatStretch, reservation: Reservation) {
        self.orders().stretch = Some((stretch, reservation));
    }
}

/// The DSP counts frames from its last restart, in track time; the pipeline
/// counts them from installation. This keeps both views consistent.
pub struct Filters {
    inner: serenya_dsp::Processor,
    control: FilterControl,
    /// Input and output frames since installation.
    fed: u64,
    produced: u64,
    /// Those counters, and the track frame, at the last restart.
    base_in: u64,
    base_out: u64,
    origin: u64,
    /// Listens to the output while Smart Mix is on.
    analyzer: Option<TrackAnalyzer>,
    /// Output frames the analyzer has not seen since the last restart.
    unheard: u64,
    stretch: Option<(BeatStretch, Reservation)>,
    stretched: Vec<f32>,
}

impl Filters {
    /// Reserves the profile's cost from `budget`. The track is heard from
    /// `start` to `duration`, in 48 kHz frames, and fades there.
    pub fn new(
        profile: &Profile,
        budget: &Budget,
        start: u64,
        duration: Option<u64>,
    ) -> Result<(Self, FilterControl), AdmissionError> {
        let mut inner = serenya_dsp::Processor::new(profile, budget)?;
        inner.set_track_start(start);
        inner.set_track_duration(duration);
        let control = FilterControl::default();
        control.orders().asked = *profile;
        let filters = Self {
            inner,
            control: control.clone(),
            fed: 0,
            produced: 0,
            base_in: 0,
            base_out: 0,
            origin: 0,
            analyzer: listener(profile),
            unheard: 0,
            stretch: None,
            stretched: Vec::new(),
        };
        Ok((filters, control))
    }

    /// The latest downbeat of the audio analysed, in track time.
    fn analysis(&self) -> Option<Heard> {
        let mut analysis = self.analyzer.as_ref()?.finish()?;
        let rate = f64::from(SAMPLE_RATE);
        let first = self.unheard as f64 / rate;
        let end = (self.produced - self.base_out) as f64 / rate;
        let bar = 4.0 * analysis.beat_s();
        let mut at = first + analysis.downbeat_s;
        at += ((end - at) / bar).floor().max(0.0) * bar;
        let frame = self.base_out + (at * rate).round() as u64;
        let track = self.origin + self.heard_source(frame).saturating_sub(self.base_in);
        analysis.downbeat_s = track as f64 / rate;
        let speed = self.inner.rate();
        Some(Heard { analysis, speed })
    }

    /// Input frame audible at `output_frame`, both since installation.
    fn heard_source(&self, output_frame: u64) -> u64 {
        let track = self
            .inner
            .source_position(output_frame.saturating_sub(self.base_out));
        let since = track.saturating_sub(self.origin);
        self.base_in
            + self
                .stretch
                .as_ref()
                .map_or(since, |(stretch, _)| stretch.source_frame(since))
    }
}

fn listener(profile: &Profile) -> Option<TrackAnalyzer> {
    profile.is_active(Effect::SmartMix).then(TrackAnalyzer::new)
}

impl serenya_audio::Processor for Filters {
    fn begin(&mut self, source_frame: u64) {
        self.inner.seek(source_frame);
        self.origin = source_frame;
        self.base_in = self.fed;
        self.base_out = self.produced;
        let mut orders = self.control.orders();
        self.stretch = orders.stretch.take();
        orders.matched = self.stretch.is_some();
        drop(orders);
        self.unheard = 0;
        if let Some(analyzer) = &mut self.analyzer {
            *analyzer = TrackAnalyzer::new();
        }
    }

    fn skipped(&mut self, frames: u64) {
        self.inner.skip(frames);
        self.origin += frames;
        // The beat does not go on across the cut.
        self.unheard = self.produced - self.base_out;
        if let Some(analyzer) = &mut self.analyzer {
            *analyzer = TrackAnalyzer::new();
        }
    }

    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        let (profile, analyse) = {
            let mut orders = self.control.orders();
            if let Some(end) = orders.end.take() {
                self.inner.set_track_duration(Some(end));
            }
            let profile = match orders.held {
                true => None,
                false => orders.profile.take(),
            };
            (profile, orders.analyse.take())
        };
        if let Some((profile, refuse)) = profile {
            let before = self.inner.rate();
            if let Err(error) = self.inner.swap(&profile) {
                tracing::warn!(%error, "filter change refused");
                let mut orders = self.control.orders();
                if orders.profile.is_none() {
                    orders.asked = *self.inner.profile();
                }
                drop(orders);
                // Nobody waiting any more is not an error.
                let _ = refuse.send(error);
            } else if self.analyzer.is_some() != profile.is_active(Effect::SmartMix)
                // The beat heard so far was another one.
                || before != self.inner.rate()
            {
                self.analyzer = listener(&profile);
                self.unheard = self.produced - self.base_out;
            }
        }
        let before = output.len();
        match &mut self.stretch {
            Some((stretch, reservation)) => {
                self.stretched.clear();
                stretch.process(input, &mut self.stretched);
                if !stretch.is_stretching() {
                    // Shrinking always succeeds.
                    let _ = reservation.resize(0);
                }
                self.inner.process(&self.stretched, output);
            }
            None => self.inner.process(input, output),
        }
        self.fed += input.len() as u64 / 2;
        self.produced += (output.len() - before) as u64 / 2;
        if let Some(analyzer) = &mut self.analyzer {
            analyzer.push(&output[before..]);
        }
        if let Some(reply) = analyse {
            // Nobody waiting any more is not an error.
            let _ = reply.send(self.analysis());
        }
    }

    fn release(&mut self) {
        self.control.orders().held = false;
    }

    fn flush(&mut self, output: &mut Vec<f32>) {
        let before = output.len();
        if let Some((stretch, _)) = &mut self.stretch {
            self.stretched.clear();
            stretch.flush(&mut self.stretched);
            self.inner.process(&self.stretched, output);
        }
        self.inner.flush(output);
        self.produced += (output.len() - before) as u64 / 2;
    }

    fn latency_frames(&self) -> u64 {
        self.inner.latency() as u64
    }

    fn source_frame(&self, output_frame: u64) -> u64 {
        self.heard_source(output_frame)
    }
}

#[cfg(test)]
mod tests {
    use serenya_audio::Processor;
    use serenya_dsp::Effect;

    use super::*;

    const SECOND: usize = 48_000;

    fn filters(effect: &str, duration: Option<u64>) -> (Filters, FilterControl) {
        let mut profile = Profile::new();
        profile.on(Effect::from_key(effect).unwrap()).unwrap();
        Filters::new(&profile, &Budget::new(1000), 0, duration).unwrap()
    }

    /// One second of a constant signal, returned as the level of the output.
    fn level(filters: &mut Filters) -> f32 {
        let mut output = Vec::new();
        filters.process(&vec![0.5; SECOND * 2], &mut output);
        output.iter().map(|s| s.abs()).sum::<f32>() / output.len() as f32
    }

    #[test]
    fn fades_follow_the_track_position_not_the_pipeline_position() {
        // A ten second track: its last second fades out wherever playback began.
        let (mut early, _) = filters("fade-out", Some(10 * SECOND as u64));
        early.begin(0);
        let loud = level(&mut early);
        early.begin(9 * SECOND as u64);
        let faded = level(&mut early);
        assert!(faded < loud * 0.8, "{faded} {loud}");
    }

    #[test]
    fn positions_stay_relative_to_what_was_fed() {
        let (mut nightcore, _) = filters("nightcore", None);
        nightcore.begin(100 * SECOND as u64);
        let mut output = Vec::new();
        nightcore.process(&vec![0.1; SECOND * 2], &mut output);
        let produced = output.len() as u64 / 2;
        assert!(
            produced < SECOND as u64,
            "faster playback emits fewer frames"
        );
        let heard = nightcore.source_frame(produced);
        assert!(heard.abs_diff(SECOND as u64) < SECOND as u64 / 4, "{heard}");

        // After a jump the input counter continues from where it was.
        output.clear();
        nightcore.flush(&mut output);
        let flushed = output.len() as u64 / 2;
        nightcore.begin(5 * SECOND as u64);
        assert!(
            nightcore
                .source_frame(produced + flushed)
                .abs_diff(SECOND as u64)
                < 4800
        );
    }

    /// Regression: a block between the two halves of the call took the change
    /// before the pipeline had gone back.
    #[test]
    fn a_held_change_is_never_taken_early() {
        let budget = Budget::new(1000);
        let (mut playing, control) = Filters::new(&Profile::new(), &budget, 0, None).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut output = Vec::new();
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    output.clear();
                    playing.process(&[], &mut output);
                }
            });
            let early = (0..200_000).filter(|_| {
                let _refused = control.set_held(Profile::new());
                control.orders().profile.is_none()
            });
            let early = early.count();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(early, 0);
        });
    }

    /// Everybody wants the dearest filter at once, and there is room for one.
    #[test]
    fn only_as_many_filters_run_as_there_is_room_for() {
        const PLAYERS: usize = 24;
        let mut dear = Profile::new();
        dear.on(Effect::from_key("16d").unwrap()).unwrap();
        let cost = dear.cost_units();
        let mut cheap = Profile::new();
        cheap.on(Effect::from_key("swap").unwrap()).unwrap();
        let each = cheap.cost_units();
        let budget = Budget::new(cost + each * (PLAYERS as u32 - 1));
        let together = std::sync::Barrier::new(PLAYERS);
        let playing = std::sync::atomic::AtomicUsize::new(PLAYERS);
        let order = std::sync::atomic::Ordering::SeqCst;
        let winners: Vec<usize> = std::thread::scope(|scope| {
            let watched = scope.spawn(|| {
                let mut most = 0;
                while playing.load(order) > 0 {
                    most = most.max(budget.used());
                    std::thread::yield_now();
                }
                most
            });
            let players: Vec<_> = (0..PLAYERS)
                .map(|_| {
                    scope.spawn(|| {
                        let (mut filters, control) =
                            Filters::new(&cheap, &budget, 0, None).unwrap();
                        let (mut fed, mut heard, mut won) = (0, 0, 0);
                        let mut output = Vec::new();
                        for _ in 0..12 {
                            for profile in [&dear, &cheap] {
                                together.wait();
                                let mut refused = control.set(*profile);
                                for _ in 0..10 {
                                    output.clear();
                                    filters.process(&[0.1; 1920], &mut output);
                                    fed += 960;
                                    heard += output.len() / 2;
                                }
                                let refused = refused.try_recv().is_ok();
                                let dear_now = filters.inner.profile() == &dear;
                                assert_eq!(refused, profile == &dear && !dear_now);
                                won += usize::from(dear_now);
                            }
                        }
                        output.clear();
                        filters.flush(&mut output);
                        heard += output.len() / 2;
                        // Refused or not, no audio is lost.
                        assert!(heard >= fed, "{heard} of {fed} frames");
                        playing.fetch_sub(1, order);
                        won
                    })
                })
                .collect();
            let won = players.into_iter().map(|p| p.join().unwrap()).collect();
            assert!(watched.join().unwrap() <= budget.capacity());
            won
        });
        assert_eq!(winners.iter().sum::<usize>(), 12, "{winners:?}");
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn a_profile_change_is_applied_by_the_running_processor() {
        let (mut filters, control) = filters("bassboost", None);
        drop(control.set(Profile::new()));
        let mut output = Vec::new();
        filters.process(&vec![0.1; SECOND * 2], &mut output);
        assert!(filters.inner.profile().is_empty());
    }
}
