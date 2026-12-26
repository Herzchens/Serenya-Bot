#![allow(missing_docs)]

pub(crate) mod disposal;
pub mod error;
mod events;
pub mod message;
pub mod mixer;
#[cfg(feature = "receive")]
pub(crate) mod udp_rx;
pub(crate) mod ws;

use super::connection::{error::Error as ConnectionError, Connection};
use crate::{
    events::{
        context_data::{DisconnectKind, DisconnectReason},
        internal_data::{InternalConnect, InternalDisconnect},
        CoreContext,
        Event,
    },
    Config,
    ConnectionInfo,
    FloatDuration,
};
use flume::{Receiver, Sender};
use message::*;
use std::{collections::VecDeque, future::Future, pin::pin};
use tokio::{select, spawn, time::sleep as tsleep};
use tracing::{debug, instrument, trace};

pub(crate) fn start(config: Config, rx: Receiver<CoreMessage>, tx: Sender<CoreMessage>) {
    spawn(async move {
        trace!("Driver started.");
        runner(config, rx, tx).await;
        trace!("Driver finished.");
    });
}

fn start_internals(core: Sender<CoreMessage>, config: &Config) -> Interconnect {
    let (evt_tx, evt_rx, clock) = EventSender::channel();
    let (mix_tx, mix_rx) = flume::unbounded();

    spawn(async move {
        trace!("Event processor started.");
        events::runner(evt_rx, clock).await;
        trace!("Event processor finished.");
    });

    let ic = Interconnect {
        core,
        events: evt_tx,
        mixer: mix_tx,
    };

    config.get_scheduler().new_mixer(config, ic.clone(), mix_rx);
    ic
}

