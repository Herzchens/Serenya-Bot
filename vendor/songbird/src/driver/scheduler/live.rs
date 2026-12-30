use std::time::{Duration, Instant};

use discortp::rtp::{MutableRtpPacket, RtpPacket};
use flume::{RecvTimeoutError, SendError, TryRecvError};
use tokio::time::Instant as TokInstant;

use crate::{
    constants::*,
    driver::tasks::{error::Error as DriverError, mixer::Mixer},
};

#[cfg(test)]
use crate::driver::test_config::TickStyle;

use super::*;

/// The send-half of a worker thread, with bookkeeping mechanisms to help
/// the idle task schedule incoming tasks.
pub struct Worker {
    id: WorkerId,
    stats: Arc<LiveStatBlock>,
    config: Config,
    tx: Sender<(TaskId, ParkedMixer)>,
    known_empty_since: Option<TokInstant>,
}

#[allow(missing_docs)]
impl Worker {
    pub fn new(
        id: WorkerId,
        config: Config,
        sched_tx: Sender<SchedulerMessage>,
        global_stats: Arc<StatBlock>,
    ) -> Self {
        let stats = Arc::new(LiveStatBlock::default());
        let (live_tx, live_rx) = flume::unbounded();

        let core = Live::new(
            id,
            config.clone(),
            global_stats,
            stats.clone(),
            live_rx,
            sched_tx,
        );
        core.spawn();

        Self {
            id,
            stats,
            config,
            tx: live_tx,
            known_empty_since: None,
        }
    }

    /// Mark the worker thread as idle from the present time if it reports no tasks.
    ///
    /// This time information is used for thread culling.
    #[inline]
    pub fn try_mark_empty(&mut self, now: TokInstant) -> Option<TokInstant> {
        if self.stats.live_mixers() == 0 {
            self.known_empty_since.get_or_insert(now);
        } else {
            self.mark_busy();
        }

        self.known_empty_since
    }

    /// Unset the thread culling time on this worker.
    #[inline]
    pub fn mark_busy(&mut self) {
        self.known_empty_since = None;
    }

    #[cfg(test)]
    #[inline]
    pub fn is_busy(&mut self) -> bool {
        self.known_empty_since.is_none()
    }

    /// Return whether this thread has enough room (task count, spare cycles)
    /// for the given task.
    #[inline]
    #[must_use]
    pub fn can_schedule(&self, task: &ParkedMixer, avoid: Option<WorkerId>) -> bool {
        avoid.is_none_or(|id| !self.has_id(id)) && self.stats.has_room(&self.config.strategy, task)
    }

    #[inline]
    #[must_use]
    pub fn stats(&self) -> Arc<LiveStatBlock> {
        self.stats.clone()
    }

    /// Increment this worker's statistics and hand off a task for execution.
    #[inline]
    pub fn schedule_mixer(
        &mut self,
        id: TaskId,
        task: ParkedMixer,
    ) -> Result<(), SendError<(TaskId, ParkedMixer)>> {
        self.mark_busy();
        self.stats.add_mixer();
        self.tx.send((id, task))
    }

    #[must_use]
    pub fn has_id(&self, id: WorkerId) -> bool {
        self.id == id
    }
}

const PACKETS_PER_BLOCK: usize = 16;
const MEMORY_CULL_TIMER: Duration = Duration::from_secs(10);
/// How long before a packet is due it is mixed at the latest, for a thread that
/// wakes late. Mixing is given twice the most it cost lately on top, so a
/// thread with much to do starts right after the last packet. One that wakes
/// later than this sends a packet as much later as that is. With 1 ms commands
/// were heard 1.2 ms sooner, but one packet in a hundred left half a
/// millisecond late with 25 calls that are decoded. A margin that follows how
/// late the thread woke made up for only a part of that, and was no quicker.
const MIX_MARGIN: Duration = Duration::from_millis(2);

/// A thread that runs so much later than it asked to shares its processor with
/// others that keep it busy. Whoever wakes twice for a packet waits twice then,
/// so for a while the packet is mixed right after the last one, and the thread
/// only wakes to send it. Commands are heard up to a step later meanwhile.
const CROWDED: Duration = Duration::from_millis(2);

/// Whether the processors are taken to be crowded, and for how long. Being late
/// once is over soon, since it may have been a single burst of work. Each time
/// it happens again within `most`, it counts for twice as long.
struct Crowd {
    until: Option<Instant>,
    last_late: Option<Instant>,
    lasts: Duration,
    first: Duration,
    most: Duration,
}

impl Default for Crowd {
    fn default() -> Self {
        Self {
            until: None,
            last_late: None,
            lasts: Duration::ZERO,
            first: Duration::from_millis(200),
            most: Duration::from_secs(5),
        }
    }
}

impl Crowd {
    fn late(&mut self, now: Instant) {
        let again = self
            .last_late
            .is_some_and(|last| now.saturating_duration_since(last) < self.most);
        self.lasts = if again {
            (self.lasts * 2).min(self.most)
        } else {
            self.first
        };
        self.last_late = Some(now);
        self.until = Some(now + self.lasts);
    }
}

/// Steps in a row that have to be too expensive before a thread gives up a call:
/// one second.
const EXPENSIVE_STEPS: u32 = 50;

/// A synchronous thread responsible for mixing, encoding, encrypting, and
/// sending the audio output of many `Mixer`s.
///
/// `Mixer`s remain `Box`ed due to large move costs, and unboxing them appeared to have
/// a 5--10% perf cost from benchmarks.
pub struct Live {
    packets: Vec<Box<[u8]>>,
    packet_lens: Vec<usize>,
    #[allow(clippy::vec_box)]
    tasks: Vec<Box<Mixer>>,
    ids: Vec<TaskId>,
    to_cull: Vec<bool>,

    deadline: Instant,
    start_of_work: Option<Instant>,
    /// What mixing one step has cost at most, forgotten over some seconds.
    mix_cost: Duration,
    /// Why the last step was late, if it was.
    late: Option<Late>,
    crowd: Crowd,
    /// The processor time of this thread at the last step.
    #[cfg(target_os = "linux")]
    thread_time: Option<Duration>,
    #[cfg(target_os = "linux")]
    turns: super::slice::Turns,
    /// Steps in a row that cost too much for [`Mode::ByCost`].
    expensive_steps: u32,

