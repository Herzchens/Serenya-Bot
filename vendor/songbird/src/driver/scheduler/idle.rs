use std::{collections::HashMap, time::Duration};

use tokio::time::Instant as TokInstant;
use tracing::info;

use super::*;

const THREAD_CULL_TIMER: Duration = Duration::from_secs(60);

/// An async task responsible for maintaining UDP keepalives and event state for inactive
/// `Mixer` tasks.
pub(crate) struct Idle {
    config: Config,
    cull_timer: Duration,
    tasks: HashMap<TaskId, ParkedMixer>,
    // track taskids which are live to prevent their realloc? unlikely w u64 but still
    pub(crate) stats: Arc<StatBlock>,
    rx: Receiver<SchedulerMessage>,
    tx: Sender<SchedulerMessage>,
    next_id: TaskId,
    next_worker_id: WorkerId,
    workers: Vec<Worker>,
    to_cull: Vec<TaskId>,
    /// When the mixers and workers are looked at next.
    due: TokInstant,
}

impl Idle {
    pub fn new(config: Config) -> (Self, Sender<SchedulerMessage>) {
        let (tx, rx) = flume::unbounded();

        let stats = Arc::default();
        let tasks = HashMap::with_capacity(128);

        let out = Self {
            config,
            cull_timer: THREAD_CULL_TIMER,
            tasks,
            stats,
            rx,
            tx: tx.clone(),
            next_id: TaskId::new(),
            next_worker_id: WorkerId::new(),
            workers: Vec::with_capacity(16),
            to_cull: vec![],
            due: TokInstant::now(),
        };

        (out, tx)
    }

    /// Run the inner task until all external `Scheduler` handles are dropped.
    async fn run(&mut self) {
        while self.run_once().await {}
    }

    /// Run one 'tick' of idle thread maintenance.
    ///
    /// This is a priority system over 2 main tasks:
    ///  1) handle scheduling/upgrade/action requests for mixers
    ///  2) [when one is due] tick the main timer for each task, send keepalive
    ///     if needed, reclaim & cull workers. That is every 20ms only while an
    ///     event waits for a point in time.
    ///
    /// Idle mixers spawn an async task each to forward their `MixerMessage`s
    /// on to this task to be handled by 1). These tasks self-terminate if a
    /// message would make a mixer `now_live`.
    ///
    /// Without a mixer or worker there is nothing to tick, and this only waits
    /// for messages.
    async fn run_once(&mut self) -> bool {
        let ticking = !(self.tasks.is_empty() && self.workers.is_empty());
        tokio::select! {
            biased;
            msg = self.rx.recv_async() => match msg {
                Ok(SchedulerMessage::NewMixer(rx, ic, cfg)) => {
                    let mut mixer = ParkedMixer::new(rx, ic, cfg);
                    let id = self.next_id.incr();

                    mixer.spawn_forwarder(self.tx.clone(), id);
                    self.tasks.insert(id, mixer);
                    self.stats.add_idle_mixer();
                    self.expect_within_step(ticking);
                },
                Ok(SchedulerMessage::Demote(id, mut task)) => {
                    task.send_gateway_not_speaking();

                    task.spawn_forwarder(self.tx.clone(), id);
                    self.tasks.insert(id, task);
                    self.expect_within_step(ticking);
                },
                Ok(SchedulerMessage::Do(id, mix_msg)) => {
                    let maybe_live = mix_msg.is_mixer_maybe_live();
                    if let Some(task) = self.tasks.get_mut(&id) {
                        match task.handle_message(mix_msg) {
                            Ok(false) if maybe_live => {
                                if task.apply_commands().is_err() {
                                    self.to_cull.push(id);
                                } else if task.mixer.is_quiet() {
                                    // Nothing to play, likely due to SetConn or a pause.
                                    // Recreate message forwarding task.
                                    task.spawn_forwarder(self.tx.clone(), id);
                                } else {
                                    let task = self.tasks.remove(&id).unwrap();
                                    self.schedule_mixer(task, id, None);
                                }
                            },
                            Ok(false) => {},
                            Ok(true) | Err(MixerGone) => self.to_cull.push(id),
                        }
                    } else {
                        info!("Received post-cull message for {id:?}, discarding.");
                    }
                    self.expect_within_step(ticking);
                },
                Ok(SchedulerMessage::Overspill(worker_id, id, task)) => {
                    self.schedule_mixer(task, id, Some(worker_id));
                    self.expect_within_step(ticking);
                },
                Ok(SchedulerMessage::GetStats(tx)) => {
                    _ = tx.send(self.workers.iter().map(Worker::stats).collect());
                },
                Ok(SchedulerMessage::Kill) | Err(_) => {
                    return false;
                },
            },
            () = tokio::time::sleep_until(self.due), if ticking => {
                let now = TokInstant::now();
                let mut due = now + LONGEST_NAP;

                for (id, task) in &mut self.tasks {
                    // NOTE: this is a non-blocking send so safe from async context.
                    if task.tick_and_keepalive(now.into()).is_err() {
                        self.to_cull.push(*id);
                    }
                    due = due.min(task.next_tick(now.into()).into());
                }
                self.due = due;

                // An empty worker waits for a call's next track. With no call
                // left there is none to wait for.
                let no_calls = self.tasks.is_empty() && self.stats.live_mixers() == 0;

                let mut i = 0;
                while i < self.workers.len() {
                    if let Some(then) = self.workers[i].try_mark_empty(now) {
                        if no_calls || now.duration_since(then) >= self.cull_timer {
                            self.workers.swap_remove(i);
                            continue;
                        }
                    }

                    i += 1;
                }
            },
        }

        for id in self.to_cull.drain(..) {
            let Some(task) = self.tasks.remove(&id) else {
                continue;
            };
            self.stats.remove_idle_mixers(1);
            if let Some(tx) = task.cull_handle {
                _ = tx.send_async(()).await;
            }
        }

        true
    }