#[instrument(skip(rx, tx))]
async fn runner(mut config: Config, rx: Receiver<CoreMessage>, tx: Sender<CoreMessage>) {
    let mut next_config: Option<Config> = None;
    let mut connection: Option<Connection> = None;
    let mut interconnect = start_internals(tx, &config);
    let mut retrying = None;
    let mut attempt_idx = 0;

    // What came during a reconnection and has to wait for its end.
    let mut held = VecDeque::new();

    loop {
        let msg = match held.pop_front() {
            Some(msg) => msg,
            None => match rx.recv_async().await {
                Ok(msg) => msg,
                Err(_) => break,
            },
        };
        match msg {
            CoreMessage::ConnectWithResult(info, tx) => {
                config = if let Some(new_config) = next_config.take() {
                    drop(
                        interconnect
                            .mixer
                            .send(MixerMessage::SetConfig(new_config.clone())),
                    );
                    new_config
                } else {
                    config
                };

                if connection.as_ref().is_none_or(|conn| conn.info != info) {
                    // Only *actually* reconnect if the conn info changed, or we don't have an
                    // active connection.
                    // This allows the gateway component to keep sending join requests independent
                    // of driver failures.
                    connection = ConnectionRetryData::connect(tx, info, &mut attempt_idx)
                        .attempt(&mut retrying, &interconnect, &config)
                        .await;
                } else {
                    // No reconnection was attempted as there's a valid, identical connection;
                    // tell the outside listener that the operation was a success.
                    drop(tx.send(Ok(())));
                }
            },
            CoreMessage::RetryConnect(retry_idx) => {
                debug!("Retrying idx: {} (vs. {})", retry_idx, attempt_idx);
                if retry_idx == attempt_idx {
                    if let Some(progress) = retrying.take() {
                        connection = progress
                            .attempt(&mut retrying, &interconnect, &config)
                            .await;
                    }
                }
            },
            CoreMessage::Disconnect => {
                let last_conn = connection.take();
                drop(interconnect.mixer.send(MixerMessage::DropConn));
                drop(interconnect.mixer.send(MixerMessage::RebuildEncoder));

                if let Some(conn) = last_conn {
                    drop(interconnect.events.send(EventMessage::FireCoreEvent(
                        CoreContext::DriverDisconnect(InternalDisconnect {
                            kind: DisconnectKind::Runtime,
                            reason: Some(DisconnectReason::Requested),
                            info: conn.info.clone(),
                        }),
                    )));
                }
            },
            CoreMessage::SignalWsClosure(ws_idx, ws_info, mut reason) => {
                // if idx is not a match, quash reason
                // (i.e., prevent users from mistakenly trying to reconnect for an *old* dead conn).
                // if it *is* a match, the conn needs to die!
                // (as the WS channel has truly given up the ghost).
                let conn = if ws_idx == attempt_idx {
                    drop(interconnect.mixer.send(MixerMessage::DropConn));
                    drop(interconnect.mixer.send(MixerMessage::RebuildEncoder));
                    connection.take()
                } else {
                    reason = None;
                    None
                };

                // Conn may have been unset earlier (i.e., in a deliberate disconnect).
                // If so, do not repropagate/repeat the disconnect event.
                if conn.is_some() {
                    drop(interconnect.events.send(EventMessage::FireCoreEvent(
                        CoreContext::DriverDisconnect(InternalDisconnect {
                            kind: DisconnectKind::Runtime,
                            reason,
                            info: ws_info,
                        }),
                    )));
                }
            },
            CoreMessage::SetConfig(mut new_config) => {
                next_config = Some(new_config.clone());

                new_config.make_safe(&config, connection.is_some());

                drop(interconnect.mixer.send(MixerMessage::SetConfig(new_config)));
            },
            msg @ (CoreMessage::SetTrack(_)
            | CoreMessage::AddTrack(_)
            | CoreMessage::SetBitrate(_)
            | CoreMessage::AddEvent(_)
            | CoreMessage::RemoveGlobalEvents
            | CoreMessage::Mute(_)) => drop(pass_on(msg, &interconnect)),
            CoreMessage::Reconnect =>
                if let Some(conn) = connection.take() {
                    // Boxed, or this task would hold room for it all along.
                    connection = Box::pin(reconnect(
                        conn,
                        (&rx, &mut held),
                        &mut interconnect,
                        &config,
                        (&mut retrying, &mut attempt_idx),
                    ))
                    .await;
                },
            CoreMessage::FullReconnect =>
                if let Some(conn) = connection.take() {
                    let info = conn.info.clone();

                    connection = ConnectionRetryData::reconnect(info, &mut attempt_idx)
                        .attempt(&mut retrying, &interconnect, &config)
                        .await;
                },
            CoreMessage::RebuildInterconnect => {
                interconnect.restart_volatile_internals();
            },
            CoreMessage::Poison => break,
        }
    }

    trace!("Main thread exited");
    interconnect.poison_all();
}

/// Passes on what only concerns the mixer or the events, whatever the state of
/// the connection. Anything else is given back.
fn pass_on(msg: CoreMessage, interconnect: &Interconnect) -> Option<CoreMessage> {
    match msg {
        CoreMessage::SetTrack(s) => {
            drop(interconnect.mixer.send(MixerMessage::SetTrack(s)));
        },
        CoreMessage::AddTrack(s) => {
            drop(interconnect.mixer.send(MixerMessage::AddTrack(s)));
        },
        CoreMessage::SetBitrate(b) => {
            drop(interconnect.mixer.send(MixerMessage::SetBitrate(b)));
        },
        CoreMessage::AddEvent(evt) => {
            let timed = matches!(evt.event, Event::Delayed(_) | Event::Periodic(..));
            drop(interconnect.events.send(EventMessage::AddGlobalEvent(evt)));
            if timed {
                drop(interconnect.mixer.send(MixerMessage::Wake));
            }
        },
        CoreMessage::RemoveGlobalEvents => {
            drop(interconnect.events.send(EventMessage::RemoveGlobalEvents));
        },
        CoreMessage::Mute(m) => {
            drop(interconnect.mixer.send(MixerMessage::SetMute(m)));
        },
        other => return Some(other),
    }
    None
}

