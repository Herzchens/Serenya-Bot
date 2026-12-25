use super::message::*;
use crate::{
    driver::tasks::error::DaveReinitError,
    events::{context_data::HeartbeatData, CoreContext},
    model::{
        payload::{Heartbeat, Speaking},
        CloseCode as VoiceCloseCode,
        Event as GatewayEvent,
        FromPrimitive,
        SpeakingState,
    },
    ws::{Error as WsError, WsStream},
    ConnectionInfo,
};
use flume::Receiver;
use rand::{distr::Uniform, RngExt};
use serenity_voice_model::{
    id::UserId,
    payload::{
        DaveMlsCommitWelcome,
        DaveMlsInvalidCommitWelcome,
        DaveMlsKeyPackage,
        DaveMlsProposalsOperationType,
        DaveTransitionReady,
    },
};
use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU16,
    sync::{
        atomic::{AtomicU16, Ordering},
        Arc,
        RwLock,
        RwLockWriteGuard,
    },
    time::Duration,
};
use tokio::{
    select,
    time::{sleep_until, Instant},
};
#[cfg(feature = "tungstenite")]
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tracing::{debug, error, info, instrument, trace, warn};

/// What Discord was told about this end speaking.
///
/// A new connection has told it nothing, and that is not the same as silence:
/// clients may still show the bot as speaking from when it left mid-track.
#[derive(Debug)]
struct Told {
    speaking: SpeakingState,
    once: bool,
}

impl Told {
    fn nothing() -> Self {
        Self {
            speaking: SpeakingState::empty(),
            once: false,
        }
    }

    /// What to send so that Discord knows; `None` if it does already.
    fn update(&mut self, is_speaking: bool) -> Option<SpeakingState> {
        if self.once && self.speaking.contains(SpeakingState::MICROPHONE) == is_speaking {
            return None;
        }
        self.once = true;
        self.speaking.set(SpeakingState::MICROPHONE, is_speaking);
        Some(self.speaking)
    }
}

/// Heartbeats in a row without an answer after which the connection is dead.
/// The system itself may take a quarter of an hour to say so, and until then
/// Discord's changes of the encryption keys do not arrive.
const DEAD_AFTER: u32 = 2;

/// The heartbeat whose answer is awaited, and how many before it had none.
#[derive(Default)]
struct Pulse {
    awaited: Option<(u64, Instant)>,
    missing: u32,
}

impl Pulse {
    /// A heartbeat goes out. Reports the one before it if that has no answer.
    fn sent(&mut self, nonce: u64, now: Instant) -> Option<HeartbeatData> {
        let before = self.awaited.replace((nonce, now))?;
        self.missing += 1;
        debug!("No answer to the heartbeat sent {:?} ago", now.duration_since(before.1));
        Some(HeartbeatData { round_trip: None })
    }

    /// An answer arrived. One that is late, and was reported as missing, does
    /// not belong to the heartbeat that is awaited now.
    fn answered(&mut self, nonce: u64, now: Instant) -> Option<HeartbeatData> {
        // Even a late answer shows that somebody is there.
        self.missing = 0;
        let (_, sent) = self.awaited.take_if(|(awaited, _)| *awaited == nonce)?;
        Some(HeartbeatData {
            round_trip: Some(now.duration_since(sent)),
        })
    }

    fn is_dead(&self) -> bool {
        self.missing >= DEAD_AFTER
    }
}

pub(crate) struct AuxNetwork {
    rx: Receiver<WsMessage>,
    ws_client: WsStream,
    dont_send: bool,

    ssrc: u32,
    heartbeat_interval: Duration,

    speaking: Told,
    pulse: Pulse,

    attempt_idx: usize,
    info: ConnectionInfo,

    dave_session: Arc<RwLock<Option<davey::DaveSession>>>,
    /// What the mixer sends through, in whichever session.
    dave_sender: davey::FrameSender,
    dave_protocol_version: Arc<AtomicU16>,
    /// The protocol version of each transition, and the epoch that begins with it.
    dave_pending_transitions: HashMap<u16, (u16, Option<u64>)>,
    /// The version the group is being set up for. What is sent goes on in the old
    /// one until the transition is executed.
    dave_next_version: u16,
    recognized_user_ids: HashSet<UserId>,

