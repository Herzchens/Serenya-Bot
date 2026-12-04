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
}

#[derive(Default)]
struct Orders {
    profile: Option<Profile>,
    analyse: Option<oneshot::Sender<Option<Heard>>>,
    /// Takes effect at the next jump.
    stretch: Option<(BeatStretch, Reservation)>,
}

/// Hands changes to a running [`Filters`] without restarting audio.
#[derive(Clone, Default)]
pub struct FilterControl(Arc<Mutex<Orders>>);

impl FilterControl {
    fn orders(&self) -> MutexGuard<'_, Orders> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, profile: Profile) {
        self.orders().profile = Some(profile);
    }

    /// Asks for the analysis; answered with the next block processed.
    pub fn analyse(&self) -> oneshot::Receiver<Option<Heard>> {
        let (reply, answer) = oneshot::channel();
        self.orders().analyse = Some(reply);
        answer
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
    /// Reserves the profile's cost from `budget`. `duration` is in 48 kHz
    /// frames and is needed by fade-out.
    pub fn new(
        profile: &Profile,
        budget: &Budget,
        duration: Option<u64>,
    ) -> Result<(Self, FilterControl), AdmissionError> {
        let mut inner = serenya_dsp::Processor::new(profile, budget)?;
        inner.set_track_duration(duration);
        let control = FilterControl::default();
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
        Some(Heard { analysis })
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
        self.stretch = self.control.orders().stretch.take();
        self.unheard = 0;
        if let Some(analyzer) = &mut self.analyzer {
            *analyzer = TrackAnalyzer::new();
        }
    }

    fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        let (profile, analyse) = {
            let mut orders = self.control.orders();
            (orders.profile.take(), orders.analyse.take())
        };
        if let Some(profile) = profile {
            if let Err(error) = self.inner.swap(&profile) {
                tracing::warn!(%error, "filter change refused");
            } else if self.analyzer.is_some() != profile.is_active(Effect::SmartMix) {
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
        Filters::new(&profile, &Budget::new(1000), duration).unwrap()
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

    #[test]
    fn a_profile_change_is_applied_by_the_running_processor() {
        let (mut filters, control) = filters("bassboost", None);
        control.set(Profile::new());
        let mut output = Vec::new();
        filters.process(&vec![0.1; SECOND * 2], &mut output);
        assert!(filters.inner.profile().is_empty());
    }
}
