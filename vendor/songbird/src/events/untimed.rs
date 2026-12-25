use super::*;

/// Track and voice core events.
///
/// Untimed events persist while the `action` in [`EventData`]
/// returns `None`.
///
/// [`EventData`]: EventData
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum UntimedEvent {
    /// Untimed events belonging to a track, such as state changes, end, or loops.
    Track(TrackEvent),
    /// Untimed events belonging to the global context, such as finished tracks,
    /// client speaking updates, or RT(C)P voice and telemetry data.
    Core(CoreEvent),
}

impl UntimedEvent {
    const TRACKS: usize = TrackEvent::Error as usize + 1;

    /// How many untimed events there are. Counted by the last core event, which a
    /// test below keeps in step.
    pub(crate) const COUNT: usize = Self::TRACKS + CoreEvent::DriverDelivery as usize + 1;

    /// A number below [`Self::COUNT`] for each event.
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Track(event) => event as usize,
            Self::Core(event) => Self::TRACKS + event as usize,
        }
    }
}

impl From<TrackEvent> for UntimedEvent {
    fn from(evt: TrackEvent) -> Self {
        UntimedEvent::Track(evt)
    }
}

impl From<CoreEvent> for UntimedEvent {
    fn from(evt: CoreEvent) -> Self {
        UntimedEvent::Core(evt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Event, EventContext, EventData, EventHandler, EventStore};
    use std::time::Duration;

    /// Every core event in turn. A new one does not compile until it is here.
    fn after(event: Option<CoreEvent>) -> Option<CoreEvent> {
        let Some(event) = event else {
            return Some(CoreEvent::SpeakingStateUpdate);
        };
        match event {
            #[cfg(feature = "receive")]
            CoreEvent::SpeakingStateUpdate => Some(CoreEvent::VoiceTick),
            #[cfg(feature = "receive")]
            CoreEvent::VoiceTick => Some(CoreEvent::RtpPacket),
            #[cfg(feature = "receive")]
            CoreEvent::RtpPacket => Some(CoreEvent::RtcpPacket),
            #[cfg(feature = "receive")]
            CoreEvent::RtcpPacket => Some(CoreEvent::ClientDisconnect),
            #[cfg(not(feature = "receive"))]
            CoreEvent::SpeakingStateUpdate => Some(CoreEvent::ClientDisconnect),
            CoreEvent::ClientDisconnect => Some(CoreEvent::DriverConnect),
            CoreEvent::DriverConnect => Some(CoreEvent::DriverReconnect),
            CoreEvent::DriverReconnect => Some(CoreEvent::DriverDisconnect),
            CoreEvent::DriverDisconnect => Some(CoreEvent::DriverHeartbeat),
            CoreEvent::DriverHeartbeat => Some(CoreEvent::DriverDelivery),
            CoreEvent::DriverDelivery => None,
        }
    }

    struct Heard(flume::Sender<()>);

    #[async_trait::async_trait]
    impl EventHandler for Heard {
        async fn act(&self, _: &EventContext<'_>) -> Option<Event> {
            self.0.send(()).unwrap();
            None
        }
    }

    #[tokio::test]
    async fn every_core_event_can_be_listened_to() {
        let mut store = EventStore::new();
        let mut event = after(None);
        while let Some(core) = event {
            let (heard, fired) = flume::unbounded();
            store.add_event(
                EventData::new(Event::Core(core), Heard(heard)),
                Duration::ZERO,
            );
            store
                .process_untimed(Duration::ZERO, core.into(), EventContext::Track(&[]))
                .await;
            assert_eq!(fired.len(), 1, "{core:?}");
            event = after(event);
        }
    }
}