    #[cfg(feature = "receive")]
    ssrc_signalling: Arc<SsrcTracker>,
}

/// What a connection hands to its voice gateway task.
pub(crate) struct AuxNetworkSetup {
    pub(crate) evt_rx: Receiver<WsMessage>,
    pub(crate) ws_client: WsStream,
    pub(crate) ssrc: u32,
    pub(crate) heartbeat_interval: f64,
    pub(crate) attempt_idx: usize,
    pub(crate) info: ConnectionInfo,
    pub(crate) dave_session: Arc<RwLock<Option<davey::DaveSession>>>,
    pub(crate) dave_sender: davey::FrameSender,
    pub(crate) dave_protocol_version: Arc<AtomicU16>,
    #[cfg(feature = "receive")]
    pub(crate) ssrc_signalling: Arc<SsrcTracker>,
}

impl AuxNetwork {
    pub(crate) fn new(setup: AuxNetworkSetup) -> Self {
        let AuxNetworkSetup {
            evt_rx,
            ws_client,
            ssrc,
            heartbeat_interval,
            attempt_idx,
            info,
            dave_session,
            dave_sender,
            dave_protocol_version,
            #[cfg(feature = "receive")]
            ssrc_signalling,
        } = setup;
        let mut recognized_user_ids = HashSet::new();

        recognized_user_ids.insert(info.user_id.into());

        Self {
            rx: evt_rx,
            ws_client,
            dont_send: false,

            ssrc,
            heartbeat_interval: Duration::from_secs_f64(heartbeat_interval / 1000.0),

            speaking: Told::nothing(),
            pulse: Pulse::default(),

            attempt_idx,
            info,

            dave_session,
            dave_sender,
            dave_next_version: dave_protocol_version.load(Ordering::Relaxed),
            dave_protocol_version,
            dave_pending_transitions: HashMap::new(),
            recognized_user_ids,

            #[cfg(feature = "receive")]
            ssrc_signalling,
        }
    }

    #[instrument(skip(self))]
    async fn run(&mut self, interconnect: &mut Interconnect) {
        let mut next_heartbeat = Instant::now() + self.heartbeat_interval;

        loop {
            let mut ws_error = false;
            let mut should_reconnect = false;
            let mut ws_reason = None;

            let hb = sleep_until(next_heartbeat);

            select! {
                // Biased polling (polling from top to bottom) is needed to process WebSocket events
                // queued in the initial handshake (messages before SessionDescription). One of the
                // events queued is ClientsConnect, which is needed to correctly keep track of
                // recognized_user_ids and to correctly process DaveMlsProposals.
                biased;

                () = hb => {
                    ws_error = match self.send_heartbeat(interconnect).await {
                        Err(e) => {
                            should_reconnect = ws_error_is_not_final(&e);
                            ws_reason = Some((&e).into());
                            true
                        },
                        _ => false,
                    };
                    next_heartbeat = self.next_heartbeat();
                }
                inner_msg = self.rx.recv_async() => {
                    match inner_msg {
                        Ok(WsMessage::Ws(data)) => {
                            self.ws_client = *data;
                            self.pulse = Pulse::default();
                            next_heartbeat = self.next_heartbeat();
                            self.dont_send = false;
                        },
                        Ok(WsMessage::ReplaceInterconnect(i)) => {
                            *interconnect = i;
                        },
                        Ok(WsMessage::SetKeepalive(keepalive)) => {
                            self.heartbeat_interval = Duration::from_secs_f64(keepalive / 1000.0);
                            next_heartbeat = self.next_heartbeat();
                        },
                        Ok(WsMessage::Speaking(is_speaking)) => {
                            let change = if self.dont_send { None } else { self.speaking.update(is_speaking) };
                            if let Some(speaking) = change {
                                info!("Changing to {speaking:?}");

                                let ssu_status = self.ws_client
                                    .send_json(&GatewayEvent::from(Speaking {
                                        delay: Some(0),
                                        speaking,
                                        ssrc: self.ssrc,
                                        user_id: None,
                                    }))
                                    .await;

                                ws_error |= match ssu_status {
                                    Err(e) => {
                                        should_reconnect = ws_error_is_not_final(&e);
                                        ws_reason = Some((&e).into());
                                        true
                                    },
                                    _ => false,
                                }
                            }
                        },
                        Ok(WsMessage::Deliver(msg)) => {
                            ws_error |= match Box::pin(self.process_ws(interconnect, msg)).await {
                                Err(e) => {
                                    should_reconnect = ws_error_is_not_final(&e);
                                    ws_reason = Some((&e).into());
                                    true
                                }
                                _ => false,
                            }
                        },
                        Err(flume::RecvError::Disconnected) => {
                            break;
                        },
                    }
                }
                ws_msg = self.ws_client.recv_event_no_timeout(), if !self.dont_send => {
                    ws_error = match ws_msg {
                        Err(e) => {
                            should_reconnect = ws_error_is_not_final(&e);
                            ws_reason = Some((&e).into());
                            true
                        },
                        Ok(Some(msg)) => {
                            match Box::pin(self.process_ws(interconnect, msg)).await {
                                Err(e) => {
                                    should_reconnect = ws_error_is_not_final(&e);
                                    ws_reason = Some((&e).into());
                                    true
                                },
                                _ => false
                            }
                        },
                        _ => false,
                    };
                }
            }

            if ws_error {
                self.dont_send = true;

                if should_reconnect {
                    drop(interconnect.core.send(CoreMessage::Reconnect));
                } else {
                    drop(interconnect.core.send(CoreMessage::SignalWsClosure(
                        self.attempt_idx,
                        self.info.clone(),
                        ws_reason,
                    )));
                    break;
                }
            }
        }
    }

