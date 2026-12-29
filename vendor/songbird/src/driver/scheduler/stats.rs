use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use super::{Mode, ParkedMixer, CHEAP, RESCHEDULE_THRESHOLD};
use crate::constants::TIMESTEP_LENGTH;

/// What made a worker late.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Late {
    Woken,
    Worked,
}

impl Late {
    /// Judges a step that was due at `deadline`, whose work was done at `ready`
    /// and which began to send at `sending`. While a worker catches up, what
    /// made it late the step `before` is still the cause.
    pub(crate) fn judge(
        deadline: Instant,
        ready: Instant,
        sending: Instant,
        before: Option<Self>,
    ) -> Option<Self> {
        let late = |at: Instant| at.saturating_duration_since(deadline) >= TIMESTEP_LENGTH;
        if !late(sending) {
            None
        } else if before.is_some() {
            before
        } else if late(ready) {
            Some(Self::Worked)
        } else {
            Some(Self::Woken)
        }
    }
}

/// Statistics shared by an entire `Scheduler`.
#[derive(Debug, Default)]
pub struct StatBlock {
    total: AtomicU64,
    live: AtomicU64,
    threads: AtomicU64,
    woken_late: AtomicU64,
    worked_late: AtomicU64,
}

/// Why packets were sent a step or more after they were due.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LateSteps {
    /// The operating system ran the thread too late, although its work was done:
    /// the processors are busy with something else.
    pub woken: u64,
    /// Mixing itself took longer than there was time for.
    pub worked: u64,
}

#[allow(missing_docs)]
impl StatBlock {
    #[inline]
    pub fn total_mixers(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn live_mixers(&self) -> u64 {
        self.live.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn worker_threads(&self) -> u64 {
        self.threads.load(Ordering::Relaxed)
    }

    pub fn late_steps(&self) -> LateSteps {
        LateSteps {
            woken: self.woken_late.load(Ordering::Relaxed),
            worked: self.worked_late.load(Ordering::Relaxed),
        }
    }

    #[inline]
    pub(crate) fn add_late_step(&self, cause: Late) {
        let count = match cause {
            Late::Woken => &self.woken_late,
            Late::Worked => &self.worked_late,
        };
        count.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn add_idle_mixer(&self) {
        self.total.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn remove_idle_mixers(&self, n: u64) {
        self.total.fetch_sub(n, Ordering::Relaxed);
    }

    #[inline]
    pub fn move_mixer_to_live(&self) {
        self.live.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn move_mixer_to_idle(&self) {
        self.move_mixers_to_idle(1);
    }

    #[inline]
    pub fn move_mixers_to_idle(&self, n: u64) {
        self.live.fetch_sub(n, Ordering::Relaxed);
    }

    #[inline]
    pub fn remove_live_mixer(&self) {
        self.remove_live_mixers(1);
    }

    #[inline]
    pub fn remove_live_mixers(&self, n: u64) {
        self.move_mixers_to_idle(n);
        self.remove_idle_mixers(n);
    }

    #[inline]
    pub fn add_worker(&self) {
        self.threads.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn remove_worker(&self) {
        self.threads.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Runtime statistics for an individual worker.
///
/// Individual statistics are measured atomically -- the worker thread
/// may have been cleaned up, or its mixer count may not match the
/// count when [`Self::last_compute_cost_ns`] was set.
#[derive(Debug, Default)]
pub struct LiveStatBlock {
    live: AtomicU64,
    last_ns: AtomicU64,
    /// What the last step took of a processor, and for how many tasks.
    step_ns: AtomicU64,
    step_tasks: AtomicU64,
}

impl LiveStatBlock {
    /// Returns the number of mixer tasks scheduled on this worker thread.
    #[inline]
    pub fn live_mixers(&self) -> u64 {
        self.live.load(Ordering::Relaxed)
    }

    #[inline]
    pub(crate) fn add_mixer(&self) {
        self.live.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn remove_mixer(&self) {
        self.live.fetch_sub(1, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn store_compute_cost(&self, work: Duration) -> u64 {
        let cost = work.as_nanos() as u64;
        self.last_ns.store(cost, Ordering::Relaxed);
        cost
    }

    #[inline]
    pub(crate) fn store_step(&self, cost: Duration, tasks: usize) {
        self.step_ns.store(cost.as_nanos() as u64, Ordering::Relaxed);
        self.step_tasks.store(tasks as u64, Ordering::Relaxed);
    }

    /// Whether the tasks here are so cheap that `task` may join them, though
    /// there are `least` already.
    fn is_cheap(&self, least: u64, task: Option<Duration>) -> bool {
        let known = self.step_tasks.load(Ordering::Relaxed);
        let cost = self.step_ns.load(Ordering::Relaxed);
        let live = self.live_mixers();
        // What the newest cost is not known yet, so there may only be a few.
        let usual = cost / known.max(1);
        let new = task.map_or(usual, |cost| cost.as_nanos() as u64);
        let unknown = live.saturating_sub(known);
        unknown < least && cost + unknown * usual + new < CHEAP.as_nanos() as u64
    }

    /// Returns the number of nanoseconds required to process all worker threads'
    /// packet transmission, mixing, encoding, and encryption in the last tick.
    #[inline]
    pub fn last_compute_cost_ns(&self) -> u64 {
        self.last_ns.load(Ordering::Relaxed)
    }

    #[inline]
    pub(crate) fn has_room(&self, strategy: &Mode, task: &ParkedMixer) -> bool {
        let task_room = strategy
            .task_limit()
            .is_none_or(|limit| self.live_mixers() < limit as u64);

        let exec_room = task.last_cost.is_none_or(|cost| {
            cost.as_nanos() as u64 + self.last_compute_cost_ns() < RESCHEDULE_THRESHOLD
        });

        let cheap = match strategy {
            Mode::MaxPerThread(_) => true,
            Mode::ByCost { least, .. } => {
                let least = least.get() as u64;
                self.live_mixers() < least || self.is_cheap(least, task.last_cost)
            },
        };

        task_room && exec_room && cheap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_cheap_tasks_share_a_thread_with_many() {
        let us = Duration::from_micros;
        let worker = |live: u64, known: usize, step: Duration| {
            let stats = LiveStatBlock::default();
            (0..live).for_each(|_| stats.add_mixer());
            stats.store_step(step, known);
            stats
        };
        // Passed on for 10 us each, and encoded for 100.
        assert!(worker(100, 100, us(1_000)).is_cheap(16, None));
        assert!(!worker(100, 100, us(1_000)).is_cheap(16, Some(us(1_000))));
        assert!(!worker(20, 20, us(2_000)).is_cheap(16, None));
        // Many at once, of which nothing is known.
        assert!(worker(15, 0, us(0)).is_cheap(16, None));
        assert!(!worker(16, 0, us(0)).is_cheap(16, None));
        assert!(!worker(50, 30, us(300)).is_cheap(16, None));
    }

    #[test]
    fn a_late_step_is_blamed_on_what_made_it_late() {
        let due = Instant::now();
        let at = |ms| due + Duration::from_millis(ms);
        assert_eq!(Late::judge(due, due, at(19), None), None);
        assert_eq!(Late::judge(due, due, at(60), None), Some(Late::Woken));
        assert_eq!(Late::judge(due, at(25), at(25), None), Some(Late::Worked));
        // Still catching up: the work was not done in time only because of that.
        let catching_up = Late::judge(due, at(40), at(40), Some(Late::Woken));
        assert_eq!(catching_up, Some(Late::Woken));
        assert_eq!(Late::judge(due, due, at(1), catching_up), None);
    }
}
