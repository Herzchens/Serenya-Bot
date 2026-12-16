//! Threads shared by the decode workers of every pipeline. A worker takes one
//! only while there is something to decode, so many buffered streams need few.
//!
//! As many workers decode at once as there are processors; the others wait
//! their turn. With a thread for each, a machine that falls behind for a moment
//! gets hundreds of them, which then compete with the threads that send. A
//! worker that waits for the network does not count ([`waiting`]), so slow
//! servers hold nobody up.
//!
//! Not tokio's blocking pool: that one is bounded and also resolves host names,
//! which workers wait for, so enough of them together would never finish.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How long a thread waits for more work before it ends.
const KEEP_ALIVE: Duration = Duration::from_secs(2);

pub(crate) trait Job: Send {
    /// Works until there is nothing to do for now.
    fn resume(self: Box<Self>);

    /// Ends because the system has no thread for it.
    fn refuse(self: Box<Self>, error: &io::Error);
}

#[derive(Default)]
struct State {
    jobs: VecDeque<Box<dyn Job>>,
    /// Threads waiting for a job.
    idle: usize,
    threads: usize,
    /// Threads at work, without those that wait for the network.
    busy: usize,
}

pub(crate) struct Pool {
    state: Mutex<State>,
    wake: Condvar,
    /// Threads at work at most, and kept waiting for more.
    limit: usize,
}

thread_local! {
    /// The pool this thread works for.
    static POOL: RefCell<Option<Arc<Pool>>> = const { RefCell::new(None) };
}

/// Runs `wait`, which takes no processor time, and lets another worker of the
/// pool decode meanwhile.
pub(crate) fn waiting<T>(wait: impl FnOnce() -> T) -> T {
    /// Counts the thread again, also after a panic. It does not wait for its
    /// turn: it holds what it has decoded so far.
    struct Back(Arc<Pool>);
    impl Drop for Back {
        fn drop(&mut self) {
            self.0.lock().busy += 1;
        }
    }
    let pool = POOL.with_borrow(Clone::clone);
    let _back = pool.map(|pool| {
        let mut state = pool.lock();
        state.busy -= 1;
        pool.staff(state);
        Back(pool)
    });
    wait()
}

impl Pool {
    pub fn new() -> Self {
        Self::with_limit(std::thread::available_parallelism().map_or(1, usize::from))
    }

    fn with_limit(limit: usize) -> Self {
        Self {
            state: Mutex::default(),
            wake: Condvar::new(),
            limit,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn threads(&self) -> usize {
        self.lock().threads
    }

    /// Whether jobs wait for a thread.
    pub fn is_crowded(&self) -> bool {
        !self.lock().jobs.is_empty()
    }

    /// Runs `job` as soon as it has its turn.
    pub fn submit(self: &Arc<Self>, job: Box<dyn Job>) {
        let mut state = self.lock();
        state.jobs.push_back(job);
        self.staff(state);
    }

    /// Finds a thread for the jobs, if there are any and it is their turn.
    fn staff(self: &Arc<Self>, mut state: MutexGuard<'_, State>) {
        if state.jobs.is_empty() || state.busy >= self.limit {
            return;
        }
        if state.idle >= state.jobs.len() || state.busy + state.idle >= self.limit {
            drop(state);
            self.wake.notify_one();
            return;
        }
        let pool = self.clone();
        // Detached on purpose: joining would block the runtime. A pipeline's
        // `exited` is its completion signal and its `cancel` the way to stop it.
        let spawned = std::thread::Builder::new()
            .name("serenya-decode".into())
            .spawn(move || pool.serve());
        match spawned {
            Ok(_) => {
                state.threads += 1;
                state.busy += 1;
            }
            // Any other thread takes the job when it is done.
            Err(_) if state.threads > 0 => {
                drop(state);
                self.wake.notify_one();
            }
            Err(error) => {
                let refused = std::mem::take(&mut state.jobs);
                drop(state);
                for job in refused {
                    job.refuse(&error);
                }
            }
        }
    }

    /// A thread, counted as busy from the start.
    fn serve(self: Arc<Self>) {
        POOL.set(Some(self.clone()));
        let mut state = self.lock();
        loop {
            if state.busy <= self.limit
                && let Some(job) = state.jobs.pop_front()
            {
                drop(state);
                job.resume();
                state = self.lock();
                continue;
            }
            state.busy -= 1;
            if state.idle >= self.limit {
                break;
            }
            let no_turn = |state: &State| state.jobs.is_empty() || state.busy >= self.limit;
            state.idle += 1;
            state = self
                .wake
                .wait_timeout_while(state, KEEP_ALIVE, |state| no_turn(state))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            state.idle -= 1;
            if no_turn(&state) {
                break;
            }
            state.busy += 1;
        }
        state.threads -= 1;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Instant;

    use super::*;

    const SOON: Duration = Duration::from_secs(10);

    struct Task<F>(F);

    impl<F: FnOnce() + Send> Job for Task<F> {
        fn resume(self: Box<Self>) {
            (self.0)();
        }

        fn refuse(self: Box<Self>, error: &io::Error) {
            panic!("{error}");
        }
    }

    #[test]
    fn a_burst_decodes_on_few_threads() {
        let pool = Arc::new(Pool::with_limit(3));
        let (now, most) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
        let (done, finished) = mpsc::channel();
        for _ in 0..200 {
            let (now, most, done) = (now.clone(), most.clone(), done.clone());
            let task = Task(move || {
                most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(1));
                now.fetch_sub(1, Ordering::SeqCst);
                done.send(()).unwrap();
            });
            pool.submit(Box::new(task));
            assert!(pool.threads() <= 3, "{} threads", pool.threads());
        }
        for _ in 0..200 {
            finished.recv_timeout(SOON).expect("a job was left behind");
        }
        assert_eq!(most.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn workers_that_wait_hold_nobody_up() {
        let pool = Arc::new(Pool::with_limit(1));
        let (done, finished) = mpsc::channel();
        let mut replies = Vec::new();
        for _ in 0..20 {
            let (reply, network) = mpsc::channel::<()>();
            let done = done.clone();
            let task = Task(move || {
                waiting(|| network.recv_timeout(SOON)).expect("the server was never asked");
                done.send(()).unwrap();
            });
            pool.submit(Box::new(task));
            replies.push(reply);
        }
        // All of them wait at once, or this one would never have its turn.
        let last = Task(move || {
            for reply in replies {
                reply.send(()).unwrap();
            }
        });
        pool.submit(Box::new(last));
        for _ in 0..20 {
            finished.recv_timeout(SOON).expect("a job was left behind");
        }
        // They are told before their threads are done with them.
        let end = Instant::now() + SOON;
        while pool.lock().busy > 0 {
            assert!(Instant::now() < end, "{} still busy", pool.lock().busy);
            std::thread::yield_now();
        }
    }
}
