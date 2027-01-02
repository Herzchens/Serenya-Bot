//! One task per active guild owns the [`SessionState`]. Work sent to it is
//! synchronous; anything slow happens in the backend, which reports back by
//! posting further work.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use tokio::sync::{Mutex, OwnedMutexGuard, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use super::quality::Sample;
use super::state::{Effect, SessionSettings, SessionState, TimerKind};
use crate::language;

/// Pending messages per guild before senders wait.
const MAILBOX: usize = 64;

/// Executes side effects. Implementations must not block.
pub trait Backend: Send + Sync + 'static {
    /// Handles every effect except timers.
    fn execute(&self, session: &SessionHandle, effect: Effect);
    /// Source position of the audio that has been played.
    fn position(&self) -> Duration;
    /// Steps of the playing song that had no audio in time.
    fn gaps(&self) -> u64;
}

type Work = Box<dyn FnOnce(&mut SessionState, Duration) + Send>;

enum Message {
    Work(Work),
    Timer(TimerKind, u64),
    Watch(Watcher),
    Heartbeat(Sample),
    Close,
}

/// Called after anything the panel shows has changed, and when the session
/// ends. It must not block.
pub type Watcher = Box<dyn Fn() + Send>;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{}", crate::tr!("error.session_ended"))]
pub struct SessionClosed;

/// Cheap handle to a session actor.
#[derive(Clone)]
pub struct SessionHandle {
    tx: mpsc::Sender<Message>,
    /// Held from looking where the bot is to having it somewhere else.
    moving: Arc<Mutex<()>>,
    /// Closed, never written, when the actor ends.
    ended: watch::Receiver<()>,
    /// The text channel for what nobody has asked for just now.
    pub posts_to: Arc<AtomicU64>,
}

impl SessionHandle {
    pub fn spawn(
        settings: SessionSettings,
        backend: Arc<dyn Backend>,
        prepare: impl FnOnce(&mut SessionState),
    ) -> (Self, JoinHandle<()>) {
        Self::spawn_posting(Arc::default(), settings, backend, prepare)
    }

    /// The same, where `backend` posts to the text channel in `posts_to`.
    pub fn spawn_posting(
        posts_to: Arc<AtomicU64>,
        settings: SessionSettings,
        backend: Arc<dyn Backend>,
        prepare: impl FnOnce(&mut SessionState),
    ) -> (Self, JoinHandle<()>) {
        let (tx, rx) = mpsc::channel(MAILBOX);
        let (alive, ended) = watch::channel(());
        let handle = Self {
            tx,
            moving: Arc::default(),
            ended,
            posts_to,
        };
        let mut state = SessionState::new(settings);
        prepare(&mut state);
        // The actor holds only a weak sender so that dropping every external
        // handle ends it.
        let weak = handle.tx.downgrade();
        let (moving, ended) = (handle.moving.clone(), handle.ended.clone());
        let posts_to = handle.posts_to.clone();
        let task = crate::logging::spawn(async move {
            run(state, backend, rx, weak, moving, ended, posts_to).await;
            drop(alive);
        });
        (handle, task)
    }

    /// Runs `work` inside the actor and returns its result.
    pub async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut SessionState, Duration) -> T + Send + 'static,
    ) -> Result<T, SessionClosed> {
        let (reply, result) = oneshot::channel();
        self.post(move |state, position| {
            let _ = reply.send(work(state, position));
        })
        .await?;
        result.await.map_err(|_| SessionClosed)
    }

    /// Posts an event without waiting for it to be processed. What it makes the
    /// session say is in the language spoken here.
    pub async fn post(
        &self,
        work: impl FnOnce(&mut SessionState, Duration) + Send + 'static,
    ) -> Result<(), SessionClosed> {
        let work: Work = match language::spoken() {
            Some(tongue) => Box::new(move |state, position| {
                language::spoken_in(tongue, || work(state, position));
            }),
            None => Box::new(work),
        };
        self.tx
            .send(Message::Work(work))
            .await
            .map_err(|_| SessionClosed)
    }

    /// Stops the actor after pending work.
    pub async fn watch(&self, watcher: Watcher) -> Result<(), SessionClosed> {
        self.tx
            .send(Message::Watch(watcher))
            .await
            .map_err(|_| SessionClosed)
    }

    /// How the voice server answered a heartbeat; the gaps are added here.
    pub async fn heartbeat(&self, sample: Sample) -> Result<(), SessionClosed> {
        self.tx
            .send(Message::Heartbeat(sample))
            .await
            .map_err(|_| SessionClosed)
    }

    pub async fn close(&self) {
        // A closed channel already means there is nothing left to stop.
        let _ = self.tx.send(Message::Close).await;
    }

    /// Waits until no other command is bringing the bot to a channel. Connecting
    /// happens outside the actor, so without this two commands could both find
    /// the bot free.
    pub async fn moving(&self) -> OwnedMutexGuard<()> {
        self.moving.clone().lock_owned().await
    }

    /// Whether a command is bringing the bot to a channel right now.
    pub fn is_moving(&self) -> bool {
        self.moving.try_lock().is_err()
    }

    /// Whether this is the only handle: no command or playback is at work on
    /// the session.
    pub fn is_alone(&self) -> bool {
        self.tx.strong_count() == 1
    }

    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    /// Completes when the session ends, without being a handle to it.
    pub fn ended(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut ended = self.ended.clone();
        async move {
            // Nothing is ever sent: only the end wakes this.
            while ended.changed().await.is_ok() {}
        }
    }
}