    id: WorkerId,
    config: Config,
    stats: Arc<LiveStatBlock>,
    global_stats: Arc<StatBlock>,
    rx: Receiver<(TaskId, ParkedMixer)>,
    tx: Sender<SchedulerMessage>,

    excess_buffer_cull_time: Option<Instant>,
}

#[allow(missing_docs)]
impl Live {
    pub fn new(
        id: WorkerId,
        config: Config,
        global_stats: Arc<StatBlock>,
        stats: Arc<LiveStatBlock>,
        rx: Receiver<(TaskId, ParkedMixer)>,
        tx: Sender<SchedulerMessage>,
    ) -> Self {
        let to_prealloc = config.strategy.prealloc_size();

        let block_size = config
            .strategy
            .task_limit()
            .unwrap_or(PACKETS_PER_BLOCK)
            .min(PACKETS_PER_BLOCK);

        let packets = vec![packet_block(block_size)];

        Self {
            packets,
            packet_lens: Vec::with_capacity(to_prealloc),
            tasks: Vec::with_capacity(to_prealloc),
            ids: Vec::with_capacity(to_prealloc),
            to_cull: Vec::with_capacity(to_prealloc),

            deadline: Instant::now(),
            start_of_work: None,
            mix_cost: Duration::ZERO,
            late: None,
            crowd: Crowd::default(),
            #[cfg(target_os = "linux")]
            thread_time: None,
            #[cfg(target_os = "linux")]
            turns: super::slice::Turns::default(),
            expensive_steps: 0,

            id,
            config,
            stats,
            global_stats,
            rx,
            tx,

            excess_buffer_cull_time: None,
        }
    }

    #[inline]
    fn run(&mut self) {
        while self.wait_for_mixer() && self.run_once() {}
        self.global_stats.remove_worker();
    }

    /// Without a mixer there is no packet to time, so this waits for one
    /// rather than for the next step. The first one starts its own step at once.
    ///
    /// Returns `false` once the main `Scheduler` has culled this worker.
    fn wait_for_mixer(&mut self) -> bool {
        if !self.tasks.is_empty() {
            return true;
        }
        self.remove_excess_blocks();
        self.excess_buffer_cull_time = None;
        let Ok((id, task)) = self.rx.recv() else {
            return false;
        };
        self.deadline = Instant::now();
        self.late = None;
        self.start_of_work = None;
        self.add_task(task, id, self.deadline);
        true
    }

    /// Returns whether the loop should exit (i.e., culled by main `Scheduler`).
    #[inline]
    pub fn run_once(&mut self) -> bool {
        // What is commanded until then is heard in the packet mixed now, and
        // not in the one after it.
        if self.wait_to_mix().is_err() {
            return false;
        }

        if self.start_of_work.is_some() {
            for (i, mixer) in self.tasks.iter_mut().enumerate() {
                let res = mixer
                    .audio_commands_events()
                    .and_then(|()| mixer.check_and_send_keepalive(self.start_of_work));
                rebuild_if_err(mixer, res, &mut self.to_cull, i);
            }
        }

        // Check for new tasks.
        if self.handle_scheduler_msgs().is_err() {
            return false;
        }

        // Receive commands for each task.
        self.handle_task_msgs();

        // Move any idle calls back to the global pool.
        self.demote_and_remove_mixers();

        // Take a clock measure before and after each packet.
        let start_of_mix = Instant::now();
        let mut pre_pkt_time = start_of_mix;
        let mut worst_task = (0, Duration::default());

        for (i, (packet_len, mixer)) in self
            .packet_lens
            .iter_mut()
            .zip(self.tasks.iter_mut())
            .enumerate()
        {
            let (block, inner) = get_memory_indices(i);
            match mixer.mix_and_build_packet(&mut self.packets[block][inner..][..VOICE_PACKET_MAX])
            {
                Ok(written_sz) => *packet_len = written_sz,
                e => {
                    *packet_len = 0;
                    rebuild_if_err(mixer, e, &mut self.to_cull, i);
                },
            }
            let post_pkt_time = Instant::now();
            let cost = post_pkt_time.duration_since(pre_pkt_time);
            if cost > worst_task.1 {
                worst_task = (i, cost);
            }
            pre_pkt_time = post_pkt_time;
        }

        let end_of_work = pre_pkt_time;
        self.mix_cost = (self.mix_cost / 32 * 31).max(end_of_work - start_of_mix);

        let overloaded = self.start_of_work.is_some_and(|start_of_work| {
            self.stats.store_compute_cost(end_of_work - start_of_work) >= RESCHEDULE_THRESHOLD
        });

        let too_expensive = self.count_step(end_of_work);

        self.timed_remove_excess_blocks(end_of_work);

        // Wait till the right time to send this packet:
        // usually a 20ms tick, in test modes this is either a finite number of runs or user input.
        self.march_deadline();

        // Send all.
        self.start_of_work = Some(Instant::now());
        for (i, (packet_len, mixer)) in self
            .packet_lens
            .iter_mut()
            .zip(self.tasks.iter_mut())
            .enumerate()
        {
            let (block, inner) = get_memory_indices(i);
            let packet = &mut self.packets[block][inner..];
            if *packet_len > 0 {
                let res = mixer.send_packet(&packet[..*packet_len]);
                rebuild_if_err(mixer, res, &mut self.to_cull, i);
            }
            #[cfg(test)]
            if *packet_len == 0 {
                mixer.test_signal_empty_tick();
            }
            advance_rtp_counters(packet);
        }

        // Only now: a mixer takes the last one's place and its packet header,
        // but not its packet, so both must have been sent.
        if (overloaded && self.config.move_expensive_tasks && self.ids.len() > 1) || too_expensive {
            self.offload_mixer(worst_task.0, worst_task.1);
        }

        true
    }

    /// Tells the scheduler what this step cost. Returns whether one of the calls
    /// has to go because all of them together have cost too much for a while.
    fn count_step(&mut self, end_of_work: Instant) -> bool {
        let passed = self.start_of_work.map(|start| end_of_work - start);
        let cost = passed.unwrap_or_default();
        #[cfg(target_os = "linux")]
        let cost = self.own_cost().unwrap_or(cost);
        let Mode::ByCost { least, .. } = self.config.strategy else {
            return false;
        };
        self.stats.store_step(cost, self.tasks.len());
        let expensive = cost > 2 * CHEAP && self.tasks.len() > least.get();
        self.expensive_steps = if expensive { self.expensive_steps + 1 } else { 0 };
        self.expensive_steps >= EXPENSIVE_STEPS
    }

