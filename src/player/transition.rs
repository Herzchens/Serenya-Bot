//! Transitions: open the next entry early and blend it into the end of the
//! playing one. Both owners must have the same transition on. Smart Mix falls
//! back to the smooth transition when the tracks cannot be beat matched.

use std::sync::Arc;
use std::time::Duration;

use limare::{Analysis, Effect, Profile, SAMPLE_RATE, TransitionMixer};
use resonare::{MatchMode, TrackInfo};
use serenya_audio::{AudioError, Cuts, Mixer, Mode, OpenOptions};

use super::smart::{self, Planned};
use super::{
    Current, Failure, Loaded, Message, Origin, Position, Services, Worker, failure_kind, lock, open,
};
use crate::domain::queue::{Entry, EntryId};
use crate::language;
use crate::logging::requests::public_link;
use crate::session::state::StartRequest;
use crate::ui::reasons;

/// How long before the overlap the next entry starts opening.
const PREPARE_LEAD: Duration = Duration::from_secs(10);
/// The same for looking up where the next entry is, without opening it. Long
/// enough for a slow provider and a search for a substitute.
const LOOKUP_LEAD: Duration = Duration::from_secs(20);
/// How long before a Smart Mix overlap the splice is handed to the pipeline.
const SPLICE_LEAD: Duration = Duration::from_millis(500);
/// The analysis answers with the next decoded block.
const ANALYSIS_TIMEOUT: Duration = Duration::from_secs(3);

/// Where the playing entry stands on its way into the next one.
pub(super) enum Overlap {
    Off,
    /// The cue marks the time to look up the next entry, which then starts on
    /// its own without that wait.
    Alone,
    /// The cue marks the time to open the next entry.
    Waiting {
        effect: Effect,
        at: Duration,
    },
    /// The cue marks the start of the overlap.
    Opening {
        effect: Effect,
        next: EntryId,
    },
    Ready {
        effect: Effect,
        next: EntryId,
        loaded: Box<Loaded>,
        /// Smart Mix: what the start of the next entry sounds like.
        incoming: Option<Analysis>,
    },
    /// Smart Mix: the cue marks the moment to hand over to the splice.
    Aligned {
        next: EntryId,
        loaded: Box<Loaded>,
        planned: Planned,
    },
}

/// How an overlap is mixed.
enum Mix {
    Fixed(Effect),
    Smart(Planned),
}

struct Blend(TransitionMixer);

impl Mixer for Blend {
    fn mix(&mut self, outgoing: &[f32], incoming: &[f32], out: &mut Vec<f32>) {
        self.0.mix(outgoing, incoming, out);
    }

    fn is_done(&self) -> bool {
        self.0.is_done()
    }
}

pub(super) fn transition_of(profile: &Profile) -> Option<Effect> {
    [Effect::Smooth, Effect::Crossfade, Effect::SmartMix]
        .into_iter()
        .find(|effect| profile.is_active(*effect))
}

fn length(effect: Effect) -> Option<Duration> {
    let frames = TransitionMixer::new(effect)?.length_frames() as u64;
    Some(Duration::from_millis(
        frames * 1000 / u64::from(SAMPLE_RATE),
    ))
}

/// Listens to the end of the recording that plays on a pipeline of its own.
async fn ending(
    services: &Services,
    playing: &TrackInfo,
    mode: MatchMode,
    duration: Duration,
    cuts: Cuts,
) -> Option<Duration> {
    // Never at the cost of somebody else's track.
    let place = services.streams.clone().try_acquire_owned().ok()?;
    let found = services.resolver.resolve_audio(playing, mode, &[]);
    let source = found.await.ok()?.source;
    let options = OpenOptions {
        mode: Mode::Transcode,
        cuts: cuts.clone(),
        ..OpenOptions::default()
    };
    let opened = services
        .engine
        .prepare_holding(source, options, Arc::new(place));
    let pipeline = opened
        .await
        .inspect_err(|error| tracing::debug!(%error, "cannot listen to the end of a track"))
        .ok()?;
    smart::ending(&pipeline, duration, &cuts).await
}

/// Why a prepared song that was listened to cannot be used.
fn unwound(loaded: &Loaded, error: &AudioError) -> Failure {
    Failure {
        kind: failure_kind(error),
        provider: loaded.provider,
        why: reasons::audio(error).into(),
        detail: format!("cannot go back to its start: {error}"),
    }
}

impl Worker {
    pub(super) fn playing(&self, generation: u64) -> bool {
        self.current
            .as_ref()
            .is_some_and(|c| c.request.generation == generation)
    }

