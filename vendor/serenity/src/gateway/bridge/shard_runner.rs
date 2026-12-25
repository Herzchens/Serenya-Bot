use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use futures::channel::mpsc::{self, UnboundedReceiver as Receiver, UnboundedSender as Sender};
use futures::StreamExt;
use tokio::sync::RwLock;
use tokio_tungstenite::tungstenite;
use tokio_tungstenite::tungstenite::error::Error as TungsteniteError;
use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
use tracing::{debug, error, info, instrument, trace, warn};
use typemap_rev::TypeMap;

use super::event::ShardStageUpdateEvent;
#[cfg(feature = "collector")]
use super::CollectorCallback;
#[cfg(feature = "voice")]
use super::VoiceGatewayManager;
use super::{ShardId, ShardManager, ShardRunnerMessage};
#[cfg(feature = "cache")]
use crate::cache::Cache;
use crate::client::dispatch::dispatch_model;
use crate::client::{Context, EventHandler, RawEventHandler};
#[cfg(feature = "framework")]
use crate::framework::Framework;
use crate::gateway::{ConnectionStage, GatewayError, ReconnectType, Shard, ShardAction, WsClient};
use crate::http::Http;
use crate::internal::prelude::*;
use crate::internal::tokio::spawn_named;
use crate::model::event::{Event, GatewayEvent};

/// How long to wait before each attempt to resume a session. After the last one
/// a new session is asked for, which costs the bot its voice connections.
const RESUME_WAITS: [Duration; 7] = [
    Duration::ZERO,
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(15),
    Duration::from_secs(15),
];

/// A runner for managing a [`Shard`] and its respective WebSocket client.
pub struct ShardRunner {
    data: Arc<RwLock<TypeMap>>,
    event_handlers: Vec<Arc<dyn EventHandler>>,
    raw_event_handlers: Vec<Arc<dyn RawEventHandler>>,
    #[cfg(feature = "framework")]
    framework: Option<Arc<dyn Framework>>,
    manager: Arc<ShardManager>,
    // channel to receive messages from the shard manager and dispatches
    runner_rx: Receiver<ShardRunnerMessage>,
    // messages that arrived while waiting for the gateway or without a session
    pending: VecDeque<ShardRunnerMessage>,
    // attempts to resume since the shard was last connected
    resumes: usize,
    // channel to send messages to the shard runner from the shard manager
    runner_tx: Sender<ShardRunnerMessage>,
    pub(crate) shard: Shard,
    #[cfg(feature = "voice")]
    voice_manager: Option<Arc<dyn VoiceGatewayManager + 'static>>,
    #[cfg(feature = "cache")]
    pub cache: Arc<Cache>,
    pub http: Arc<Http>,
    #[cfg(feature = "collector")]
    pub(crate) collectors: Arc<std::sync::Mutex<Vec<CollectorCallback>>>,
}

impl ShardRunner {
    /// Creates a new runner for a Shard.
    pub fn new(opt: ShardRunnerOptions) -> Self {
        let (tx, rx) = mpsc::unbounded();

        Self {
            runner_rx: rx,
            pending: VecDeque::new(),
            resumes: 0,
            runner_tx: tx,
            data: opt.data,
            event_handlers: opt.event_handlers,
            raw_event_handlers: opt.raw_event_handlers,
            #[cfg(feature = "framework")]
            framework: opt.framework,
            manager: opt.manager,
            shard: opt.shard,
            #[cfg(feature = "voice")]
            voice_manager: opt.voice_manager,
            #[cfg(feature = "cache")]
            cache: opt.cache,
            http: opt.http,
            #[cfg(feature = "collector")]
            collectors: Arc::new(std::sync::Mutex::new(vec![])),
        }
    }