    /// What the last step cost, without what others took of the processor.
    #[cfg(target_os = "linux")]
    fn own_cost(&mut self) -> Option<Duration> {
        let now = super::slice::thread_time().ok();
        let before = std::mem::replace(&mut self.thread_time, now);
        let cost = now?.saturating_sub(before?);
        self.turns.fit(cost);
        Some(cost)
    }

    /// The thread ran `delay` later than it asked to.
    #[inline]
    fn ran_late(&mut self, delay: Duration) {
        if delay >= CROWDED {
            self.crowd.late(Instant::now());
        }
    }

    /// Waits until the step is due, and counts it if that was missed.
    #[inline]
    fn sleep_until_deadline(&mut self) {
        let ready = Instant::now();
        while self.crowd.until.is_some() {
            // Mixed ahead, so this is most of a step.
            let spare = self.deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(spare) {
                Ok((id, task)) => self.let_in_mixed(task, id),
                // Without a scheduler the next step ends this thread.
                Err(_) => break,
            }
        }
        std::thread::sleep(self.deadline.saturating_duration_since(Instant::now()));
        let sending = Instant::now();
        self.ran_late(sending.saturating_duration_since(self.deadline.max(ready)));
        self.late = Late::judge(self.deadline, ready, sending, self.late);
        if let Some(cause) = self.late {
            self.global_stats.add_late_step(cause);
        }
    }

    #[cfg(test)]
    fn _march_deadline(&mut self) {
        // For testing, assume all will have same tick style.
        // Only count 'remaining loops' on one of the nodes.
        let mixer = self.tasks.get_mut(0).map(|m| {
            let style = m.config.tick_style.clone();
            (m, style)
        });

        match mixer {
            None | Some((_, TickStyle::Timed)) => {
                self.sleep_until_deadline();
                self.deadline += TIMESTEP_LENGTH;
            },
            Some((m, TickStyle::UntimedWithExecLimit(rx))) => {
                if m.remaining_loops.is_none() {
                    if let Ok(new_val) = rx.recv() {
                        m.remaining_loops = Some(new_val.wrapping_sub(1));
                    }
                }

                if let Some(cnt) = m.remaining_loops.as_mut() {
                    if *cnt == 0 {
                        m.remaining_loops = None;
                    } else {
                        *cnt = cnt.wrapping_sub(1);
                    }
                }
            },
        }
    }

    #[cfg(not(test))]
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn _march_deadline(&mut self) {
        self.sleep_until_deadline();
        self.deadline += TIMESTEP_LENGTH;
    }

    /// Sleeps for as long as the next packets need not be mixed yet, except to
    /// let calls in that start to play. An overloaded thread does not sleep.
    #[inline]
    fn wait_to_mix(&mut self) -> Result<(), ()> {
        #[cfg(test)]
        if !self
            .tasks
            .iter()
            .all(|m| matches!(m.config.tick_style, TickStyle::Timed))
        {
            return Ok(());
        }
        // Benchmarks drive the ticks themselves.
        if cfg!(feature = "internals") {
            return Ok(());
        }
        let crowded = |until: Instant| Instant::now() < until;
        if self.crowd.until.is_some_and(crowded) {
            return Ok(());
        }
        self.crowd.until = None;
        loop {
            let lead = self.mix_cost * 2 + MIX_MARGIN;
            let now = Instant::now();
            let spare = self
                .deadline
                .saturating_duration_since(now)
                .saturating_sub(lead);
            if spare.is_zero() {
                return Ok(());
            }
            let arrived = self.rx.recv_timeout(spare);
            // Not a part of the work.
            let slept = now.elapsed();
            self.start_of_work = self.start_of_work.map(|start| start + slept);
            match arrived {
                Ok((id, task)) => self.let_in(task, id),
                Err(RecvTimeoutError::Timeout) => {
                    self.ran_late(slept.saturating_sub(spare));
                    return Ok(());
                },
                Err(RecvTimeoutError::Disconnected) => return Err(()),
            }
        }
    }

    /// Takes a call in between two steps. If it was silent until now, there is
    /// no packet that its first one could come too close to, so that one is
    /// sent at once. The second keeps to the step of the other calls.
    fn let_in(&mut self, task: ParkedMixer, id: TaskId) {
        // From another worker: this one is in the middle of its sound.
        let playing = task.last_cost.is_some();
        self.add_task(task, id, Instant::now());
        if playing {
            return;
        }
        let i = self.tasks.len() - 1;
        let (block, inner) = get_memory_indices(i);
        let packet = &mut self.packets[block][inner..][..VOICE_PACKET_MAX];
        let mixer = &mut self.tasks[i];
        let sent = mixer.mix_and_build_packet(packet).and_then(|len| {
            if len > 0 {
                mixer.send_packet(&packet[..len])?;
            }
            Ok(())
        });
        rebuild_if_err(mixer, sent, &mut self.to_cull, i);
        advance_rtp_counters(packet);
    }

    /// Takes a call in when the packets of this step are mixed already.
    fn let_in_mixed(&mut self, task: ParkedMixer, id: TaskId) {
        self.let_in(task, id);
        let i = self.tasks.len() - 1;
        let (block, inner) = get_memory_indices(i);
        let packet = &mut self.packets[block][inner..][..VOICE_PACKET_MAX];
        let mixer = &mut self.tasks[i];
        let written = mixer
            .audio_commands_events()
            .and_then(|()| mixer.mix_and_build_packet(packet));
        match written {
            Ok(len) => self.packet_lens[i] = len,
            failed => rebuild_if_err(mixer, failed, &mut self.to_cull, i),
        }
    }

    #[inline]
    fn march_deadline(&mut self) {
        // Benchmarks drive the ticks themselves.
        if !cfg!(feature = "internals") {
            #[allow(clippy::used_underscore_items)]
            self._march_deadline();
        }
    }

    #[inline]
    fn handle_scheduler_msgs(&mut self) -> Result<(), ()> {
        let mut activation_time = None;
        loop {
            match self.rx.try_recv() {
                Ok((id, task)) => {
                    self.add_task(
                        task,
                        id,
                        *activation_time.get_or_insert_with(|| {
                            self.deadline
                                .checked_sub(TIMESTEP_LENGTH)
                                .unwrap_or(self.deadline)
                        }),
                    );
                },
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Err(()),
            }
        }

        Ok(())
    }

