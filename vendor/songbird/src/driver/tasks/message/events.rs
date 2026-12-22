#![allow(missing_docs)]

use crate::{
    constants::TIMESTEP_LENGTH,
    events::{CoreContext, EventData, EventStore},
    tracks::{LoopState, PlayMode, ReadyState, TrackHandle, TrackState},
};
use flume::{Receiver, SendError, Sender};
use parking_lot::Mutex;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::time::Instant as TokInstant;

pub enum EventMessage {
    // Event related.
    // Track events should fire off the back of state changes.
    AddGlobalEvent(EventData),
    AddTrackEvent(usize, EventData),
    FireCoreEvent(CoreContext),
    RemoveGlobalEvents,

    AddTrack(EventStore, TrackState, TrackHandle),
    ChangeState(usize, TrackStateChange),
    RemoveAllTracks,
    /// How many 20 ms steps have passed since the last of these messages.
    Ticks(u32),

    Poison,
}

/// What the event task and those who write to it share.
#[derive(Debug, Default)]
pub struct EventClock {
    untold: Mutex<Untold>,
    /// An event waits for a point in time, so every step matters.
    pub timed: AtomicBool,
    /// Messages the event task is done with, after which `timed` holds for them.
    pub done: AtomicU64,
}

#[derive(Debug, Default)]
struct Untold {
    /// Steps the event task has not been told about.
    steps: u32,
    /// A message was sent since the last step: what it causes fires with the next.
    written: bool,
    /// Messages given to the event task.
    sent: u64,
    /// The time up to which steps were counted, while the mixer is parked and
    /// counts them only now and then. A live one counts each as it passes.
    counted_to: Option<Instant>,
}

impl Untold {
    /// Counts every whole step up to `now` for a parked mixer.
    fn catch_up(&mut self, now: Instant) {
        if let Some(to) = &mut self.counted_to {
            let passed = now.saturating_duration_since(*to);
            let steps = u32::try_from(passed.as_nanos() / TIMESTEP_LENGTH.as_nanos());
            let steps = steps.unwrap_or(u32::MAX);
            *to += TIMESTEP_LENGTH * steps;
            self.steps = self.steps.saturating_add(steps);
        }
    }
}

/// The way to the event task. Steps are only counted while nothing depends on
/// them, as each message wakes a thread, and are told before any other message,
/// so that the task sees everything in order.
#[derive(Clone, Debug)]
pub struct EventSender {
    tx: Sender<EventMessage>,
    clock: Arc<EventClock>,
}

impl EventSender {
    #[must_use]
    pub fn channel() -> (Self, Receiver<EventMessage>, Arc<EventClock>) {
        let (tx, rx) = flume::unbounded();
        let clock = Arc::<EventClock>::default();
        let sender = Self {
            tx,
            clock: clock.clone(),
        };
        (sender, rx, clock)
    }

    /// Sends `message`.
    ///
    /// # Errors
    ///
    /// If the event task is gone.
    pub fn send(&self, message: EventMessage) -> Result<(), SendError<EventMessage>> {
        // Held until both are sent: the steps of one sender must not end up
        // behind a message of another.
        let mut untold = self.clock.untold.lock();
        // What the message adds must not be given the time before it.
        if untold.counted_to.is_some() {
            untold.catch_up(TokInstant::now().into());
        }
        self.tell(&mut untold)?;
        self.tx.send(message)?;
        untold.sent += 1;
        untold.written = true;
        Ok(())
    }

    /// Counts one step, and tells the event task if it has a use for it.
    ///
    /// # Errors
    ///
    /// If the event task is gone.
    pub fn tick(&self) -> Result<(), SendError<EventMessage>> {
        let mut untold = self.clock.untold.lock();
        untold.counted_to = None;
        untold.steps += 1;
        self.tell_if_needed(&mut untold)
    }

    /// Counts the steps that have passed since the last call, like as many of
    /// [`Self::tick`]. From then on [`Self::send`] does so too.
    ///
    /// # Errors
    ///
    /// If the event task is gone.
    pub fn tick_until(&self, now: Instant) -> Result<(), SendError<EventMessage>> {
        let mut untold = self.clock.untold.lock();
        if untold.counted_to.is_none() {
            untold.counted_to = Some(now);
            untold.steps += 1;
        }
        untold.catch_up(now);
        self.tell_if_needed(&mut untold)
    }

    fn tell_if_needed(&self, untold: &mut Untold) -> Result<(), SendError<EventMessage>> {
        if untold.written || self.clock.timed.load(Ordering::Relaxed) {
            untold.written = false;
            self.tell(untold)
        } else if self.tx.is_disconnected() {
            Err(SendError(EventMessage::Ticks(0)))
        } else {
            Ok(())
        }
    }

    /// Whether the event task has a use for the next step as soon as it passes,
    /// or may turn out to once it has read what it was sent.
    #[must_use]
    pub fn needs_steps(&self) -> bool {
        let untold = self.clock.untold.lock();
        untold.written
            || untold.sent != self.clock.done.load(Ordering::Acquire)
            || self.clock.timed.load(Ordering::Relaxed)
    }

    fn tell(&self, untold: &mut Untold) -> Result<(), SendError<EventMessage>> {
        match std::mem::take(&mut untold.steps) {
            0 => Ok(()),
            steps => {
                self.tx.send(EventMessage::Ticks(steps))?;
                untold.sent += 1;
                Ok(())
            },
        }
    }
}

#[derive(Debug)]
pub enum TrackStateChange {
    Mode(PlayMode),
    Volume(f32),
    Position(Duration),
    // Bool indicates user-set.
    Loops(LoopState, bool),
    Total(TrackState),
    Ready(ReadyState),
}