    /// Starts the runner's loop to receive events.
    ///
    /// This runs a loop that performs the following in each iteration:
    ///
    /// 1. checks the receiver for [`ShardRunnerMessage`]s, possibly from the [`ShardManager`], and
    ///    if there is one, acts on it.
    ///
    /// 2. checks if a heartbeat should be sent to the discord Gateway, and if so, sends one.
    ///
    /// 3. attempts to retrieve a message from the WebSocket, processing it into a [`GatewayEvent`].
    ///    This will block for 100ms before assuming there is no message available.
    ///
    /// 4. Checks with the [`Shard`] to determine if the gateway event is specifying an action to
    ///    take (e.g. resuming, reconnecting, heartbeating) and then performs that action, if any.
    ///
    /// 5. Dispatches the event via the Client.
    ///
    /// 6. Go back to 1.
    ///
    /// # Errors
    ///
    /// Returns an error if authentication fails or the intents contained disallowed values.
    ///
    /// [`ShardManager`]: super::ShardManager
    #[instrument(skip(self))]
    pub async fn run(&mut self) -> Result<()> {
        info!("[ShardRunner {:?}] Running", self.shard.shard_info());

        loop {
            trace!("[ShardRunner {:?}] loop iteration started.", self.shard.shard_info());
            if !self.recv().await {
                return Ok(());
            }

            // check heartbeat
            if !self.shard.do_heartbeat().await {
                warn!("[ShardRunner {:?}] Error heartbeating", self.shard.shard_info(),);

                if !self.resume().await {
                    return Ok(());
                }
                continue;
            }

            let pre = self.shard.stage();
            let (event, action, successful) = self.recv_event().await?;
            let post = self.shard.stage();

            if post == ConnectionStage::Connected {
                self.resumes = 0;
            }

            if post != pre {
                self.update_manager().await;

                for event_handler in self.event_handlers.clone() {
                    let context = self.make_context();
                    let event = ShardStageUpdateEvent {
                        new: post,
                        old: pre,
                        shard_id: self.shard.shard_info().id,
                    };
                    spawn_named("dispatch::event_handler::shard_stage_update", async move {
                        event_handler.shard_stage_update(context, event).await;
                    });
                }
            }

            match action {
                Some(ShardAction::Reconnect(ReconnectType::Reidentify)) => {
                    self.request_restart().await;
                    return Ok(());
                },
                Some(ShardAction::Reconnect(ReconnectType::Resume)) => {
                    if !self.resume().await {
                        return Ok(());
                    }
                },
                Some(other) => {
                    if let Err(e) = self.action(&other).await {
                        debug!(
                            "[ShardRunner {:?}] Reconnecting due to error performing {:?}: {:?}",
                            self.shard.shard_info(),
                            other,
                            e
                        );
                        if !self.resume().await {
                            return Ok(());
                        }
                    }
                },
                None => {},
            }

            if let Some(event) = event {
                #[cfg(feature = "collector")]
                self.collectors.lock().expect("poison").retain_mut(|callback| (callback.0)(&event));

                dispatch_model(
                    event,
                    &self.make_context(),
                    #[cfg(feature = "framework")]
                    self.framework.clone(),
                    self.event_handlers.clone(),
                    self.raw_event_handlers.clone(),
                );
            }

            if !successful && !self.shard.stage().is_connecting() {
                self.request_restart().await;
                return Ok(());
            }
            trace!("[ShardRunner {:?}] loop iteration reached the end.", self.shard.shard_info());
        }
    }

    /// Clones the internal copy of the Sender to the shard runner.
    pub(super) fn runner_tx(&self) -> Sender<ShardRunnerMessage> {
        self.runner_tx.clone()
    }

    /// Takes an action that a [`Shard`] has determined should happen and then does it.
    ///
    /// For example, if the shard says that an Identify message needs to be sent, this will do
    /// that.
    ///
    /// # Errors
    ///
    /// Returns
    #[instrument(skip(self, action))]
    async fn action(&mut self, action: &ShardAction) -> Result<()> {
        match *action {
            ShardAction::Reconnect(ReconnectType::Reidentify) => {
                self.request_restart().await;
                Ok(())
            },
            ShardAction::Reconnect(ReconnectType::Resume) => self.shard.resume().await,
            ShardAction::Heartbeat => self.shard.heartbeat().await,
            ShardAction::Identify => self.shard.identify().await,
        }
    }