    async fn shares(&self, owner: u64, effect: Effect) -> bool {
        transition_of(&self.services.profile_of(owner).await) == Some(effect)
    }

    /// Places the cue for the playing entry according to its owner's profile.
    pub(super) async fn arm(&mut self) {
        let Some(current) = &mut self.current else {
            return;
        };
        current.pipeline.set_cue(None);
        current.overlap = Overlap::Off;
        current.ends = None;
        self.replan();
        let Some(current) = &self.current else {
            return;
        };
        let owner = current.request.entry.owner;
        let info = current.pipeline.info();
        let duration = current.duration();
        let (Some(duration), false) = (duration, info.live) else {
            return;
        };
        let effect = match info.mode {
            Mode::Transcode => transition_of(&self.services.profile_of(owner).await),
            Mode::Passthrough | Mode::Encode => None,
        };
        // A track shorter than two overlaps would never be heard alone.
        let room = effect.and_then(|effect| {
            let (room, least) = match effect {
                Effect::SmartMix => (smart::ROOM, smart::MIN_DURATION),
                _ => length(effect).map(|l| (l, l * 2))?,
            };
            let heard = duration.saturating_sub(current.cuts.total(duration));
            (heard >= current.passes(least)).then(|| (effect, current.before(duration, room), room))
        });
        let alone = current.before(duration, LOOKUP_LEAD);
        let cue = room.map(|(effect, at, room)| {
            let lead = match effect {
                Effect::SmartMix => PREPARE_LEAD + smart::EARLIER,
                _ => PREPARE_LEAD,
            };
            (effect, at, current.before(duration, room + lead))
        });
        if let Some(current) = &mut self.current {
            let (overlap, cue) = match cue {
                Some((effect, at, cue)) => (Overlap::Waiting { effect, at }, cue),
                // One that short had the next looked up when it began.
                None if alone.is_zero() => return,
                None => (Overlap::Alone, alone),
            };
            current.overlap = overlap;
            current.pipeline.set_cue(Some(cue));
        }
    }

    pub(super) async fn cue(&mut self, generation: u64) {
        if !self.playing(generation) {
            return;
        }
        let Some(current) = &mut self.current else {
            return;
        };
        match std::mem::replace(&mut current.overlap, Overlap::Off) {
            Overlap::Waiting { effect, at } => self.prepare(generation, effect, at).await,
            Overlap::Ready {
                effect: Effect::SmartMix,
                next,
                loaded,
                incoming,
            } => self.line_up(generation, next, *loaded, incoming),
            Overlap::Ready {
                effect,
                next,
                loaded,
                ..
            } => {
                self.cross(generation, next, *loaded, Mix::Fixed(effect))
                    .await;
            }
            Overlap::Aligned {
                next,
                loaded,
                planned,
            } => {
                self.cross(generation, next, *loaded, Mix::Smart(planned))
                    .await;
            }
            Overlap::Alone => {
                // What was found when this track began may have expired.
                let session = current.session.clone();
                self.look_ahead(session, generation, Duration::ZERO);
            }
            // Still opening, or nothing planned: the track ends normally.
            Overlap::Opening { .. } | Overlap::Off => {}
        }
    }

    async fn upcoming(&self, generation: u64) -> Option<Entry> {
        let session = &self.current.as_ref()?.session;
        session
            .run(move |state, _| state.upcoming(generation).cloned())
            .await
            .ok()
            .flatten()
    }