    fn next_heartbeat(&self) -> Instant {
        Instant::now() + self.heartbeat_interval
    }

    async fn send_heartbeat(&mut self, interconnect: &Interconnect) -> Result<(), WsError> {
        // Discord have suddenly, mysteriously, started rejecting
        // ints-as-strings. Keep JS happy here, I suppose...
        const JS_MAX_INT: u64 = (1u64 << 53) - 1;
        let nonce_range =
            Uniform::new(0, JS_MAX_INT).expect("uniform range is finite and nonempty");
        let nonce = rand::rng().sample(nonce_range);
        trace!("Sent heartbeat {:?}", self.speaking);

        if !self.dont_send {
            self.ws_client
                .send_json(&GatewayEvent::from(Heartbeat {
                    nonce,
                    seq_ack: self.ws_client.last_seq(),
                }))
                .await?;
            report(interconnect, self.pulse.sent(nonce, Instant::now()));
            if self.pulse.is_dead() {
                warn!("The voice gateway does not answer; resuming on a new connection");
                return Err(WsError::WsClosed(None));
            }
        }

        Ok(())
    }

    async fn process_ws(
        &mut self,
        interconnect: &Interconnect,
        value: GatewayEvent,
    ) -> Result<(), WsError> {
        match value {
            GatewayEvent::Speaking(ev) => {
                #[cfg(feature = "receive")]
                if let Some(user_id) = &ev.user_id {
                    self.ssrc_signalling.user_ssrc_map.lock().insert(*user_id, ev.ssrc);
                    self.ssrc_signalling.ssrc_user_map.lock().insert(ev.ssrc, *user_id);
                }

                drop(interconnect.events.send(EventMessage::FireCoreEvent(
                    CoreContext::SpeakingStateUpdate(ev),
                )));
            },
            GatewayEvent::ClientConnect(ev) => {
                debug!("Received discontinued ClientConnect: {:?}", ev);
            },
            GatewayEvent::ClientDisconnect(ev) => {
                #[cfg(feature = "receive")]
                {
                    self.ssrc_signalling.disconnected_users.lock().insert(ev.user_id);
                }

                self.recognized_user_ids.remove(&ev.user_id);

                drop(interconnect.events.send(EventMessage::FireCoreEvent(
                    CoreContext::ClientDisconnect(ev),
                )));
            },
            GatewayEvent::ClientsConnect(ev) => {
                self.recognized_user_ids.extend(&ev.user_ids);
            },
            GatewayEvent::HeartbeatAck(ev) => {
                let answered = self.pulse.answered(ev.nonce, Instant::now());
                if answered.is_none() {
                    debug!("Late answer to heartbeat {}.", ev.nonce);
                }
                report(interconnect, answered);
            },
            GatewayEvent::DavePrepareTransition(ev) => {
                self.dave_pending_transitions
                    .insert(ev.transition_id, (ev.protocol_version, None));

                if ev.transition_id == 0 {
                    self.execute_dave_transition(ev.transition_id);
                } else if ev.protocol_version == 0 {
                    if let Some(ref mut dave_session) = *dave_lock(&self.dave_session) {
                        dave_session.set_passthrough_mode(true, Some(120));
                    }

                    self.ws_client
                        .send_json(&GatewayEvent::from(DaveTransitionReady {
                            transition_id: ev.transition_id,
                            protocol_version: ev.protocol_version,
                        }))
                        .await?;
                }
            },
            GatewayEvent::DaveExecuteTransition(ev) => {
                self.execute_dave_transition(ev.transition_id);
            },
            GatewayEvent::DavePrepareEpoch(ev) if ev.epoch == 1 => {
                self.dave_next_version = ev.protocol_version;
                if ev.protocol_version == 0 {
                    self.dave_protocol_version.store(0, Ordering::Relaxed);
                }
                // Those keys are gone.
                for (_, epoch) in self.dave_pending_transitions.values_mut() {
                    *epoch = None;
                }
                match self.reinit_dave_session().await {
                    Err(DaveReinitError::Ws(e)) => return Err(e),
                    Err(e) => {
                        warn!(error = ?e, "failed to reinitialize DAVE session");
                    },
                    _ => {},
                }
            },
            GatewayEvent::DaveMlsExternalSender(ev) => {
                if let Some(ref mut dave_session) = *dave_lock(&self.dave_session) {
                    if let Err(e) = dave_session.set_external_sender(&ev.external_sender) {
                        warn!(error = ?e, "error setting MLS external sender");
                    }
                }
            },
            GatewayEvent::DaveMlsProposals(ev) => {
                let operation_type = match ev.operation_type {
                    DaveMlsProposalsOperationType::Append => davey::ProposalsOperationType::APPEND,
                    DaveMlsProposalsOperationType::Revoke => davey::ProposalsOperationType::REVOKE,
                };
                let result = if let Some(ref mut dave_session) = *dave_lock(&self.dave_session)
                {
                    match dave_session.process_proposals(
                        operation_type,
                        &ev.proposals,
                        Some(
                            &self
                                .recognized_user_ids
                                .iter()
                                .map(|u| u.0)
                                .collect::<Vec<_>>(),
                        ),
                    ) {
                        Ok(result) => result,
                        Err(e) => {
                            warn!(error = ?e, "error processing MLS proposals");
                            None
                        },
                    }
                } else {
                    None
                };

                if let Some(commit_welcome) = result {
                    self.ws_client
                        .send_binary(&GatewayEvent::from(DaveMlsCommitWelcome {
                            commit: commit_welcome.commit,
                            welcome: commit_welcome.welcome,
                        }))
                        .await?;
                }
            },
            GatewayEvent::DaveMlsAnnounceCommitTransition(ev) => {
                match self.dave_process_commit(&ev.commit_message) {
                    Some(Ok(())) if ev.transition_id != 0 => {
                        let protocol_version = self.dave_next_version;

                        self.dave_pending_transitions
                            .insert(ev.transition_id, (protocol_version, self.dave_epoch()));
                        self.ws_client
                            .send_json(&GatewayEvent::from(DaveTransitionReady {
                                transition_id: ev.transition_id,
                                protocol_version,
                            }))
                            .await?;
                    },
                    Some(Err(e)) => {
                        warn!("MLS commit errored: {e:?}");
                        self.ws_client
                            .send_json(&GatewayEvent::from(DaveMlsInvalidCommitWelcome {
                                transition_id: ev.transition_id,
                            }))
                            .await?;
                        match self.reinit_dave_session().await {
                            Err(DaveReinitError::Ws(e)) => return Err(e),
                            Err(e) => {
                                warn!(error = ?e, "failed to reinitialize DAVE session");
                            },
                            _ => {},
                        }
                    },
                    // There is nothing to wait for.
                    Some(Ok(())) => self.dave_begin(),
                    None => {},
                }
            },
            GatewayEvent::DaveMlsWelcome(ev) => match self.dave_process_welcome(&ev.welcome) {
                Some(Ok(())) if ev.transition_id != 0 => {
                    let protocol_version = self.dave_next_version;

                    self.dave_pending_transitions
                        .insert(ev.transition_id, (protocol_version, self.dave_epoch()));
                    self.ws_client
                        .send_json(&GatewayEvent::from(DaveTransitionReady {
                            transition_id: ev.transition_id,
                            protocol_version,
                        }))
                        .await?;
                },

                Some(Err(e)) => {
                    warn!("MLS welcome errored: {e:?}");
                    self.ws_client
                        .send_json(&GatewayEvent::from(DaveMlsInvalidCommitWelcome {
                            transition_id: ev.transition_id,
                        }))
                        .await?;
                    match self.reinit_dave_session().await {
                        Err(DaveReinitError::Ws(e)) => return Err(e),
                        Err(e) => {
                            warn!(error = ?e, "failed to reinitialize DAVE session");
                        },
                        _ => {},
                    }
                },
                Some(Ok(())) => self.dave_begin(),
                None => {},
            },
            other => {
                trace!("Received other websocket data: {:?}", other);
            },
        }

        Ok(())
    }