    // Checks if the ID received to shutdown is equivalent to the ID of the shard this runner is
    // responsible. If so, it shuts down the WebSocket client.
    //
    // Returns whether the WebSocket client is still active.
    //
    // If true, the WebSocket client was _not_ shutdown. If false, it was.
    #[instrument(skip(self))]
    async fn checked_shutdown(&mut self, id: ShardId, close_code: u16) -> bool {
        // First verify the ID so we know for certain this runner is to shutdown.
        if id != self.shard.shard_info().id {
            // Not meant for this runner for some reason, don't shutdown.
            return true;
        }

        // Send a Close Frame to Discord, which allows a bot to "log off"
        drop(
            self.shard
                .client
                .close(Some(CloseFrame {
                    code: close_code.into(),
                    reason: "".into(),
                }))
                .await,
        );

        // In return, we wait for either a Close Frame response, or an error, after which this WS
        // is deemed disconnected from Discord.
        loop {
            match self.shard.client.next().await {
                // Closed, or nothing more will come.
                Some(Ok(tungstenite::Message::Close(_))) | None => break,
                Some(Err(_)) => {
                    warn!(
                        "[ShardRunner {:?}] Received an error awaiting close frame",
                        self.shard.shard_info(),
                    );
                    break;
                },
                _ => {},
            }
        }

        // Inform the manager that shutdown for this shard has finished.
        self.manager.shutdown_finished(id);
        false
    }

    fn make_context(&self) -> Context {
        Context::new(
            Arc::clone(&self.data),
            self,
            self.shard.shard_info().id,
            Arc::clone(&self.http),
            #[cfg(feature = "cache")]
            Arc::clone(&self.cache),
        )
    }

    // Handles a received value over the shard runner rx channel.
    //
    // Returns a boolean on whether the shard runner can continue.
    //
    // This always returns true, except in the case that the shard manager asked the runner to
    // shutdown, or that the connection is broken and a new session is needed.
    #[instrument(skip(self))]
    async fn handle_rx_value(&mut self, msg: ShardRunnerMessage) -> bool {
        let sent = match msg {
            ShardRunnerMessage::Restart(id) => return self.checked_shutdown(id, 4000).await,
            ShardRunnerMessage::Shutdown(id, code) => {
                return self.checked_shutdown(id, code).await
            },
            ShardRunnerMessage::ChunkGuild {
                guild_id,
                limit,
                presences,
                filter,
                nonce,
            } => {
                self.shard
                    .chunk_guild(guild_id, limit, presences, filter, nonce.as_deref())
                    .await
            },
            ShardRunnerMessage::SoundboardSounds {
                guild_ids,
            } => self.shard.request_soundboard_sounds(&guild_ids).await,
            ShardRunnerMessage::Close(code, reason) => {
                let reason = reason.unwrap_or_default();
                let close = CloseFrame {
                    code: code.into(),
                    reason: reason.into(),
                };
                self.shard.client.close(Some(close)).await
            },
            ShardRunnerMessage::Message(msg) => self.shard.client.send(msg).await,
            ShardRunnerMessage::SetActivity(activity) => {
                self.shard.set_activity(activity);
                self.shard.update_presence().await
            },
            ShardRunnerMessage::SetPresence(activity, status) => {
                self.shard.set_presence(activity, status);
                self.shard.update_presence().await
            },
            ShardRunnerMessage::SetStatus(status) => {
                self.shard.set_status(status);
                self.shard.update_presence().await
            },
        };
        let Err(why) = sent else { return true };
        warn!("[ShardRunner {:?}] Cannot send to the gateway: {:?}", self.shard.shard_info(), why);
        self.resume().await
    }