    async fn prepare(&mut self, generation: u64, effect: Effect, at: Duration) {
        let Some(entry) = self.upcoming(generation).await else {
            return;
        };
        if !self.shares(entry.owner, effect).await {
            return;
        }
        let Some(inbox) = self.inbox.upgrade() else {
            return;
        };
        let Some(current) = &mut self.current else {
            return;
        };
        current.overlap = Overlap::Opening {
            effect,
            next: entry.id,
        };
        current.pipeline.set_cue(Some(at));
        let duration = current.duration().filter(|_| effect == Effect::SmartMix);
        let (playing, mode) = (current.recording.clone(), current.request.entry.mode);
        let (services, foreseen) = (self.services.clone(), self.foreseen.clone());
        let (guild, volume) = (self.guild, self.volume);
        let plan = self.plan;
        let cuts = current.cuts.clone();
        let request = StartRequest {
            entry,
            position: Duration::ZERO,
            // Counted once it plays.
            play: 0,
            generation,
            paused: false,
            exclude: Vec::new(),
            refresh: false,
        };
        // A result nobody waits for is dropped, which stops its pipeline.
        self.planning = Some(crate::logging::spawn(async move {
            let next = async {
                let tongue = services.tongue_of(request.entry.requester).await;
                let opening = open(&services, guild, &request, &foreseen, None, volume, None);
                let loaded = match language::speaking(tongue, opening).await {
                    Ok(loaded) if effect == Effect::SmartMix => loaded,
                    other => return (other, None),
                };
                match smart::listen(&loaded.pipeline, loaded.start).await {
                    Ok(incoming) => (Ok(loaded), incoming),
                    // It would start somewhere in the song.
                    Err(error) => (Err(unwound(&loaded, &error)), None),
                }
            };
            let ends = async { ending(&services, &playing, mode, duration?, cuts).await };
            let ((result, incoming), ends) = tokio::join!(next, ends);
            if let Err(failure) = &result {
                let track = &request.entry.track;
                tracing::warn!(
                    provider = track.provider.key(),
                    reason = failure.detail,
                    link = public_link(track.provider, &track.url),
                    "cannot prepare the next track"
                );
            }
            let from = result
                .as_ref()
                .map_or(Duration::ZERO, |loaded| loaded.start);
            let _ = inbox.send(Message::Prepared(
                generation,
                plan,
                Box::new(result),
                smart::Around {
                    incoming,
                    from,
                    ends,
                },
            ));
        }));
    }

    pub(super) fn prepared(
        &mut self,
        generation: u64,
        result: Result<Loaded, Failure>,
        around: smart::Around,
    ) {
        if !self.playing(generation) {
            return;
        }
        let Some(current) = &mut self.current else {
            return;
        };
        let Overlap::Opening { effect, next } = current.overlap else {
            return;
        };
        if let Some(ends) = around.ends {
            current.ends = Some(ends);
            let at = current.before(ends, smart::ROOM);
            current.pipeline.set_cue(Some(at));
        }
        current.overlap = match result {
            // Without its filters the entry could not be blended.
            Ok(loaded) if loaded.filters.is_some() => Overlap::Ready {
                effect,
                next,
                loaded: Box::new(loaded),
                incoming: around.incoming,
            },
            // A normal start will report whatever is wrong with it.
            _ => Overlap::Off,
        };
    }

    /// Smart Mix: asks what the playing track sounds like and plans the mix.
    fn line_up(
        &mut self,
        generation: u64,
        next: EntryId,
        loaded: Loaded,
        incoming: Option<Analysis>,
    ) {
        let Some(inbox) = self.inbox.upgrade() else {
            return;
        };
        let Some(current) = &self.current else {
            return;
        };
        let pipeline = current.pipeline.clone();
        let Some(duration) = current.duration() else {
            return;
        };
        let around = smart::Around {
            incoming,
            from: loaded.start,
            ends: current.ends,
        };
        let heard = current.filters.as_ref().map(|filters| filters.analyse());
        let budget = self.services.budget.clone();
        let plan = self.plan;
        self.planning = Some(crate::logging::spawn(async move {
            let heard = match heard {
                Some(answer) => tokio::time::timeout(ANALYSIS_TIMEOUT, answer)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten(),
                None => None,
            };
            let planned = match &loaded.filters {
                Some(control) => {
                    smart::plan(
                        heard,
                        around,
                        &loaded.pipeline,
                        control,
                        &budget,
                        duration,
                        || pipeline.position(),
                    )
                    .await
                }
                None => Ok(None),
            };
            let planned = match planned {
                Ok(planned) => planned,
                // The song starts anew when it is its turn.
                Err(error) => {
                    let failure = unwound(&loaded, &error);
                    let track = &loaded.recording;
                    tracing::warn!(
                        provider = track.provider.key(),
                        reason = failure.detail,
                        link = public_link(track.provider, &track.url),
                        "cannot prepare the next track"
                    );
                    return;
                }
            };
            let _ = inbox.send(Message::Aligned(
                generation,
                plan,
                next,
                Box::new(loaded),
                planned,
            ));
        }));
    }