/// Waits for `work`, which may take many seconds. The mixer goes on sending
/// over the old connection meanwhile, so a change of track must not wait.
async fn meanwhile<T>(
    work: impl Future<Output = T>,
    (rx, held): (&Receiver<CoreMessage>, &mut VecDeque<CoreMessage>),
    interconnect: &Interconnect,
) -> T {
    let mut work = pin!(work);
    loop {
        select! {
            biased;
            done = &mut work => return done,
            Ok(msg) = rx.recv_async() => held.extend(pass_on(msg, interconnect)),
        }
    }
}

/// Resumes the session on a new websocket, or connects anew if that fails.
async fn reconnect(
    mut conn: Connection,
    (rx, held): (&Receiver<CoreMessage>, &mut VecDeque<CoreMessage>),
    interconnect: &mut Interconnect,
    config: &Config,
    (retrying, attempt_idx): (&mut Option<ConnectionRetryData>, &mut usize),
) -> Option<Connection> {
    // try once: if interconnect, try again.
    // if still issue, full connect.
    let mut resumed = meanwhile(conn.reconnect(config), (rx, held), interconnect).await;
    if matches!(resumed, Err(ConnectionError::InterconnectFailure(_))) {
        interconnect.restart_volatile_internals();
        resumed = meanwhile(conn.reconnect(config), (rx, held), interconnect).await;
    }

    if resumed.is_err() {
        let anew = ConnectionRetryData::reconnect(conn.info.clone(), attempt_idx);
        let attempt = anew.attempt(retrying, interconnect, config);
        return meanwhile(attempt, (rx, held), interconnect).await;
    }
    drop(interconnect.events.send(EventMessage::FireCoreEvent(
        CoreContext::DriverReconnect(InternalConnect {
            info: conn.info.clone(),
            ssrc: conn.ssrc,
        }),
    )));
    Some(conn)
}

struct ConnectionRetryData {
    flavour: ConnectionFlavour,
    attempts: u8,
    last_wait: Option<FloatDuration>,
    info: ConnectionInfo,
    idx: usize,
}

impl ConnectionRetryData {
    fn connect(
        tx: Sender<Result<(), ConnectionError>>,
        info: ConnectionInfo,
        idx_src: &mut usize,
    ) -> Self {
        Self::base(ConnectionFlavour::Connect(tx), info, idx_src)
    }

    fn reconnect(info: ConnectionInfo, idx_src: &mut usize) -> Self {
        Self::base(ConnectionFlavour::Reconnect, info, idx_src)
    }

    fn base(flavour: ConnectionFlavour, info: ConnectionInfo, idx_src: &mut usize) -> Self {
        *idx_src = idx_src.wrapping_add(1);

        Self {
            flavour,
            attempts: 0,
            last_wait: None,
            info,
            idx: *idx_src,
        }
    }