    #[cfg(feature = "voice")]
    #[instrument(skip(self))]
    async fn handle_voice_event(&self, event: &Event) {
        if let Some(voice_manager) = &self.voice_manager {
            match event {
                Event::Ready(_) => {
                    voice_manager
                        .register_shard(self.shard.shard_info().id.0, self.runner_tx.clone())
                        .await;
                },
                Event::VoiceServerUpdate(event) => {
                    if let Some(guild_id) = event.guild_id {
                        voice_manager.server_update(guild_id, &event.endpoint, &event.token).await;
                    }
                },
                Event::VoiceStateUpdate(event) => {
                    if let Some(guild_id) = event.voice_state.guild_id {
                        voice_manager.state_update(guild_id, &event.voice_state).await;
                    }
                },
                _ => {},
            }
        }
    }

    // Receives values over the internal shard runner rx channel and handles them.
    //
    // This will loop over values until there is no longer one.
    //
    // Requests a restart if the sending half of the channel disconnects. This should _never_
    // happen, as the sending half is kept on the runner.
    // Returns whether the shard runner is in a state that can continue.
    #[instrument(skip(self))]
    async fn recv(&mut self) -> bool {
        loop {
            match self.runner_rx.try_recv() {
                Ok(value) => self.pending.push_back(value),
                Err(error) if error.is_closed() => {
                    warn!(
                        "[ShardRunner {:?}] Sending half DC; restarting",
                        self.shard.shard_info(),
                    );

                    self.request_restart().await;
                    return false;
                },
                Err(_) => break,
            }
        }

        // There are no longer any values available.

        while let Some(at) = self.next_due() {
            let Some(value) = self.pending.remove(at) else { break };
            if !self.handle_rx_value(value).await {
                return false;
            }
        }

        true
    }

    /// The message to handle next. Without a session Discord takes anything but
    /// its own handshake for an error, so all but orders to stop wait for one.
    fn next_due(&self) -> Option<usize> {
        let connected = self.shard.stage() == ConnectionStage::Connected;
        self.pending.iter().position(|message| connected || stop_order(message).is_some())
    }

    /// Goes on with the session on a new connection, or asks for a new session if
    /// there is none to go on with. Returns whether this runner goes on.
    #[instrument(skip(self))]
    async fn resume(&mut self) -> bool {
        loop {
            let wait = match self.shard.reconnection_type() {
                ReconnectType::Resume => RESUME_WAITS.get(self.resumes),
                ReconnectType::Reidentify => None,
            };
            let Some(wait) = wait else {
                self.request_restart().await;
                return false;
            };
            self.resumes += 1;
            if !self.pause(*wait).await {
                return false;
            }
            let Err(why) = self.shard.resume().await else { return true };
            warn!(
                "[ShardRunner {:?}] Cannot resume, attempt {} of {}: {}",
                self.shard.shard_info(),
                self.resumes,
                RESUME_WAITS.len(),
                why
            );
        }
    }

    /// Waits without a connection. Returns `false` if told to stop meanwhile.
    async fn pause(&mut self, wait: Duration) -> bool {
        let over = tokio::time::Instant::now() + wait;
        while let Ok(Some(message)) = tokio::time::timeout_at(over, self.runner_rx.next()).await {
            match stop_order(&message) {
                Some((id, code)) => {
                    if !self.checked_shutdown(id, code).await {
                        return false;
                    }
                },
                None => self.pending.push_back(message),
            }
        }
        true
    }