    /// Handle messages from each tasks's `Driver`, marking dead tasks for removal.
    #[inline]
    fn handle_task_msgs(&mut self) {
        for (i, (packet, mixer)) in self
            .packets
            .iter_mut()
            .flat_map(|v| v.chunks_exact_mut(VOICE_PACKET_MAX))
            .zip(self.tasks.iter_mut())
            .enumerate()
        {
            let mut events_failure = false;
            let mut conn_failure = false;

            let fatal = loop {
                match mixer.mix_rx.try_recv() {
                    Ok(m) => {
                        let (events, conn, should_exit) = mixer.handle_message(m, packet);
                        events_failure |= events;
                        conn_failure |= conn;

                        if should_exit {
                            break true;
                        }
                    },
                    Err(TryRecvError::Disconnected) => {
                        break true;
                    },

                    Err(TryRecvError::Empty) => {
                        break false;
                    },
                }
            };

            if fatal || mixer.do_rebuilds(events_failure, conn_failure).is_err() {
                // this is not zipped in because it is *not* needed most ticks.
                self.to_cull[i] = true;
            }
        }
    }

    #[cfg(feature = "internals")]
    #[inline]
    pub fn mark_for_cull(&mut self, idx: usize) {
        self.to_cull[idx] = true;
    }

    /// Check and demote for any tasks without playing audio sources who have sent all
    /// necessary silent frames (or remove dead tasks).
    ///
    /// This must occur *after* handling per-track events to prevent erroneously
    /// descheduling tasks.
    #[inline]
    pub fn demote_and_remove_mixers(&mut self) {
        let mut i = 0;
        while i < self.tasks.len() {
            #[cfg(test)]
            let force_conn = self.tasks[i].config.override_connection.is_some();
            #[cfg(not(test))]
            let force_conn = false;

            // Benchmarking suggests that these asserts remove some bounds checks for us.
            assert!(i < self.tasks.len());
            assert!(i < self.to_cull.len());

            if self.to_cull[i]
                || self.tasks[i].is_quiet()
                || !(self.tasks[i].conn_active.is_some() || force_conn)
            {
                self.stats.remove_mixer();

                if let Some((id, parked)) = self.remove_task(i) {
                    self.global_stats.move_mixer_to_idle();
                    _ = self.tx.send(SchedulerMessage::Demote(id, parked));
                } else {
                    self.global_stats.remove_live_mixer();
                }
            } else {
                i += 1;
            }
        }
    }

    /// Return a given mixer to the main scheduler if this worker is overloaded.
    #[inline]
    pub fn offload_mixer(&mut self, idx: usize, cost: Duration) {
        self.stats.remove_mixer();

        if let Some((id, mut parked)) = self.remove_task(idx) {
            self.global_stats.move_mixer_to_idle();
            parked.last_cost = Some(cost);
            _ = self
                .tx
                .send(SchedulerMessage::Overspill(self.id, id, parked));
        } else {
            self.global_stats.remove_live_mixer();
        }
    }

    #[inline]
    fn needed_blocks(&self) -> usize {
        let div = self.ids.len() / PACKETS_PER_BLOCK;
        let rem = self.ids.len() % PACKETS_PER_BLOCK;
        (rem != 0) as usize + div
    }

    #[inline]
    fn has_excess_blocks(&self) -> bool {
        self.packets.len() > self.needed_blocks()
    }

    #[inline]
    fn remove_excess_blocks(&mut self) {
        self.packets.truncate(self.needed_blocks());
    }

    /// Try to offload excess packet buffers.
    ///
    /// If there is currently overallocation, then store the first time at which
    /// this was seenb. If this condition persists past `MEMORY_CULL_TIMER`, remove
    /// unnecessary blocks.
    #[inline]
    fn timed_remove_excess_blocks(&mut self, now: Instant) {
        if self.has_excess_blocks() {
            if let Some(mark_time) = self.excess_buffer_cull_time {
                if now.duration_since(mark_time) >= MEMORY_CULL_TIMER {
                    self.remove_excess_blocks();
                    self.excess_buffer_cull_time = None;
                }
            } else {
                self.excess_buffer_cull_time = Some(now);
            }
        } else {
            self.excess_buffer_cull_time = None;
        }
    }

    #[inline]
    fn add_task(&mut self, task: ParkedMixer, id: TaskId, activation_time: Instant) {
        let idx = self.ids.len();

        let elapsed = task.park_time - activation_time;

        let samples_f64 = elapsed.as_secs_f64() * (SAMPLE_RATE_RAW as f64);
        let mod_samples = (samples_f64 as u64) as u32;
        let rtp_timestamp = task.rtp_timestamp.wrapping_add(mod_samples);

        self.ids.push(id);
        self.tasks.push(task.mixer);
        self.packet_lens.push(0);
        self.to_cull.push(false);

        let (block, inner_idx) = get_memory_indices(idx);

        while self.packets.len() <= block {
            self.add_packet_block();
        }
        let packet = &mut self.packets[block][inner_idx..][..VOICE_PACKET_MAX];

        let mut rtp = MutableRtpPacket::new(packet).expect(
            "FATAL: Too few bytes in self.packet for RTP header.\
                (Blame: VOICE_PACKET_MAX?)",
        );
        rtp.set_ssrc(task.ssrc);
        rtp.set_timestamp(rtp_timestamp.into());
        rtp.set_sequence(task.rtp_sequence.into());
    }

    /// Allocate and store a new packet block.
    ///
    /// This will be full-size (`PACKETS_PER_BLOCK`) unless this block
    /// is a) the last required for the task limit and b) this limit
    /// is not aligned to `PACKETS_PER_BLOCK`.
    #[inline]
    fn add_packet_block(&mut self) {
        let n_packets = if let Some(limit) = self.config.strategy.task_limit() {
            let (block, inner) = get_memory_indices_unscaled(limit);
            if self.packets.len() < block || inner == 0 {
                PACKETS_PER_BLOCK
            } else {
                inner
            }
        } else {
            PACKETS_PER_BLOCK
        };
        self.packets.push(packet_block(n_packets));
    }

    #[cfg(any(test, feature = "internals"))]
    #[inline]
    pub fn add_task_direct(&mut self, task: Mixer, id: TaskId) {
        let id_0 = id.get();
        self.add_task(
            ParkedMixer {
                mixer: Box::new(task),
                ssrc: id_0 as u32,
                rtp_sequence: id_0 as u16,
                rtp_timestamp: id_0 as u32,
                park_time: Instant::now(),
                last_cost: None,
                cull_handle: None,
            },
            id,
            Instant::now(),
        );
    }

