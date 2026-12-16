#![allow(missing_docs)]

use crate::{
    events::{CoreContext, EventData, EventStore},
    tracks::{LoopState, PlayMode, ReadyState, TrackHandle, TrackState},
};
use flume::{Receiver, SendError, Sender};
use parking_lot::Mutex;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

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
}

#[derive(Debug, Default)]
struct Untold {
    /// Steps the event task has not been told about.
    steps: u32,
    /// A message was sent since the last step: what it causes fires with the next.
    written: bool,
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
        self.tell(&mut untold)?;
        self.tx.send(message)?;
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
        untold.steps += 1;
        if untold.written || self.clock.timed.load(Ordering::Relaxed) {
            untold.written = false;
            self.tell(&mut untold)
        } else if self.tx.is_disconnected() {
            Err(SendError(EventMessage::Ticks(0)))
        } else {
            Ok(())
        }
    }

    fn tell(&self, untold: &mut Untold) -> Result<(), SendError<EventMessage>> {
        match std::mem::take(&mut untold.steps) {
            0 => Ok(()),
            steps => self.tx.send(EventMessage::Ticks(steps)),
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