    /// Returns a received event, as well as whether reading the potentially present event was
    /// successful.
    #[instrument(skip(self))]
    async fn recv_event(&mut self) -> Result<(Option<Event>, Option<ShardAction>, bool)> {
        let wait = self.shard.until_heartbeat();
        let Some(gw_event) =
            next_input(&mut self.runner_rx, &mut self.shard.client, &mut self.pending, wait).await
        else {
            // Handled at the top of the next iteration.
            return Ok((None, None, true));
        };
        let gw_event = match gw_event {
            Ok(inner) => Ok(inner),
            Err(Error::Tungstenite(TungsteniteError::Io(_))) => {
                debug!("Attempting to auto-reconnect");

                let action = ShardAction::Reconnect(self.shard.reconnection_type());
                return Ok((None, Some(action), true));
            },
            Err(why) => Err(why),
        };

        let event = match gw_event {
            Ok(Some(event)) => Ok(event),
            Ok(None) => return Ok((None, None, true)),
            Err(why) => Err(why),
        };

        let action = match self.shard.handle_event(&event) {
            Ok(Some(action)) => Some(action),
            Ok(None) => None,
            Err(why) => {
                error!("Shard handler received err: {:?}", why);

                match &why {
                    Error::Gateway(
                        error @ (GatewayError::InvalidAuthentication
                        | GatewayError::InvalidGatewayIntents
                        | GatewayError::DisallowedGatewayIntents),
                    ) => {
                        self.manager.return_with_value(Err(error.clone())).await;

                        return Err(why);
                    },
                    _ => return Ok((None, None, true)),
                }
            },
        };

        if let Ok(GatewayEvent::HeartbeatAck) = event {
            self.update_manager().await;
        }

        #[cfg(feature = "voice")]
        {
            if let Ok(GatewayEvent::Dispatch(_, ref event)) = event {
                self.handle_voice_event(event).await;
            }
        }

        let event = match event {
            Ok(GatewayEvent::Dispatch(_, event)) => Some(event),
            _ => None,
        };

        Ok((event, action, true))
    }

    #[instrument(skip(self))]
    async fn request_restart(&mut self) {
        debug!("[ShardRunner {:?}] Requesting restart", self.shard.shard_info());

        self.update_manager().await;

        let shard_id = self.shard.shard_info().id;
        self.manager.restart_shard(shard_id).await;

        #[cfg(feature = "voice")]
        if let Some(voice_manager) = &self.voice_manager {
            voice_manager.deregister_shard(shard_id.0).await;
        }
    }

    #[instrument(skip(self))]
    async fn update_manager(&self) {
        self.manager
            .update_shard_latency_and_stage(
                self.shard.shard_info().id,
                self.shard.latency(),
                self.shard.stage(),
            )
            .await;
    }
}

/// The shard to stop and the code to close it with, if a message asks for that.
/// All other messages are for Discord.
fn stop_order(message: &ShardRunnerMessage) -> Option<(ShardId, u16)> {
    match message {
        ShardRunnerMessage::Restart(id) => Some((*id, 4000)),
        ShardRunnerMessage::Shutdown(id, code) => Some((*id, *code)),
        _ => None,
    }
}

/// Waits up to `wait` for a message for the shard or an event from the gateway,
/// whichever comes first, and returns the event. A message goes to `pending` instead, and
/// then there is no event. Reading the gateway first delayed every message, a
/// voice join among them, by up to the gateway read timeout.
///
/// Dropping the gateway read is safe: it is only waiting for the next frame,
/// which the stream keeps.
async fn next_input(
    rx: &mut Receiver<ShardRunnerMessage>,
    client: &mut WsClient,
    pending: &mut VecDeque<ShardRunnerMessage>,
    wait: Duration,
) -> Option<Result<Option<GatewayEvent>>> {
    tokio::select! {
        biased;
        message = rx.next() => {
            // A closed channel leaves nothing; the next `recv` notices it.
            pending.extend(message);
            None
        },
        event = client.recv_json(wait) => Some(event),
    }
}

/// Options to be passed to [`ShardRunner::new`].
pub struct ShardRunnerOptions {
    pub data: Arc<RwLock<TypeMap>>,
    pub event_handlers: Vec<Arc<dyn EventHandler>>,
    pub raw_event_handlers: Vec<Arc<dyn RawEventHandler>>,
    #[cfg(feature = "framework")]
    pub framework: Option<Arc<dyn Framework>>,
    pub manager: Arc<ShardManager>,
    pub shard: Shard,
    #[cfg(feature = "voice")]
    pub voice_manager: Option<Arc<dyn VoiceGatewayManager>>,
    #[cfg(feature = "cache")]
    pub cache: Arc<Cache>,
    pub http: Arc<Http>,
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use futures::SinkExt;

    use super::*;
    use crate::model::user::OnlineStatus;