    /// Remove a `Mixer`, returning it to the idle scheduler.
    ///
    /// This operates by `swap_remove`ing each element of a Mixer's state, including
    /// on RTP packet headers. This is achieved by setting up a memcpy between
    /// buffer segments.
    #[inline]
    pub fn remove_task(&mut self, idx: usize) -> Option<(TaskId, ParkedMixer)> {
        let end = self.tasks.len() - 1;

        let id = self.ids.swap_remove(idx);
        let _len = self.packet_lens.swap_remove(idx);
        let mixer = self.tasks.swap_remove(idx);
        let alive = !self.to_cull.swap_remove(idx);

        let (block, inner_idx) = get_memory_indices(idx);

        let (removed, replacement) = if end > idx {
            let (end_block, end_inner) = get_memory_indices(end);
            let (rest, target_block) = self.packets.split_at_mut(end_block);
            let (last_block, end_pkt) = target_block[0].split_at_mut(end_inner);

            if end_block == block {
                (&mut last_block[inner_idx..], Some(end_pkt))
            } else {
                (&mut rest[block][inner_idx..], Some(end_pkt))
            }
        } else {
            (&mut self.packets[block][inner_idx..], None)
        };

        let rtp = RtpPacket::new(removed).expect(
            "FATAL: Too few bytes in self.packet for RTP header.\
                (Blame: VOICE_PACKET_MAX?)",
        );
        let ssrc = rtp.get_ssrc();
        let rtp_timestamp = rtp.get_timestamp().into();
        let rtp_sequence = rtp.get_sequence().into();

        if let Some(replacement) = replacement {
            // Copy the whole packet header since we know it'll be 4B aligned.
            // 'Just necessary fields' is 2B aligned.
            const COPY_LEN: usize = RtpPacket::minimum_packet_size();
            removed[..COPY_LEN].copy_from_slice(&replacement[..COPY_LEN]);
        }

        alive.then(move || {
            let park_time = Instant::now();

            (
                id,
                ParkedMixer {
                    mixer,
                    ssrc,
                    rtp_sequence,
                    rtp_timestamp,
                    park_time,
                    last_cost: None,
                    cull_handle: None,
                },
            )
        })
    }

    /// Spawn a new sync thread to manage `Mixer`s.
    fn spawn(mut self) {
        std::thread::spawn(move || {
            #[cfg(target_os = "linux")]
            if let Err(error) = super::slice::go_first() {
                tracing::debug!("the sending threads have no higher priority: {error}");
            }
            self.run();
        });
    }
}

/// Initialises a packet block of the required size, prefilling any constant RTP data.
#[inline]
fn packet_block(n_packets: usize) -> Box<[u8]> {
    let mut packets = vec![0u8; VOICE_PACKET_MAX * n_packets].into_boxed_slice();

    for packet in packets.chunks_exact_mut(VOICE_PACKET_MAX) {
        let mut rtp = MutableRtpPacket::new(packet).expect(
            "FATAL: Too few bytes in self.packet for RTP header.\
                (Blame: VOICE_PACKET_MAX?)",
        );
        rtp.set_version(RTP_VERSION);
        rtp.set_payload_type(RTP_PROFILE_TYPE);
    }

    packets
}

/// Returns the block index into `self.packets` and the packet number in
/// the block for a given worker's index.
#[inline]
fn get_memory_indices_unscaled(idx: usize) -> (usize, usize) {
    let block_size = PACKETS_PER_BLOCK;
    (idx / block_size, idx % block_size)
}

/// Returns the block index into `self.packets` and the byte offset into
/// a packet block for a given worker's index.
#[inline]
fn get_memory_indices(idx: usize) -> (usize, usize) {
    let (block, inner_unscaled) = get_memory_indices_unscaled(idx);
    (block, inner_unscaled * VOICE_PACKET_MAX)
}

#[inline]
fn advance_rtp_counters(packet: &mut [u8]) {
    let mut rtp = MutableRtpPacket::new(packet).expect(
        "FATAL: Too few bytes in self.packet for RTP header.\
            (Blame: VOICE_PACKET_MAX?)",
    );
    rtp.set_sequence(rtp.get_sequence() + 1);
    rtp.set_timestamp(rtp.get_timestamp() + MONO_FRAME_SIZE as u32);
}