    async fn attempt(
        mut self,
        attempt_slot: &mut Option<Self>,
        interconnect: &Interconnect,
        config: &Config,
    ) -> Option<Connection> {
        match Connection::new(self.info.clone(), interconnect, config, self.idx).await {
            Ok(connection) => {
                match self.flavour {
                    ConnectionFlavour::Connect(tx) => {
                        // Other side may not be listening: this is fine.
                        drop(tx.send(Ok(())));

                        drop(interconnect.events.send(EventMessage::FireCoreEvent(
                            CoreContext::DriverConnect(InternalConnect {
                                info: connection.info.clone(),
                                ssrc: connection.ssrc,
                            }),
                        )));
                    },
                    ConnectionFlavour::Reconnect => {
                        drop(interconnect.events.send(EventMessage::FireCoreEvent(
                            CoreContext::DriverReconnect(InternalConnect {
                                info: connection.info.clone(),
                                ssrc: connection.ssrc,
                            }),
                        )));
                    },
                }

                Some(connection)
            },
            Err(why) => {
                debug!("Failed to connect for {:?}: {}", self.info.guild_id, why);
                if let Some(t) = config.driver_retry.retry_in(self.last_wait, self.attempts) {
                    let remote_ic = interconnect.clone();
                    let idx = self.idx;

                    spawn(async move {
                        tsleep(t.into()).await;
                        drop(remote_ic.core.send(CoreMessage::RetryConnect(idx)));
                    });

                    self.attempts += 1;
                    self.last_wait = Some(t);

                    debug!(
                        "Retrying connection for {:?} in {}s ({}/{:?})",
                        self.info.guild_id,
                        t.as_secs_f32(),
                        self.attempts,
                        config.driver_retry.retry_limit
                    );

                    *attempt_slot = Some(self);
                } else {
                    let reason = Some(DisconnectReason::from(&why));

                    match self.flavour {
                        ConnectionFlavour::Connect(tx) => {
                            // See above.
                            drop(tx.send(Err(why)));

                            drop(interconnect.events.send(EventMessage::FireCoreEvent(
                                CoreContext::DriverDisconnect(InternalDisconnect {
                                    kind: DisconnectKind::Connect,
                                    reason,
                                    info: self.info,
                                }),
                            )));
                        },
                        ConnectionFlavour::Reconnect => {
                            drop(interconnect.events.send(EventMessage::FireCoreEvent(
                                CoreContext::DriverDisconnect(InternalDisconnect {
                                    kind: DisconnectKind::Reconnect,
                                    reason,
                                    info: self.info,
                                }),
                            )));
                        },
                    }
                }

                None
            },
        }
    }
}

enum ConnectionFlavour {
    Connect(Sender<Result<(), ConnectionError>>),
    Reconnect,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: a new track was only heard once the connection was back. The
    /// old one went on playing until then, as if nobody had skipped it.
    #[tokio::test]
    async fn a_change_of_track_does_not_wait_for_the_connection() {
        // Takes the connection and never says a word.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = silent.local_addr().unwrap().to_string();
        let info = ConnectionInfo {
            channel_id: std::num::NonZeroU64::MIN.into(),
            endpoint,
            guild_id: std::num::NonZeroU64::MIN.into(),
            session_id: String::new(),
            token: String::new(),
            user_id: std::num::NonZeroU64::MIN.into(),
        };
        let conn = Connection::of(info);
        let (events, _events, _clock) = EventSender::channel();
        let (core, rx) = flume::unbounded();
        let (mixer, heard) = flume::unbounded();
        let mut interconnect = Interconnect {
            core: core.clone(),
            events,
            mixer,
        };
        let config = Config::default();
        let (mut held, mut retrying, mut idx) = (VecDeque::new(), None, 0);
        core.send(CoreMessage::Disconnect).unwrap();
        core.send(CoreMessage::SetTrack(None)).unwrap();
        let slot = (&mut retrying, &mut idx);
        let reconnecting = reconnect(conn, (&rx, &mut held), &mut interconnect, &config, slot);
        let passed = async {
            let within = std::time::Duration::from_secs(2);
            tokio::time::timeout(within, heard.recv_async()).await
        };
        // What was passed on is looked at first: the connection gets as far as its
        // encryption, which nobody has set up here.
        select! {
            biased;
            passed = passed => {
                assert!(matches!(passed, Ok(Ok(MixerMessage::SetTrack(None)))), "it waits");
            },
            _ = reconnecting => panic!("connected to nobody"),
        }
        // What needs the connection comes after it.
        assert!(matches!(held.pop_front(), Some(CoreMessage::Disconnect)));
    }

    fn size<A, B, F>(_: impl Fn(A, B) -> F) -> usize {
        size_of::<F>()
    }

    /// A call keeps both tasks for as long as it lasts. Connecting and handling
    /// a message take a moment, so their state has no place in them.
    #[test]
    fn the_tasks_of_a_call_are_small() {
        let core = size(|config, (rx, tx)| runner(config, rx, tx));
        let gateway = size(ws::runner);
        assert!(core <= 2048 && gateway <= 4096, "{core} {gateway}");
    }
}