    /// A gateway that accepts the connection and then says nothing.
    async fn silent_gateway() -> (WsClient, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let _ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            std::future::pending::<()>().await;
        });
        let url = url::Url::parse(&format!("ws://{addr}")).unwrap();
        (WsClient::connect(url).await.unwrap(), server)
    }

    #[tokio::test]
    async fn a_message_for_the_shard_does_not_wait_for_the_gateway() {
        let (mut client, server) = silent_gateway().await;
        let (tx, mut rx) = mpsc::unbounded();

        // Songbird asks to join while the runner is already waiting on the gateway.
        let send = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            tx.unbounded_send(ShardRunnerMessage::SetStatus(OnlineStatus::Online)).unwrap();
            tx
        });
        let start = Instant::now();
        let mut pending = VecDeque::new();
        let wait = Duration::from_millis(500);
        while let Some(event) = next_input(&mut rx, &mut client, &mut pending, wait).await {
            assert!(matches!(event, Ok(None)), "the gateway sent nothing");
        }
        let waited = start.elapsed();

        assert_eq!(pending.len(), 1);
        assert!(waited < Duration::from_millis(200), "waited {waited:?}");
        drop(send.await);
        server.abort();
    }

    /// The runner once woke up twice a second to see whether a heartbeat was
    /// due.
    #[tokio::test]
    async fn a_quiet_gateway_is_left_alone_until_the_next_heartbeat() {
        let (mut client, server) = silent_gateway().await;
        let (_tx, mut rx) = mpsc::unbounded();
        let wait = Duration::from_millis(1500);
        let start = Instant::now();
        let event = next_input(&mut rx, &mut client, &mut VecDeque::new(), wait).await;
        assert!(matches!(event, Some(Ok(None))), "the gateway sent nothing");
        assert!(start.elapsed() >= wait, "woke up after {:?}", start.elapsed());
        server.abort();
    }

    type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

    /// A gateway of its own and a manager with one shard on it.
    struct Gateway {
        listener: Option<tokio::net::TcpListener>,
        address: std::net::SocketAddr,
        manager: Arc<ShardManager>,
    }

    impl Gateway {
        async fn new() -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let (manager, _) = ShardManager::new(crate::gateway::ShardManagerOptions {
                data: Arc::default(),
                event_handlers: vec![],
                raw_event_handlers: vec![],
                #[cfg(feature = "framework")]
                framework: Arc::default(),
                shard_index: 0,
                shard_init: 1,
                shard_total: 1,
                #[cfg(feature = "voice")]
                voice_manager: None,
                // Only a new session may ask here; see `ready`.
                ws_url: Arc::new(tokio::sync::Mutex::new(format!("ws://{address}/new"))),
                #[cfg(feature = "cache")]
                cache: Arc::default(),
                http: Arc::new(Http::new("token")),
                intents: crate::model::gateway::GatewayIntents::empty(),
                presence: None,
            });
            manager.initialize().unwrap();
            Self {
                listener: Some(listener),
                address,
                manager,
            }
        }

        /// The next connection, greeted, with the path it asked for.
        async fn accept(&mut self, heartbeat: u64) -> (Socket, String) {
            let listener = self.listener.as_ref().unwrap();
            let accepted = tokio::time::timeout(Duration::from_secs(20), listener.accept());
            let (stream, _) = accepted.await.expect("the shard did not come back").unwrap();
            let mut path = String::new();
            let note = |request: &tungstenite::handshake::server::Request, response| {
                path = request.uri().path().to_owned();
                Ok(response)
            };
            let mut socket = tokio_tungstenite::accept_hdr_async(stream, note).await.unwrap();
            let hello = format!(r#"{{"op":10,"d":{{"heartbeat_interval":{heartbeat}}}}}"#);
            socket.send(tungstenite::Message::text(hello)).await.unwrap();
            (socket, path)
        }

        /// A connection that has just got its session.
        async fn connected(&mut self, heartbeat: u64) -> Socket {
            let (mut socket, path) = self.accept(heartbeat).await;
            assert_eq!(path, "/new");
            assert_eq!(told(&mut socket).await["op"], 2);
            let ready = serde_json::json!({"op": 0, "s": 1, "t": "READY", "d": {
                "v": 10, "guilds": [], "session_id": "first", "shard": [0, 1],
                "resume_gateway_url": format!("ws://{}/resume", self.address),
                "user": {"id": "1", "username": "bot", "discriminator": "0", "avatar": null},
                "application": {"id": "1", "flags": 0},
            }});
            socket.send(tungstenite::Message::text(ready.to_string())).await.unwrap();
            while self.manager.runners.lock().await[&ShardId(0)].stage
                != crate::gateway::ConnectionStage::Connected
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            socket
        }

        async fn resumed(&mut self) -> Socket {
            let (mut socket, path) = self.accept(60_000).await;
            let resume = told(&mut socket).await;
            assert_eq!(resume["op"], 6, "a new session instead of the old one: {resume}");
            assert_eq!(resume["d"]["session_id"], "first");
            assert_eq!(resume["d"]["seq"], 1);
            assert_eq!(path, "/resume");
            socket
        }

        async fn set_status(&self, status: OnlineStatus) {
            self.manager.runners.lock().await[&ShardId(0)].runner_tx.set_status(status);
        }
    }

    /// What the shard says next, other than a heartbeat.
    async fn told(socket: &mut Socket) -> serde_json::Value {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(10), socket.next()).await;
            let message = message.expect("the shard says nothing").unwrap().unwrap();
            let said: serde_json::Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            if said["op"] != 1 {
                return said;
            }
        }
    }

    /// Discord ends the voice connections of a session that is given up, so a
    /// lost heartbeat once cost every call.
    #[tokio::test]
    async fn an_unanswered_heartbeat_keeps_the_session() {
        let mut gateway = Gateway::new().await;
        let _unanswered = gateway.connected(100).await;
        gateway.resumed().await;
    }

    #[tokio::test]
    async fn a_short_loss_of_the_network_keeps_the_session() {
        let mut gateway = Gateway::new().await;
        let socket = gateway.connected(60_000).await;
        gateway.listener = None;
        drop(socket);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        gateway.listener = Some(tokio::net::TcpListener::bind(gateway.address).await.unwrap());
        gateway.resumed().await;
    }

    /// The runner ended without a word when it could not send, and the bot was
    /// offline until somebody restarted it.
    #[tokio::test]
    async fn a_message_to_a_broken_connection_does_not_end_the_shard() {
        let mut gateway = Gateway::new().await;
        let socket = gateway.connected(60_000).await;
        // The close arrives with the messages, which are handled first.
        gateway.set_status(OnlineStatus::Idle).await;
        drop(socket);
        for _ in 0..50 {
            gateway.set_status(OnlineStatus::Idle).await;
        }
        gateway.resumed().await;
    }

    /// A message between the two would end the new connection.
    #[tokio::test]
    async fn a_message_waits_until_the_session_is_back() {
        let mut gateway = Gateway::new().await;
        drop(gateway.connected(60_000).await);
        let mut socket = gateway.resumed().await;
        gateway.set_status(OnlineStatus::DoNotDisturb).await;
        let early = tokio::time::timeout(Duration::from_millis(300), told(&mut socket)).await;
        assert!(early.is_err(), "sent before the session was back: {early:?}");
        let resumed = r#"{"op":0,"s":2,"t":"RESUMED","d":{"_trace":[]}}"#;
        socket.send(tungstenite::Message::text(resumed)).await.unwrap();
        let said = told(&mut socket).await;
        assert_eq!((&said["op"], &said["d"]["status"]), (&3.into(), &"dnd".into()));
    }

    /// The restart waited five seconds for the runner that had asked for it.
    #[tokio::test]
    async fn a_refused_session_is_replaced_without_waiting_for_oneself() {
        let mut gateway = Gateway::new().await;
        let mut socket = gateway.connected(60_000).await;
        // Sessions may not begin more often than every five seconds.
        tokio::time::sleep(Duration::from_secs(5)).await;
        let start = Instant::now();
        let refused = r#"{"op":9,"d":false}"#;
        socket.send(tungstenite::Message::text(refused)).await.unwrap();
        gateway.connected(60_000).await;
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    }
}