    /// A message may have given a mixer something to do, or brought the first.
    fn expect_within_step(&mut self, ticking: bool) {
        let soon = TokInstant::now() + TIMESTEP_LENGTH;
        // Without anything to tick, the old time has no meaning.
        self.due = if ticking { self.due.min(soon) } else { soon };
    }

    /// Promote a task to a live mixer thread.
    fn schedule_mixer(&mut self, mut task: ParkedMixer, id: TaskId, avoid: Option<WorkerId>) {
        if task.send_gateway_speaking().is_ok() {
            // If a worker ever completely fails, then we need to remove it here
            // `fetch_worker` will either find another, or generate us a new one if
            // none exist.

            // We need to track ownership of the task coming back via SendError using this
            // Option.
            let mut loop_task = Some(task);
            loop {
                let task = loop_task.take().unwrap();
                let (worker, idx) = self.fetch_worker(&task, avoid);
                match worker.schedule_mixer(id, task) {
                    Ok(()) => {
                        self.stats.move_mixer_to_live();
                        break;
                    },
                    Err(e) => {
                        loop_task = Some(e.0 .1);
                        let worker = self.workers.swap_remove(idx);

                        // NOTE: we have incremented worker's live counter for this mixer in
                        // `schedule_mixer`.
                        // The only time this branch is ever hit is if a worker crashed, so we
                        // need to replicate some of their cleanup.
                        self.stats
                            .remove_live_mixers(worker.stats().live_mixers().saturating_sub(1));
                        self.stats.remove_worker();
                    },
                }
            }
        }
    }

