use super::message::*;
use crate::{
    events::{EventStore, GlobalEvents, TrackEvent},
    tracks::{ReadyState, TrackHandle, TrackState},
};
use flume::Receiver;
use std::sync::{atomic::Ordering, Arc};
use tracing::{debug, info, instrument, trace};

#[instrument(skip_all)]
pub(crate) async fn runner(evt_rx: Receiver<EventMessage>, clock: Arc<EventClock>) {
    let mut global = GlobalEvents::default();

    let mut events: Vec<EventStore> = vec![];
    let mut states: Vec<TrackState> = vec![];
    let mut handles: Vec<TrackHandle> = vec![];

    while let Ok(msg) = evt_rx.recv_async().await {
        match msg {
            EventMessage::AddGlobalEvent(data) => {
                info!("Global event added.");
                global.add_event(data);
            },
            EventMessage::AddTrackEvent(i, data) => {
                info!("Adding event to track {}.", i);

                let event_store = events
                    .get_mut(i)
                    .expect("Event thread was given an illegal store index for AddTrackEvent.");
                let state = states
                    .get_mut(i)
                    .expect("Event thread was given an illegal state index for AddTrackEvent.");

                event_store.add_event(data, state.position);
            },
            EventMessage::FireCoreEvent(ctx) => {
                let ctx = ctx.to_user_context();
                let evt = ctx
                    .to_core_event()
                    .expect("Event thread was passed a non-core event in FireCoreEvent.");

                trace!("Firing core event {:?}.", evt);

                global.fire_core_event(evt, ctx).await;
            },
            EventMessage::RemoveGlobalEvents => {
                global.remove_handlers();
            },
            EventMessage::AddTrack(store, state, handle) => {
                events.push(store);
                states.push(state);
                handles.push(handle);

                info!("Event state for track {} added", events.len());
            },
            EventMessage::ChangeState(i, change) => {
                let max_states = states.len();
                debug!(
                    "Changing state for track {} of {}: {:?}",
                    i, max_states, change
                );

                let state = states
                    .get_mut(i)
                    .expect("Event thread was given an illegal state index for ChangeState.");

                match change {
                    TrackStateChange::Mode(mut mode) => {
                        std::mem::swap(&mut state.playing, &mut mode);
                        if state.playing != mode {
                            global.fire_track_event(state.playing.as_track_event(), i);
                            if let Some(other_evts) = state.playing.also_fired_track_events() {
                                for evt in other_evts {
                                    global.fire_track_event(evt, i);
                                }
                            }
                        }
                    },
                    TrackStateChange::Volume(vol) => {
                        state.volume = vol;
                    },
                    TrackStateChange::Position(pos) => {
                        // Currently, only Tick should fire time events.
                        state.position = pos;
                    },
                    TrackStateChange::Loops(loops, user_set) => {
                        state.loops = loops;
                        if !user_set {
                            global.fire_track_event(TrackEvent::Loop, i);
                        }
                    },
                    TrackStateChange::Total(new) => {
                        // Massive, unprecedented state changes.
                        *state = new;
                    },
                    TrackStateChange::Ready(ready_state) => {
                        state.ready = ready_state;

                        match ready_state {
                            ReadyState::Playable => {
                                global.fire_track_event(TrackEvent::Playable, i);
                            },
                            ReadyState::Preparing => {
                                global.fire_track_event(TrackEvent::Preparing, i);
                            },
                            ReadyState::Uninitialised => {},
                        }
                    },
                }
            },
            EventMessage::RemoveAllTracks => {
                info!("Event state for all tracks removed.");

                events.clear();
                states.clear();
                handles.clear();
            },
            EventMessage::Ticks(mut left) => {
                while left > 0 {
                    // Each step may be due for a timed event, or for the next
                    // firing of a periodic one.
                    let timed = global.store.has_timed() || events.iter().any(EventStore::has_timed);
                    let steps = if timed { 1 } else { left };
                    left -= steps;

                    // NOTE: this should fire saved up blocks of state change evts.
                    global
                        .tick(steps, &mut events, &mut states, &mut handles)
                        .await;

                    let mut i = 0;
                    while i < states.len() {
                        if states[i].playing.is_done() {
                            info!("Event state for track {} of {} removed.", i, events.len());

                            events.swap_remove(i);
                            states.swap_remove(i);
                            handles.swap_remove(i);
                        } else {
                            i += 1;
                        }
                    }
                }
            },
            EventMessage::Poison => break,
        }

        let timed = global.store.has_timed() || events.iter().any(EventStore::has_timed);
        clock.timed.store(timed, Ordering::Relaxed);
        clock.done.fetch_add(1, Ordering::Release);
    }

    trace!("Event thread exited.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        constants::TIMESTEP_LENGTH,
        events::{Event, EventContext, EventData, EventHandler},
    };
    use async_trait::async_trait;
    use std::{
        sync::atomic::{AtomicBool, AtomicU32},
        time::Duration,
    };

    struct Report(flume::Sender<()>);

    #[async_trait]
    impl EventHandler for Report {
        async fn act(&self, _: &EventContext<'_>) -> Option<Event> {
            self.0.send(()).unwrap();
            Some(Event::Cancel)
        }
    }

    struct Count(Arc<AtomicU32>);

    #[async_trait]
    impl EventHandler for Count {
        async fn act(&self, _: &EventContext<'_>) -> Option<Event> {
            self.0.fetch_add(1, Ordering::Relaxed);
            None
        }
    }

    #[tokio::test]
    async fn a_periodic_event_misses_no_step_of_a_batch() {
        let (tx, rx, clock) = EventSender::channel();
        let count = Arc::<AtomicU32>::default();
        let event = EventData::new(
            Event::Periodic(TIMESTEP_LENGTH, None),
            Count(count.clone()),
        );
        // The task is late: it does not yet know that the steps matter.
        tx.send(EventMessage::AddGlobalEvent(event)).unwrap();
        for _ in 0..10 {
            tx.tick().unwrap();
        }
        tx.send(EventMessage::Poison).unwrap();
        runner(rx, clock).await;
        assert_eq!(count.load(Ordering::Relaxed), 10);
    }

    #[test]
    fn steps_are_never_told_behind_a_later_message() {
        // Each sender tells its number; the steps it follows were counted before.
        let (tx, rx, _clock) = EventSender::channel();
        let sent = Arc::<AtomicU32>::default();
        let stop = Arc::<AtomicBool>::default();
        let others: Vec<_> = (0..3)
            .map(|_| {
                let (tx, stop) = (tx.clone(), stop.clone());
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        tx.send(EventMessage::RemoveGlobalEvents).unwrap();
                    }
                })
            })
            .collect();
        let mixer = std::thread::spawn(move || {
            for _ in 0..20_000 {
                for _ in 0..3 {
                    tx.tick().unwrap();
                    sent.fetch_add(1, Ordering::Relaxed);
                }
                let told = sent.load(Ordering::Relaxed) as usize;
                let change = TrackStateChange::Volume(0.0);
                tx.send(EventMessage::ChangeState(told, change)).unwrap();
            }
        });
        let mut steps = 0;
        let mut changes = 0;
        while changes < 20_000 {
            match rx.recv().unwrap() {
                EventMessage::Ticks(more) => steps += more as usize,
                EventMessage::ChangeState(told, _) => {
                    assert_eq!(steps, told, "steps told too late");
                    changes += 1;
                },
                _ => {},
            }
        }
        stop.store(true, Ordering::Relaxed);
        mixer.join().unwrap();
        for other in others {
            other.join().unwrap();
        }
    }

    #[test]
    fn steps_are_counted_until_they_matter() {
        let (tx, rx, clock) = EventSender::channel();
        for _ in 0..10 {
            tx.tick().unwrap();
        }
        assert!(rx.is_empty(), "nothing depends on these steps");

        // A change is told after the steps before it, and followed by a step.
        tx.send(EventMessage::RemoveAllTracks).unwrap();
        assert!(matches!(rx.try_recv(), Ok(EventMessage::Ticks(10))));
        assert!(matches!(rx.try_recv(), Ok(EventMessage::RemoveAllTracks)));
        tx.tick().unwrap();
        assert!(matches!(rx.try_recv(), Ok(EventMessage::Ticks(1))));
        tx.tick().unwrap();
        assert!(rx.is_empty());

        clock.timed.store(true, Ordering::Relaxed);
        tx.tick().unwrap();
        assert!(matches!(rx.try_recv(), Ok(EventMessage::Ticks(2))));

        clock.timed.store(false, Ordering::Relaxed);
        drop(rx);
        assert!(tx.tick().is_err(), "a lost event task must be noticed");
    }

    #[tokio::test]
    async fn a_timed_event_keeps_its_time() {
        let (tx, rx, clock) = EventSender::channel();
        let task = tokio::spawn(runner(rx, clock.clone()));
        for _ in 0..10 {
            tx.tick().unwrap();
        }
        let (done, fired) = flume::unbounded();
        let event = EventData::new(Event::Delayed(TIMESTEP_LENGTH * 5), Report(done));
        tx.send(EventMessage::AddGlobalEvent(event)).unwrap();
        while !clock.timed.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
        for _ in 0..4 {
            tx.tick().unwrap();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(fired.is_empty(), "fired early");
        tx.tick().unwrap();
        tokio::time::timeout(Duration::from_secs(5), fired.recv_async())
            .await
            .expect("never fired")
            .unwrap();
        // With nothing left to time, steps are only counted again.
        while clock.timed.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
        tx.send(EventMessage::Poison).unwrap();
        task.await.unwrap();
    }
}