/// Structured slightly confusingly: we only want to even access `cull_markers`
/// in the event of error.
#[inline]
fn rebuild_if_err<T>(
    mixer: &mut Box<Mixer>,
    res: Result<T, DriverError>,
    cull_markers: &mut [bool],
    idx: usize,
) {
    if let Err(e) = res {
        cull_markers[idx] |= mixer
            .do_rebuilds(
                e.should_trigger_interconnect_rebuild(),
                e.should_trigger_connect(),
            )
            .is_err();
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::driver::test_impls::*;
    use tokio::runtime::Handle;

    fn rtp_has_index(pkt: &[u8], sentinel_val: u16) {
        let rtp = RtpPacket::new(pkt).unwrap();

        assert_eq!(rtp.get_version(), RTP_VERSION);
        assert_eq!(rtp.get_padding(), 0);
        assert_eq!(rtp.get_extension(), 0);
        assert_eq!(rtp.get_csrc_count(), 0);
        assert_eq!(rtp.get_marker(), 0);
        assert_eq!(rtp.get_payload_type(), RTP_PROFILE_TYPE);
        assert_eq!(rtp.get_sequence(), sentinel_val.into());
        assert_eq!(rtp.get_timestamp(), (sentinel_val as u32).into());
        assert_eq!(rtp.get_ssrc(), sentinel_val as u32);
    }

    #[tokio::test]
    async fn block_alloc_is_partial_small() {
        let n_mixers = 1;
        let (sched, _listeners) = MockScheduler::from_mixers(
            Some(Mode::MaxPerThread(n_mixers.try_into().unwrap())),
            (0..n_mixers)
                .map(|_| Mixer::test_with_float(1, Handle::current(), false))
                .collect(),
        );

        assert_eq!(sched.core.packets.len(), 1);
        assert_eq!(sched.core.packets[0].len(), VOICE_PACKET_MAX);
    }

    #[tokio::test]
    async fn block_alloc_is_partial_large() {
        let n_mixers = 33;
        let (sched, _listeners) = MockScheduler::from_mixers(
            Some(Mode::MaxPerThread(n_mixers.try_into().unwrap())),
            (0..n_mixers)
                .map(|_| Mixer::test_with_float(1, Handle::current(), false))
                .collect(),
        );

        assert_eq!(sched.core.packets.len(), 3);
        assert_eq!(
            sched.core.packets[0].len(),
            PACKETS_PER_BLOCK * VOICE_PACKET_MAX
        );
        assert_eq!(
            sched.core.packets[1].len(),
            PACKETS_PER_BLOCK * VOICE_PACKET_MAX
        );
        assert_eq!(sched.core.packets[2].len(), VOICE_PACKET_MAX);
    }

    #[tokio::test]
    async fn overloaded_worker_sends_every_packet_before_moving_a_mixer() {
        const MIXERS: usize = 3;
        let listener = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let (mut sched, _listeners) = MockScheduler::from_mixers(
            None,
            (0..MIXERS)
                .map(|_| {
                    let mixer = Mixer::test_with_float(1, Handle::current(), false);
                    let conn = mixer.0.conn_active.as_ref().unwrap();
                    conn.udp_tx.connect(listener.local_addr().unwrap()).unwrap();
                    // A call without DAVE: its mock session never becomes ready.
                    conn.dave_protocol_version
                        .store(0, std::sync::atomic::Ordering::Relaxed);
                    mixer
                })
                .collect(),
        );

        // As if the last tick had begun long before it should have.
        sched.core.start_of_work = Instant::now().checked_sub(2 * TIMESTEP_LENGTH);
        assert!(sched.core.start_of_work.is_some());
        assert!(sched.core.run_once());
        assert_eq!(sched.core.ids.len(), MIXERS - 1, "no mixer was moved");

        let mut heard = std::collections::BTreeSet::new();
        let mut buf = [0u8; VOICE_PACKET_MAX];
        while heard.len() < MIXERS {
            let len = listener.recv(&mut buf).expect("a mixer's packet is missing");
            // Anything shorter is a keepalive.
            if let Some(rtp) = RtpPacket::new(&buf[..len]) {
                // Each of these mixers uses one number for its stream and position.
                let (ssrc, sequence) = (rtp.get_ssrc(), u16::from(rtp.get_sequence()));
                assert_eq!(ssrc, u32::from(sequence));
                assert!(heard.insert(ssrc), "two packets of one stream");
            }
        }
    }

    /// A worker on a thread of its own, which ends once `tx` is dropped.
    fn running(mut core: Live) -> std::thread::JoinHandle<Live> {
        std::thread::spawn(move || {
            core.run();
            core
        })
    }

    #[test]
    fn a_worker_without_mixers_does_not_tick() {
        let MockScheduler { core, tx, .. } = MockScheduler::new(None);
        let start = core.deadline;
        let worker = running(core);
        std::thread::sleep(10 * TIMESTEP_LENGTH);
        drop(tx);

        let core = worker.join().unwrap();
        let ticks = core.deadline.duration_since(start).as_millis() / TIMESTEP_LENGTH.as_millis();
        assert!(ticks <= 1, "{ticks} ticks with nothing to play");
        assert!(core.packets.is_empty(), "packet buffers kept for nobody");
    }

    #[tokio::test]
    async fn a_waiting_worker_starts_the_next_mixer_without_catching_up() {
        let listener = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(Duration::from_millis(10)))
            .unwrap();
        let (mixer, _listeners) = Mixer::test_with_float(1, Handle::current(), false);
        let conn = mixer.conn_active.as_ref().unwrap();
        conn.udp_tx.connect(listener.local_addr().unwrap()).unwrap();
        conn.dave_protocol_version
            .store(0, std::sync::atomic::Ordering::Relaxed);

        let MockScheduler { core, tx, .. } = MockScheduler::new(None);
        let worker = running(core);
        // Fifty steps in which there was nothing to send.
        std::thread::sleep(50 * TIMESTEP_LENGTH);

        let parked = ParkedMixer {
            mixer: Box::new(mixer),
            ssrc: 7,
            rtp_sequence: 41,
            rtp_timestamp: 9600,
            park_time: Instant::now(),
            last_cost: None,
            cull_handle: None,
        };
        let sent = Instant::now();
        assert!(tx.send((TaskId::new(), parked)).is_ok());

        let mut buf = [0u8; VOICE_PACKET_MAX];
        let mut sequences = vec![];
        while sent.elapsed() < 10 * TIMESTEP_LENGTH {
            if let Ok(len) = listener.recv(&mut buf) {
                if let Some(rtp) = RtpPacket::new(&buf[..len]).filter(|p| p.get_ssrc() == 7) {
                    sequences.push(u16::from(rtp.get_sequence()));
                }
            }
        }
        let steps = sent.elapsed().as_millis() / TIMESTEP_LENGTH.as_millis();
        drop(tx);
        worker.join().unwrap();

        assert_eq!(sequences.first(), Some(&41), "the stream lost its place");
        assert!(sequences.is_sorted(), "{sequences:?}");
        assert!(
            sequences.len() as u128 <= steps + 2,
            "{} packets in {steps} steps",
            sequences.len()
        );
    }

    /// How often a test of the timing has to see what it looks for, and in how
    /// many attempts. A busy machine hides it now and then, and hardly ever makes
    /// it up.
    const SEEN: usize = 5;
    const ATTEMPTS: u32 = 30;

    /// Takes what has arrived at `listener` and returns how many packets it was.
    fn arrived(listener: &std::net::UdpSocket) -> usize {
        let mut buf = [0u8; VOICE_PACKET_MAX];
        listener.set_nonblocking(true).unwrap();
        let packets = std::iter::from_fn(|| listener.recv(&mut buf).ok()).count();
        listener.set_nonblocking(false).unwrap();
        packets
    }

    /// The next packet was once mixed right after the last one, so that a
    /// command was heard a whole step later than it could be: after 30 ms on
    /// average, every time. This counts packets, as a busy machine is late with
    /// all of them.
    #[tokio::test]
    async fn a_command_is_heard_in_the_next_packet() {
        let listener = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(TIMESTEP_LENGTH))
            .unwrap();
        let (mut mixer, track) = Mixer::test_with_float_unending(Handle::current(), false);
        mixer.0.config = Arc::new(crate::Config::default());
        let conn = mixer.0.conn_active.as_ref().unwrap();
        conn.udp_tx.connect(listener.local_addr().unwrap()).unwrap();
        conn.dave_protocol_version
            .store(0, std::sync::atomic::Ordering::Relaxed);

        let MockScheduler {
            mut core, tx, rx, ..
        } = MockScheduler::new(None);
        (core.crowd.first, core.crowd.most) = (Duration::ZERO, Duration::ZERO);
        let worker = running(core);
        let parked = ParkedMixer {
            mixer: Box::new(mixer.0),
            ssrc: 7,
            rtp_sequence: 41,
            rtp_timestamp: 9600,
            park_time: Instant::now(),
            last_cost: None,
            cull_handle: None,
        };
        assert!(tx.send((TaskId::new(), parked)).is_ok());

        let mut buf = [0u8; VOICE_PACKET_MAX];
        // A frame of silence has three bytes, one of the tone many more.
        let mut silent = || {
            // Counted and not timed: the whole machine may stand still for longer.
            let (mut returned, asked) = (0, Instant::now());
            for _ in 0..250 {
                // The worker gives a call back when it is paused for long or
                // the machine is too busy. Let it go on, as the scheduler would.
                for message in rx.try_iter() {
                    if let SchedulerMessage::Demote(id, parked)
                    | SchedulerMessage::Overspill(_, id, parked) = message
                    {
                        returned += 1;
                        assert!(tx.send((id, parked)).is_ok());
                    }
                }
                if let Ok(len) = listener.recv(&mut buf) {
                    return len < 60;
                }
            }
            panic!("no packet in {:?}, given back {returned} times", asked.elapsed());
        };
        let mut still_heard = vec![];
        let next = |heard: &[usize]| heard.iter().filter(|n| **n == 0).count();
        while next(&still_heard) < SEEN && still_heard.len() < ATTEMPTS as usize {
            // What the first steps cost must not count any more.
            for _ in 0..25 {
                silent();
            }
            // Long enough for a packet that is mixed too early. A sleep may
            // take the whole step.
            let step = Instant::now();
            while step.elapsed() < TIMESTEP_LENGTH / 10 {
                std::hint::spin_loop();
            }
            arrived(&listener);
            track.pause().unwrap();
            still_heard.push(std::iter::from_fn(|| (!silent()).then_some(())).count());
            track.play().unwrap();
            while silent() {}
        }
        drop(tx);
        worker.join().unwrap();

        assert_eq!(next(&still_heard), SEEN, "{still_heard:?}");
    }

    /// One late wake-up made every command of the next five seconds a step late.
    #[test]
    fn being_late_once_is_soon_forgotten_and_being_late_often_is_not() {
        let mut crowd = Crowd::default();
        let start = Instant::now();
        crowd.late(start);
        assert_eq!(crowd.until, Some(start + crowd.first));

        let mut now = start;
        for _ in 0..10 {
            now += TIMESTEP_LENGTH;
            crowd.late(now);
        }
        assert_eq!(crowd.until, Some(now + crowd.most));

        now += crowd.most;
        crowd.late(now);
        assert_eq!(crowd.until, Some(now + crowd.first));
    }

    /// Waking twice for a packet doubled what a busy machine makes it late.
    #[tokio::test]
    async fn a_worker_that_wakes_late_mixes_ahead_for_a_while() {
        let (mut mixer, _track) = Mixer::test_with_float_unending(Handle::current(), false);
        mixer.0.config = Arc::new(crate::Config::default());
        let (mut sched, _listeners) = MockScheduler::from_mixers(None, vec![mixer]);
        let core = &mut sched.core;
        let mut waited = || {
            let start = Instant::now();
            core.deadline = start + TIMESTEP_LENGTH;
            core.wait_to_mix().unwrap();
            let waited = start.elapsed();
            // This machine may be a busy one.
            let was_late = core.crowd.until.is_some();
            core.crowd.until = None;
            core.ran_late(CROWDED);
            (waited, was_late)
        };
        assert!(waited().0 >= TIMESTEP_LENGTH / 2);
        let at_once = (0..ATTEMPTS).any(|_| waited().0 < TIMESTEP_LENGTH / 4);
        assert!(at_once, "waited though the machine is busy");

        // Until it is not busy any more, which shorter delays do not say.
        core.crowd.until = Some(Instant::now());
        core.ran_late(CROWDED / 2);
        let start = Instant::now();
        core.deadline = start + TIMESTEP_LENGTH;
        core.wait_to_mix().unwrap();
        assert!(start.elapsed() >= TIMESTEP_LENGTH / 2);
    }

    #[tokio::test]
    async fn a_worker_gives_up_calls_that_have_become_expensive() {
        const LEAST: usize = 2;
        let limit = |n: usize| NonZeroUsize::new(n).unwrap();
        let (mut sched, _listeners) = MockScheduler::from_mixers(
            Some(Mode::ByCost {
                least: limit(LEAST),
                most: limit(8),
            }),
            (0..4)
                .map(|_| Mixer::test_with_float_unending(Handle::current(), false).0)
                .collect(),
        );
        let core = &mut sched.core;
        core.config.move_expensive_tasks = false;
        for _ in 0..3 {
            core.run_once();
        }
        assert_eq!(core.ids.len(), 4, "cheap ones stay");
        // Others may take most of the processor meanwhile.
        for _ in 0..4 * EXPENSIVE_STEPS {
            let start = Instant::now();
            while start.elapsed() < 6 * CHEAP {
                std::hint::spin_loop();
            }
            core.run_once();
        }
        assert_eq!(core.ids.len(), LEAST);
        let moved = |m: &SchedulerMessage| matches!(m, SchedulerMessage::Overspill(..));
        assert_eq!(sched.rx.try_iter().filter(moved).count(), 2);
    }

    /// Whatever step the worker is in: the call goes on, or it is given back with
    /// what tells the scheduler to let it go on. Otherwise it would be silent
    /// until somebody asks again.
    #[tokio::test]
    async fn a_command_is_not_lost_when_the_call_is_given_back() {
        let (mut stayed, mut returned) = (0, 0);
        for steps in 0..12 {
            let (mixer, track) = Mixer::test_with_float_unending(Handle::current(), false);
            let (mut sched, _listeners) = MockScheduler::from_mixers(None, vec![mixer]);
            sched.core.config.move_expensive_tasks = false;
            track.pause().unwrap();
            for _ in 0..steps {
                sched.core.run_once();
            }
            track.play().unwrap();
            for _ in 0..3 {
                sched.core.run_once();
            }
            if let Some(SchedulerMessage::Demote(_, parked)) = sched.rx.try_iter().next() {
                let told = |m: MixerMessage| matches!(m, MixerMessage::Wake);
                assert!(parked.mixer.mix_rx.try_iter().any(told), "after {steps} steps");
                returned += 1;
            } else {
                assert!(!sched.core.tasks[0].is_quiet(), "after {steps} steps");
                stayed += 1;
            }
        }
        assert!(stayed > 0 && returned > 0, "{stayed} stayed, {returned} returned");
    }

    #[tokio::test]
    async fn a_call_that_starts_is_heard_at_once() {
        starts_at_once(Duration::ZERO, None);
    }

    #[tokio::test]
    async fn a_call_that_starts_on_a_busy_machine_is_heard_at_once() {
        let long = Duration::from_secs(600);
        starts_at_once(long, Some(Instant::now() + long));
    }

    /// A call that starts to play next to others once waited for their step:
    /// 10 ms on average, though nobody hears it any earlier.
    fn starts_at_once(crowded_for: Duration, crowded_until: Option<Instant>) {
        let call = |ssrc| {
            let listener = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            listener
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let (mut mixer, _track) = Mixer::test_with_float_unending(Handle::current(), false);
            mixer.0.config = Arc::new(crate::Config::default());
            let conn = mixer.0.conn_active.as_ref().unwrap();
            conn.udp_tx.connect(listener.local_addr().unwrap()).unwrap();
            conn.dave_protocol_version
                .store(0, std::sync::atomic::Ordering::Relaxed);
            let parked = ParkedMixer {
                mixer: Box::new(mixer.0),
                ssrc,
                rtp_sequence: 41,
                rtp_timestamp: 9600,
                park_time: Instant::now(),
                last_cost: None,
                cull_handle: None,
            };
            (listener, parked, mixer.1)
        };

        let MockScheduler { mut core, tx, .. } = MockScheduler::new(None);
        // There is no other worker that could take a call from a busy one.
        core.config.move_expensive_tasks = false;
        core.crowd = Crowd {
            until: crowded_until,
            first: crowded_for,
            most: crowded_for,
            ..Crowd::default()
        };
        let worker = running(core);
        let (first, parked, _first_listeners) = call(1);
        assert!(tx.send((TaskId::new(), parked)).is_ok());

        let mut buf = [0u8; VOICE_PACKET_MAX];
        let (mut ahead, mut together) = (vec![], vec![]);
        let at_once = |ahead: &[Duration]| {
            let early = ahead.iter().filter(|d| **d > TIMESTEP_LENGTH / 2);
            early.count() >= SEEN
        };
        let in_step = |late: &[usize]| late.iter().filter(|n| **n == 0).count() >= SEEN;
        for ssrc in 2..2 + ATTEMPTS {
            if at_once(&ahead) && in_step(&together) {
                break;
            }
            let (listener, parked, _listeners) = call(ssrc);
            // What the first steps cost must not count any more.
            for _ in 0..25 {
                first.recv(&mut buf).unwrap();
            }
            arrived(&first);
            assert!(tx.send((TaskId::new(), parked)).is_ok());
            listener.recv(&mut buf).unwrap();
            // The step of the others comes later, the later the busier the
            // machine is.
            let heard = Instant::now();
            first.recv(&mut buf).unwrap();
            ahead.push(heard.elapsed());
            // It keeps to that step from then on.
            listener.recv(&mut buf).unwrap();
            together.push(arrived(&first));
        }
        drop(tx);
        worker.join().unwrap();

        assert!(at_once(&ahead), "{ahead:?}");
        assert!(in_step(&together), "{together:?}");
    }

    #[tokio::test]
    async fn deletion_moves_pkt_header() {
        let (mut sched, _listeners) = MockScheduler::from_mixers(
            None,
            (0..PACKETS_PER_BLOCK)
                .map(|_| Mixer::test_with_float(1, Handle::current(), false))
                .collect(),
        );

        let last_idx = (PACKETS_PER_BLOCK - 1) as u16;

        // Remove head.
        sched.core.remove_task(0);
        rtp_has_index(&sched.core.packets[0], last_idx);

        // Remove head.
        sched.core.remove_task(5);
        rtp_has_index(&sched.core.packets[0][5 * VOICE_PACKET_MAX..], last_idx - 1);
    }

    #[tokio::test]
    async fn deletion_moves_pkt_header_multiblock() {
        let n_pkts = PACKETS_PER_BLOCK + 8;
        let (mut sched, _listeners) = MockScheduler::from_mixers(
            None,
            (0..n_pkts)
                .map(|_| Mixer::test_with_float(1, Handle::current(), false))
                .collect(),
        );

        let last_idx = (n_pkts - 1) as u16;

        // Remove head (read from block 1 into block 0).
        sched.core.remove_task(0);
        rtp_has_index(&sched.core.packets[0], last_idx);

        // Remove later (read from block 1 into block 1).
        sched.core.remove_task(17);
        rtp_has_index(&sched.core.packets[1][VOICE_PACKET_MAX..], last_idx - 1);
    }

    #[tokio::test]
    async fn packet_blocks_are_cleaned_up() {
        // Allocate 2 blocks.
        let n_pkts = PACKETS_PER_BLOCK + 1;
        let (mut sched, _listeners) = MockScheduler::from_mixers(
            None,
            (0..n_pkts)
                .map(|_| Mixer::test_with_float(1, Handle::current(), false))
                .collect(),
        );

        // Assert no cleanup at start.
        assert!(sched.core.run_once());
        assert_eq!(sched.core.needed_blocks(), 2);
        assert!(sched.core.excess_buffer_cull_time.is_none());

        // Remove only entry in last block. Cleanup should be sched'd.
        sched.core.remove_task(n_pkts - 1);
        assert!(sched.core.run_once());
        assert!(sched.core.has_excess_blocks());
        assert!(sched.core.excess_buffer_cull_time.is_some());

        tokio::time::sleep(Duration::from_secs(2) + MEMORY_CULL_TIMER).await;

        // Cleanup should be unsched'd.
        assert!(sched.core.run_once());
        assert!(sched.core.excess_buffer_cull_time.is_none());
        assert!(!sched.core.has_excess_blocks());
    }
}