    pub(super) fn aligned(
        &mut self,
        generation: u64,
        next: EntryId,
        loaded: Loaded,
        planned: Option<Planned>,
    ) {
        if !self.playing(generation) {
            return;
        }
        let Some(current) = &mut self.current else {
            return;
        };
        // A jump or a profile change meanwhile placed a new plan.
        if !matches!(current.overlap, Overlap::Off) {
            return;
        }
        match planned {
            Some(planned) => {
                let at = planned.at.saturating_sub(current.passes(SPLICE_LEAD));
                current.overlap = Overlap::Aligned {
                    next,
                    loaded: Box::new(loaded),
                    planned,
                };
                current.pipeline.set_cue(Some(at));
            }
            None => {
                let Some((duration, smooth)) = current.duration().zip(length(Effect::Smooth))
                else {
                    return;
                };
                let smooth = current.passes(smooth);
                let ends_s = current.ends.map(|end| end.as_secs_f64());
                let over = smart::over_s(ends_s, smooth.as_secs_f64(), duration.as_secs_f64());
                let at = Duration::from_secs_f64(over).saturating_sub(smooth);
                current.overlap = Overlap::Ready {
                    effect: Effect::Smooth,
                    next,
                    loaded: Box::new(loaded),
                    incoming: None,
                };
                current.pipeline.set_cue(Some(at));
            }
        }
    }

    async fn cross(&mut self, generation: u64, next: EntryId, mut loaded: Loaded, mix: Mix) {
        let Some(entry) = self.upcoming(generation).await else {
            return;
        };
        let Some(owner) = self.current.as_ref().map(|c| c.request.entry.owner) else {
            return;
        };
        // The setting both owners need; a smooth fallback belongs to Smart Mix.
        let Some(effect) = transition_of(&self.services.profile_of(owner).await) else {
            return;
        };
        if entry.id != next
            || !self.shares(owner, effect).await
            || !self.shares(entry.owner, effect).await
        {
            return;
        }
        let (mixer, at): (Box<dyn Mixer>, Duration) = match mix {
            Mix::Smart(planned) => (planned.mixer, planned.at),
            Mix::Fixed(fixed) => match TransitionMixer::new(fixed) {
                Some(mixer) => (Box::new(Blend(mixer)), Duration::ZERO),
                None => return,
            },
        };
        let Some(current) = &self.current else {
            return;
        };
        let session = current.session.clone();
        let moved = session
            .run(move |state, _| state.cross_over(generation, next))
            .await;
        let Ok(Some(mut request)) = moved else {
            return;
        };
        // The encoder keeps its bitrate: the voice track is not replaced.
        let Some(old) = self.current.take() else {
            return;
        };
        Self::name(&session, &mut request, &mut loaded).await;
        self.announce_track(&session, &request, loaded.provider, loaded.substituted)
            .await;
        for notice in &loaded.notices {
            (self.announce)(notice.clone());
        }
        let Loaded {
            named: _,
            recording,
            pipeline,
            filters,
            provider,
            bitrate,
            notices: _,
            substituted,
            admission,
            start,
            cuts,
            pending,
            station,
        } = loaded;
        match old.pipeline.splice_at(pipeline, mixer, at) {
            Ok((handle, events)) => {
                *lock(&self.position) = Position::Live(handle.clone());
                self.services.playing_from.set(
                    self.application,
                    self.guild,
                    &request.entry.track.url,
                    provider,
                );
                let recording = Arc::new(recording);
                let watcher = self.watcher(
                    &session,
                    &request,
                    &handle,
                    events,
                    Origin {
                        provider,
                        recording: recording.clone(),
                        from: start,
                        station,
                    },
                );
                // A jump would be heard in the middle of the transition.
                let asking = self.await_segments(request.generation, pending, false);
                // The old watcher stays to count what is still heard.
                drop(old.watcher);
                let affected = filters.is_some();
                let mut counted = old.counted;
                counted.update(handle.mode(), affected, request.paused);
                self.current = Some(Current {
                    session,
                    request,
                    pipeline: handle,
                    filters,
                    playing: old.playing,
                    bitrate: old.bitrate,
                    watcher,
                    overlap: Overlap::Off,
                    ends: None,
                    admission,
                    provider,
                    recording,
                    affected,
                    counted,
                    cuts,
                    asking,
                });
                self.tell_left_out().await;
                self.arm().await;
            }
            // The old track ended meanwhile: start the next one on its own.
            Err(pipeline) => {
                old.watcher.abort();
                old.pipeline.stop();
                let loaded = Loaded {
                    named: None,
                    recording,
                    pipeline,
                    filters,
                    provider,
                    bitrate,
                    notices: Vec::new(),
                    substituted,
                    admission,
                    start,
                    cuts,
                    pending,
                    station,
                };
                Box::pin(self.play(session, request, loaded)).await;
            }
        }
    }
}