    fn dave_process_commit(
        &mut self,
        commit_message: &[u8],
    ) -> Option<Result<(), davey::errors::ProcessCommitError>> {
        let mut dave_session_lock = dave_lock(&self.dave_session);
        let dave_session = (*dave_session_lock).as_mut()?;

        Some(dave_session.process_commit(commit_message))
    }

    fn dave_process_welcome(
        &mut self,
        welcome: &[u8],
    ) -> Option<Result<(), davey::errors::ProcessWelcomeError>> {
        let mut dave_session_lock = dave_lock(&self.dave_session);
        let dave_session = (*dave_session_lock).as_mut()?;

        Some(dave_session.process_welcome(welcome))
    }

    async fn reinit_dave_session(&mut self) -> Result<(), DaveReinitError> {
        let protocol_version = self.dave_next_version;

        if let Some(dave_protocol_version) = NonZeroU16::new(protocol_version) {
            let user_id = self.info.user_id.0.into();
            let channel_id = self.info.channel_id.0.into();

            let key_package =
                if let Some(ref mut dave_session) = *dave_lock(&self.dave_session) {
                    dave_session.reinit(dave_protocol_version, user_id, channel_id, None)?;
                    dave_session.create_key_package()?
                } else {
                    let mut dave_session =
                        davey::DaveSession::new(dave_protocol_version, user_id, channel_id, None)?;
                    dave_session.set_receiving(cfg!(feature = "receive"));
                    dave_session.set_sender(self.dave_sender.clone());
                    let key_package = dave_session.create_key_package()?;

                    *dave_lock(&self.dave_session) = Some(dave_session);

                    key_package
                };

            self.ws_client
                .send_binary(&GatewayEvent::DaveMlsKeyPackage(DaveMlsKeyPackage {
                    key_package,
                }))
                .await?;
        } else if let Some(ref mut dave_session) = *dave_lock(&self.dave_session) {
            dave_session.reset()?;
            dave_session.set_passthrough_mode(true, Some(10));
        }

        Ok(())
    }