    /// Fetch the first `Worker` that has room for a new task, creating one if needed.
    ///
    /// If an inbound task has spilled from another thread, then do not reschedule it there.
    fn fetch_worker(
        &mut self,
        task: &ParkedMixer,
        avoid: Option<WorkerId>,
    ) -> (&mut Worker, usize) {
        let idx = self
            .workers
            .iter()
            .position(|w| w.can_schedule(task, avoid))
            .unwrap_or_else(|| {
                self.workers.push(Worker::new(
                    self.next_worker_id.incr(),
                    self.config.clone(),
                    self.tx.clone(),
                    self.stats.clone(),
                ));
                self.stats.add_worker();
                self.workers.len() - 1
            });

        (&mut self.workers[idx], idx)
    }

    pub fn spawn(mut self) {
        tokio::spawn(async move { self.run().await });
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::{
        constants::test_data::FILE_WEBM_TARGET,
        driver::{tasks::{message::WsMessage, mixer::Mixer}, OutputMessage, OutputMode, TickMessage},
        events::{Event, EventContext, EventHandler},
        input::File,
        Driver,
    };
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::runtime::Handle;

    #[tokio::test]
    async fn inactive_mixers_dont_need_threads() {
        let sched = Scheduler::new(Config::default());
        let cfg = DriverConfig::default().scheduler(sched.clone());

        let _drivers: Vec<Driver> = (0..1024).map(|_| Driver::new(cfg.clone())).collect();
        tokio::time::sleep(Duration::from_secs(1)).await;

        assert_eq!(sched.total_tasks(), 1024);
        assert_eq!(sched.live_tasks(), 0);
        assert_eq!(sched.worker_threads(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_scheduler_without_mixers_does_not_tick() {
        let (mut core, tx) = Idle::new(Config::default());
        let turn = tokio::time::timeout(5 * TIMESTEP_LENGTH, core.run_once());
        assert!(turn.await.is_err(), "nothing to do, and yet it woke up");

        let (stats, _answer) = flume::bounded(1);
        tx.send(SchedulerMessage::GetStats(stats)).unwrap();
        assert!(core.run_once().await);
    }

    /// Runs the parked mixer of a test for `time` and counts how often it woke.
    async fn turns_in(core: &mut Idle, time: Duration) -> u32 {
        let end = TokInstant::now() + time;
        let mut turns = 0;
        while tokio::time::timeout_at(end, core.run_once()).await.is_ok() {
            turns += 1;
        }
        turns
    }

    /// A scheduler that is turned by hand, and a call without a track on it.
    fn parked_call() -> (Idle, Driver) {
        let (core, tx) = Idle::new(Config::default());
        let stats = core.stats.clone();
        let sched = Scheduler {
            inner: Arc::new(InnerScheduler { tx, stats }),
        };
        let driver = Driver::new(DriverConfig::default().scheduler(sched));
        (core, driver)
    }

    #[tokio::test(start_paused = true)]
    async fn a_parked_mixer_is_not_ticked_for_nothing() {
        let (mut core, _driver) = parked_call();
        let turns = turns_in(&mut core, Duration::from_secs(10)).await;
        assert_eq!(core.tasks.len(), 1);
        assert!(turns <= 15, "woke up {turns} times in ten quiet seconds");
    }

    #[tokio::test(start_paused = true)]
    async fn a_timed_event_of_a_parked_mixer_is_on_time() {
        struct Count(Arc<AtomicU32>);
        #[async_trait::async_trait]
        impl EventHandler for Count {
            async fn act(&self, _: &EventContext<'_>) -> Option<Event> {
                self.0.fetch_add(1, Ordering::Relaxed);
                None
            }
        }

        let (mut core, mut driver) = parked_call();
        turns_in(&mut core, Duration::from_millis(4_700)).await;

        // The time before it was asked for is not its own.
        let fired = Arc::default();
        let period = Duration::from_millis(500);
        driver.add_global_event(Event::Periodic(period, None), Count(Arc::clone(&fired)));
        for count in 0..10 {
            turns_in(&mut core, Duration::from_millis(450)).await;
            assert_eq!(fired.load(Ordering::Relaxed), count);
            turns_in(&mut core, Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn a_late_connection_does_not_owe_keepalives() {
        let ((mut mixer, _listeners), _track) =
            Mixer::test_with_float_unending(Handle::current(), false);
        let peer = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_nonblocking(true).unwrap();
        let conn = mixer.conn_active.as_ref().unwrap();
        conn.udp_tx.connect(peer.local_addr().unwrap()).unwrap();
        // The mixer was made long before it was given a connection.
        let start = TokInstant::now();
        mixer.keepalive_deadline = start.into();
        let connected = start + Duration::from_secs(60);
        for step in 0..10 {
            let now = connected + step * TIMESTEP_LENGTH;
            mixer.check_and_send_keepalive(Some(now.into())).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut buffer = [0; 64];
        let sent = std::iter::from_fn(|| peer.recv(&mut buffer).ok()).count();
        assert_eq!(sent, 1);
    }

    #[tokio::test]
    async fn active_mixers_spawn_threads() {
        let config = Config {
            strategy: Mode::default(),
            move_expensive_tasks: false,
        };

        let sched = Scheduler::new(config);
        let (pkt_tx, _pkt_rx) = flume::unbounded();
        let cfg = DriverConfig::default()
            .scheduler(sched.clone())
            .override_connection(Some(OutputMode::Rtp(pkt_tx)));

        let n_tasks = 1024;

        let _drivers: Vec<Driver> = (0..n_tasks)
            .map(|_| {
                let mut driver = Driver::new(cfg.clone());
                let file = File::new(FILE_WEBM_TARGET);
                driver.play_input(file.into());
                driver
            })
            .collect();
        tokio::time::sleep(Duration::from_secs(10)).await;

        assert_eq!(sched.total_tasks(), n_tasks);
        assert_eq!(sched.live_tasks(), n_tasks);
        assert_eq!(
            sched.worker_threads(),
            n_tasks / (DEFAULT_MIXERS_PER_THREAD.get() as u64)
        );
    }

    /// Whether `count` calls are live soon.
    async fn are_live(sched: &Scheduler, count: u64) -> bool {
        for _ in 0..100 {
            if sched.live_tasks() == count {
                return true;
            }
            tokio::time::sleep(TIMESTEP_LENGTH).await;
        }
        false
    }

    async fn heard(packets: &flume::Receiver<TickMessage<OutputMessage>>) {
        while !matches!(packets.recv_async().await, Ok(TickMessage::El(_))) {}
    }

    #[tokio::test]
    async fn a_paused_call_is_parked_until_it_plays_on() {
        let sched = Scheduler::new(Config::default());
        let (tx, packets) = flume::unbounded();
        let mut driver = Driver::new(
            DriverConfig::default()
                .scheduler(sched.clone())
                .override_connection(Some(OutputMode::Raw(tx))),
        );
        let track = driver.play_input(File::new(FILE_WEBM_TARGET).into());
        assert!(are_live(&sched, 1).await);
        heard(&packets).await;

        track.pause().unwrap();
        assert!(are_live(&sched, 0).await, "still ticked while paused");
        let paused_at = track.get_info().await.unwrap().position;

        // Asking something or a change that is not heard needs no worker.
        track.set_volume(0.5).unwrap();
        let info = track.get_info().await.unwrap();
        assert_eq!((info.volume, info.position), (0.5, paused_at));
        assert_eq!(sched.live_tasks(), 0);

        packets.drain();
        track.play().unwrap();
        assert!(are_live(&sched, 1).await);
        heard(&packets).await;
        assert!(track.get_info().await.unwrap().position >= paused_at);

        // Also one that is stopped while it is parked.
        track.pause().unwrap();
        assert!(are_live(&sched, 0).await);
        track.stop().unwrap();
        while track.get_info().await.is_ok() {
            tokio::time::sleep(TIMESTEP_LENGTH).await;
        }
        assert_eq!((sched.total_tasks(), sched.live_tasks()), (1, 0));

        // The handle does not keep the call.
        drop(driver);
        for _ in 0..100 {
            if sched.total_tasks() == 0 {
                return;
            }
            tokio::time::sleep(TIMESTEP_LENGTH).await;
        }
        panic!("the call outlived its driver");
    }

    /// Otherwise clients go on showing the bot as speaking.
    #[tokio::test]
    async fn a_call_that_ends_in_a_track_says_that_it_is_silent() {
        let ((mut mixer, _listeners), _track) =
            Mixer::test_with_float_unending(Handle::current(), false);
        let (gateway, told) = flume::unbounded();
        mixer.ws = Some(gateway);
        mixer.handle_message(MixerMessage::DropConn, &mut []);
        assert!(matches!(told.try_recv(), Ok(WsMessage::Speaking(false))));
    }

    #[tokio::test]
    async fn threads_end_with_the_last_call() {
        let config = Config::default();
        let (mut core, tx) = Idle::new(config.clone());
        let worker = || {
            Worker::new(
                WorkerId::new(),
                config.clone(),
                tx.clone(),
                core.stats.clone(),
            )
        };
        let workers = [worker(), worker()];
        core.workers.extend(workers);

        // A call without a track may still want its worker.
        let ((mixer, _listeners), _track) =
            Mixer::test_with_float_unending(Handle::current(), false);
        let call = ParkedMixer {
            mixer: Box::new(mixer),
            ssrc: 0,
            rtp_sequence: 0,
            rtp_timestamp: 0,
            park_time: TokInstant::now().into(),
            last_cost: None,
            cull_handle: None,
        };
        let id = TaskId::new();
        core.tasks.insert(id, call);
        assert!(core.run_once().await);
        assert_eq!(core.workers.len(), 2);

        core.tasks.remove(&id);
        assert!(core.run_once().await);
        assert!(core.workers.is_empty());
    }

    #[tokio::test]
    async fn excess_threads_are_cleaned_up() {
        const TEST_TIMER: Duration = Duration::from_millis(500);

        let config = Config {
            strategy: Mode::MaxPerThread(1.try_into().unwrap()),
            move_expensive_tasks: true,
        };

        let (mut core, tx) = Idle::new(config.clone());
        core.cull_timer = TEST_TIMER;

        let mut next_id = TaskId::new();
        let mut thread_id = WorkerId::new();
        let mut handles = vec![];
        for i in 0..2 {
            let mut worker = Worker::new(
                thread_id.incr(),
                config.clone(),
                tx.clone(),
                core.stats.clone(),
            );
            let ((mixer, listeners), track_handle) =
                Mixer::test_with_float_unending(Handle::current(), false);

            let send_mixer = ParkedMixer {
                mixer: Box::new(mixer),
                ssrc: i,
                rtp_sequence: i as u16,
                rtp_timestamp: i,
                park_time: TokInstant::now().into(),
                last_cost: None,
                cull_handle: None,
            };
            core.stats.add_worker();
            core.stats.add_idle_mixer();
            core.stats.move_mixer_to_live();
            worker.schedule_mixer(next_id.incr(), send_mixer).unwrap();
            handles.push((track_handle, listeners));
            core.workers.push(worker);
        }

        assert!(core.run_once().await);

        // Stop one of the handles, allow it to exit, and then run core again.
        handles[1].0.stop().unwrap();
        while core.workers[1].is_busy() {
            assert!(core.run_once().await);
        }

        tokio::time::sleep(TEST_TIMER + Duration::from_secs(1)).await;
        while core.workers.len() != 1 {
            assert!(core.run_once().await);
        }

        // The thread counts itself out once it has seen that it is over.
        while core.stats.worker_threads() != 1 {
            tokio::time::sleep(TIMESTEP_LENGTH).await;
        }
    }
}
