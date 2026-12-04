//! Smooth Transition and Crossfade: open the next entry early and blend it into
//! the end of the playing one. Both owners must have the same transition on.

use std::time::Duration;

use serenya_audio::{Mixer, Mode};
use serenya_dsp::{Effect, Profile, SAMPLE_RATE, TransitionMixer};

use super::{Current, Failure, Loaded, Message, Position, Worker, lock, open};
use crate::domain::queue::{Entry, EntryId};
use crate::session::state::StartRequest;

/// How long before the overlap the next entry starts opening.
const PREPARE_LEAD: Duration = Duration::from_secs(10);

/// Where the playing entry stands on its way into the next one.
pub(super) enum Overlap {
    Off,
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
    },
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

fn transition_of(profile: &Profile) -> Option<Effect> {
    [Effect::Smooth, Effect::Crossfade]
        .into_iter()
        .find(|effect| profile.is_active(*effect))
}

fn length(effect: Effect) -> Option<Duration> {
    let frames = TransitionMixer::new(effect)?.length_frames() as u64;
    Some(Duration::from_millis(
        frames * 1000 / u64::from(SAMPLE_RATE),
    ))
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
        let owner = current.request.entry.owner;
        let info = current.pipeline.info();
        let duration = info.duration.or(current.request.entry.track.duration);
        let (Some(duration), false, Mode::Transcode) = (duration, info.live, info.mode) else {
            return;
        };
        let Some(effect) = transition_of(&self.services.profile_of(owner).await) else {
            return;
        };
        // A track shorter than two overlaps would never be heard alone.
        let Some(overlap) = length(effect).filter(|l| duration >= *l * 2) else {
            return;
        };
        if let Some(current) = &mut self.current {
            let at = duration - overlap;
            current.overlap = Overlap::Waiting { effect, at };
            current
                .pipeline
                .set_cue(Some(at.saturating_sub(PREPARE_LEAD)));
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
                effect,
                next,
                loaded,
            } => self.cross(generation, effect, next, *loaded).await,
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
        let services = self.services.clone();
        let guild = self.guild;
        let request = StartRequest {
            entry,
            position: Duration::ZERO,
            generation,
            paused: false,
            exclude: Vec::new(),
            refresh: false,
        };
        // A result nobody waits for is dropped, which stops its pipeline.
        tokio::spawn(async move {
            let result = open(&services, guild, &request).await;
            let _ = inbox.send(Message::Prepared(generation, Box::new(result)));
        });
    }

    pub(super) fn prepared(&mut self, generation: u64, result: Result<Loaded, Failure>) {
        if !self.playing(generation) {
            return;
        }
        let Some(current) = &mut self.current else {
            return;
        };
        let Overlap::Opening { effect, next } = current.overlap else {
            return;
        };
        current.overlap = match result {
            // Without its filters the entry could not be blended.
            Ok(loaded) if loaded.filters.is_some() => Overlap::Ready {
                effect,
                next,
                loaded: Box::new(loaded),
            },
            // A normal start will report whatever is wrong with it.
            _ => Overlap::Off,
        };
    }

    async fn cross(&mut self, generation: u64, effect: Effect, next: EntryId, loaded: Loaded) {
        let Some(entry) = self.upcoming(generation).await else {
            return;
        };
        let Some(owner) = self.current.as_ref().map(|c| c.request.entry.owner) else {
            return;
        };
        if entry.id != next
            || !self.shares(owner, effect).await
            || !self.shares(entry.owner, effect).await
        {
            return;
        }
        let Some(mixer) = TransitionMixer::new(effect) else {
            return;
        };
        let Some(current) = &self.current else {
            return;
        };
        let session = current.session.clone();
        let moved = session
            .run(move |state, _| state.cross_over(generation, next))
            .await;
        let Ok(Some(request)) = moved else {
            return;
        };
        // The encoder keeps its bitrate: the voice track is not replaced.
        let Some(old) = self.current.take() else {
            return;
        };
        if request.position.is_zero() {
            self.announce_track(&request.entry.track).await;
        }
        for notice in &loaded.notices {
            (self.announce)(notice.clone());
        }
        let Loaded {
            pipeline,
            filters,
            provider,
            bitrate,
            notices: _,
        } = loaded;
        match old.pipeline.splice(pipeline, Box::new(Blend(mixer))) {
            Ok((handle, events)) => {
                *lock(&self.position) = Position::Live(handle.clone());
                let watcher = self.watcher(&session, &request, &handle, events, provider);
                // The old watcher stays to count what is still heard.
                drop(old.watcher);
                self.current = Some(Current {
                    session,
                    request,
                    pipeline: handle,
                    filters,
                    playing: old.playing,
                    bitrate: old.bitrate,
                    watcher,
                    overlap: Overlap::Off,
                });
                self.arm().await;
            }
            // The old track ended meanwhile: start the next one on its own.
            Err(pipeline) => {
                old.watcher.abort();
                old.pipeline.stop();
                let loaded = Loaded {
                    pipeline,
                    filters,
                    provider,
                    bitrate,
                    notices: Vec::new(),
                };
                Box::pin(self.play(session, request, loaded)).await;
            }
        }
    }
}