    fn execute_dave_transition(&mut self, transition_id: u16) {
        let Some((new_version, epoch)) = self.dave_pending_transitions.remove(&transition_id)
        else {
            warn!("Received DaveExecuteTransition for unknown transition ID {transition_id}");
            return;
        };
        self.send_in(epoch);
        let old_version = self.dave_protocol_version.load(Ordering::Relaxed);

        self.dave_protocol_version
            .store(new_version, Ordering::Relaxed);

        // Upgraded from transport-only encryption
        if transition_id > 0 && old_version == 0 && new_version != 0 {
            if let Some(ref mut dave_session) = *dave_lock(&self.dave_session) {
                dave_session.set_passthrough_mode(true, Some(10));
            }
        }
    }

    /// What was set up is used from now on.
    fn dave_begin(&self) {
        self.send_in(self.dave_epoch());
        self.dave_protocol_version
            .store(self.dave_next_version, Ordering::Relaxed);
    }

    /// Every listener has the keys of `epoch` by now.
    fn send_in(&self, epoch: Option<u64>) {
        if let (Some(epoch), Some(session)) = (epoch, &mut *dave_lock(&self.dave_session)) {
            session.send_in_epoch(epoch);
        }
    }

    fn dave_epoch(&self) -> Option<u64> {
        let session = dave_lock(&self.dave_session);
        session.as_ref()?.epoch().map(|epoch| epoch.as_u64())
    }
}