async fn run(
    mut state: SessionState,
    backend: Arc<dyn Backend>,
    mut rx: mpsc::Receiver<Message>,
    weak: mpsc::WeakSender<Message>,
    moving: Arc<Mutex<()>>,
    ended: watch::Receiver<()>,
    posts_to: Arc<AtomicU64>,
) {
    let mut timers: HashMap<TimerKind, JoinHandle<()>> = HashMap::new();
    let mut watcher: Option<Watcher> = None;
    let mut shown = state.fingerprint();
    while let Some(message) = rx.recv().await {
        // What nobody asked for is said in the language of who was heard last.
        let tongue = state.tongue.clone();
        match message {
            Message::Work(work) => {
                language::spoken_in(tongue, || work(&mut state, backend.position()));
            }
            Message::Timer(kind, token) => {
                language::spoken_in(tongue, || state.on_timer(kind, token));
            }
            Message::Heartbeat(sample) => state.on_heartbeat(Sample {
                gaps: backend.gaps(),
                ..sample
            }),
            Message::Watch(new) => watcher = Some(new),
            Message::Close => break,
        }
        let now = state.fingerprint();
        if now != shown {
            shown = now;
            state.changes += 1;
            if let Some(watcher) = &watcher {
                watcher();
            }
        }
        for effect in state.take_effects() {
            match effect {
                Effect::Arm { kind, after, token } => {
                    let weak = weak.clone();
                    let timer = crate::logging::spawn(async move {
                        tokio::time::sleep(after).await;
                        if let Some(tx) = weak.upgrade() {
                            // Failure means the session already ended.
                            let _ = tx.send(Message::Timer(kind, token)).await;
                        }
                    });
                    if let Some(old) = timers.insert(kind, timer) {
                        old.abort();
                    }
                }
                Effect::Disarm(kind) => {
                    if let Some(old) = timers.remove(&kind) {
                        old.abort();
                    }
                }
                other => {
                    if let Some(tx) = weak.upgrade() {
                        let (moving, ended) = (moving.clone(), ended.clone());
                        let session = SessionHandle {
                            tx,
                            moving,
                            ended,
                            posts_to: posts_to.clone(),
                        };
                        backend.execute(&session, other);
                    }
                }
            }
        }
    }
    for (_, timer) in timers {
        timer.abort();
    }
    // Dropping the queue would lose the work of a sender that has its place but
    // has not put anything there yet, and whoever sent it would wait for good.
    rx.close();
    while rx.recv().await.is_some() {}
    if let Some(watcher) = watcher {
        watcher();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use futures_util::FutureExt;
    use resonare::{MatchMode, ProviderId, TrackInfo};

    use super::*;
    use crate::domain::perms::{Actor, Presence};
    use crate::domain::queue::NewEntry;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<&'static str>>);

    impl Backend for Recorder {
        fn execute(&self, _: &SessionHandle, effect: Effect) {
            let name = match effect {
                Effect::Start(_) => "start",
                Effect::StopAudio => "stop",
                Effect::Disconnect => "disconnect",
                _ => "other",
            };
            if let Ok(mut log) = self.0.lock() {
                log.push(name);
            }
        }

        fn gaps(&self) -> u64 {
            0
        }

        fn position(&self) -> Duration {
            Duration::from_secs(5)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn empty_channel_expiry_is_event_driven_and_cancellable() {
        let backend = Arc::new(Recorder::default());
        let (session, task) =
            SessionHandle::spawn(SessionSettings::default(), backend.clone(), |_| {});
        let user = 7;
        session
            .run(move |s, _| {
                s.on_connected(1);
                s.on_presence(Presence([user].into()), Duration::ZERO);
                let track = TrackInfo::new(ProviderId::Direct, "a", "https://example.com/", "a");
                let actor = Actor {
                    user,
                    in_channel: true,
                    ..Actor::default()
                };
                s.play(actor, vec![NewEntry::by(user, track, MatchMode::Exact)])
            })
            .await
            .unwrap()
            .unwrap();
        let leave = |s: &mut SessionState, at| s.on_presence(Presence::default(), at);
        session.run(leave).await.unwrap();
        tokio::time::sleep(Duration::from_secs(10_000)).await;
        session
            .run(move |s, at| s.on_presence(Presence([user].into()), at))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(10_000)).await;
        assert!(session.run(|s, _| s.is_session_active()).await.unwrap());

        session.run(leave).await.unwrap();
        tokio::time::sleep(Duration::from_secs(10_801)).await;
        assert!(!session.run(|s, _| s.is_session_active()).await.unwrap());
        assert_eq!(
            backend.0.lock().map(|l| l.last().copied()).unwrap_or(None),
            Some("disconnect")
        );

        let mut ended = std::pin::pin!(session.ended());
        assert!(ended.as_mut().now_or_never().is_none());
        assert!(session.is_alone(), "waiting for the end is not a handle");
        session.close().await;
        task.await.unwrap();
        ended.await;
        assert!(session.run(|_, _| ()).await.is_err());
    }

    /// A sender that has its place when the session ends puts its work where
    /// nobody looks any more, and keeps the queue that holds it alive.
    #[tokio::test]
    async fn whoever_asks_while_the_session_ends_gets_an_answer() {
        let backend = Arc::new(Recorder::default());
        let (session, _) = SessionHandle::spawn(SessionSettings::default(), backend, |_| {});
        let place = session.tx.reserve().await.unwrap();
        session.close().await;
        // The actor is gone by now, or waits for this one.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (reply, answer) = oneshot::channel::<()>();
        place.send(Message::Work(Box::new(move |_, _| drop(reply))));
        let answer = tokio::time::timeout(Duration::from_secs(5), answer).await;
        assert!(matches!(answer, Ok(Err(_))), "never answered");
    }
}