/// The DAVE session behind its lock. A panic while it was held may have left the
/// session half-updated, so a poisoned lock yields no session: the mixer then
/// drops outgoing frames until the next epoch builds a fresh one.
fn dave_lock(
    session: &RwLock<Option<davey::DaveSession>>,
) -> RwLockWriteGuard<'_, Option<davey::DaveSession>> {
    session.write().unwrap_or_else(|poisoned| {
        error!("DAVE session lock was poisoned; discarding the session");
        session.clear_poison();
        let mut guard = poisoned.into_inner();
        if let Some(broken) = guard.take() {
            broken.sender().forget();
        }
        guard
    })
}

#[instrument(skip(interconnect, aux))]
pub(crate) async fn runner(mut interconnect: Interconnect, mut aux: AuxNetwork) {
    trace!("WS thread started.");
    aux.run(&mut interconnect).await;
    trace!("WS thread finished.");
}

fn ws_error_is_not_final(err: &WsError) -> bool {
    match err {
        #[cfg(feature = "tungstenite")]
        WsError::WsClosed(Some(frame)) => match frame.code {
            CloseCode::Library(l) =>
                if let Some(code) = VoiceCloseCode::from_u16(l) {
                    code.should_resume()
                } else {
                    true
                },
            _ => true,
        },
        #[cfg(feature = "tws")]
        WsError::WsClosed(Some(code)) => match (*code).into() {
            code @ 4000..=4999_u16 =>
                if let Some(code) = VoiceCloseCode::from_u16(code) {
                    code.should_resume()
                } else {
                    true
                },
            _ => true,
        },
        e => {
            debug!("Error sending/receiving ws {:?}.", e);
            true
        },
    }
}

/// Tells whoever listens how a heartbeat went.
fn report(interconnect: &Interconnect, heartbeat: Option<HeartbeatData>) {
    if let Some(data) = heartbeat {
        // The driver is going away when nobody takes it.
        drop(interconnect.events.send(EventMessage::FireCoreEvent(
            CoreContext::DriverHeartbeat(data),
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_connection_says_that_it_is_silent() {
        let mut told = Told::nothing();
        assert_eq!(told.update(false), Some(SpeakingState::empty()));
        assert_eq!(told.update(false), None);
        assert_eq!(told.update(true), Some(SpeakingState::MICROPHONE));
        assert_eq!(told.update(true), None);
        assert_eq!(told.update(false), Some(SpeakingState::empty()));
    }

    #[test]
    fn a_heartbeat_is_measured_and_a_missing_answer_reported_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let took = |ms| {
            Some(HeartbeatData {
                round_trip: Some(Duration::from_millis(ms)),
            })
        };
        let missing = Some(HeartbeatData { round_trip: None });

        let mut pulse = Pulse::default();
        assert_eq!(pulse.sent(1, at(0)), None);
        assert_eq!(pulse.answered(1, at(80)), took(80));
        assert_eq!(pulse.answered(1, at(90)), None);

        assert_eq!(pulse.sent(2, at(1000)), None);
        assert_eq!(pulse.sent(3, at(2000)), missing);
        // Too late to say anything about the third.
        assert_eq!(pulse.answered(2, at(2010)), None);
        assert_eq!(pulse.answered(3, at(2300)), took(300));
        assert_eq!(pulse.sent(4, at(3000)), None);
    }

    #[test]
    fn a_connection_without_answers_is_dead_and_one_with_late_answers_is_not() {
        let now = Instant::now();
        let mut pulse = Pulse::default();
        for nonce in 0..10 {
            pulse.sent(nonce, now);
            assert!(!pulse.is_dead());
            if nonce > 0 {
                pulse.answered(nonce - 1, now);
            }
        }
        pulse.sent(10, now);
        assert!(!pulse.is_dead(), "one lost answer");
        pulse.sent(11, now);
        assert!(pulse.is_dead());
    }
}
