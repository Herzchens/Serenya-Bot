//! Threads shared by the decode workers of every pipeline. A worker takes one
//! only while there is something to decode, so many buffered streams need few.
//!
//! As many workers decode at once as there are processors; the others wait
//! their turn. The one whose track runs out first goes first: what the others
//! still have queued is time in which a busy machine can catch up. With a
//! thread for each, a machine that falls behind for a moment gets hundreds of
//! them, which then compete with the threads that send. A worker that waits for
//! the network does not count ([`waiting`]), so slow servers hold nobody up. It
//! keeps its thread, though, and goes first when it comes back: there can be
//! more threads than that, but not more at work.
//!
//! While tracks wait to be opened, one processor is left out if the last one
//! only had to be passed on. Opening such tracks takes the runtime more than a
//! worker, and whoever asked for them waits for an answer: with two processors
//! and 200 skips at once, the answers and the music both came later when the
//! workers had taken both. Tracks to be decoded need the workers most, so with
//! them it was the other way round: the pause before the music doubled.
//!
//! Not tokio's blocking pool: that one is bounded and also resolves host names,
//! which workers wait for, so enough of them together would never finish.

use std::cell::RefCell;
use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long a thread waits for more work before it ends.
const KEEP_ALIVE: Duration = Duration::from_secs(2);

pub(crate) trait Job: Send {
    /// Works until there is nothing to do for now.
    fn resume(self: Box<Self>);

    /// Whether it is about to ask for a track that somebody waits for.
    fn opens(&self) -> bool;

    /// Ends because the system has no thread for it.
    fn refuse(self: Box<Self>, error: &io::Error);
}

/// A job and when it must have its turn at the latest.
struct Due {
    at: Instant,
    /// Counts the jobs, so that those as urgent keep their order.
    number: u64,
    opens: bool,
    job: Box<dyn Job>,
}

impl Due {
    fn key(&self) -> (Instant, u64) {
        (self.at, self.number)
    }
}

impl PartialEq for Due {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Due {}

impl PartialOrd for Due {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Due {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}

#[derive(Default)]
struct State {
    /// The most urgent one is at the top.
    jobs: BinaryHeap<Reverse<Due>>,
    submitted: u64,
    /// Threads waiting for a job.
    idle: usize,
    threads: usize,
    /// Threads at work, without those that wait for the network.
    busy: usize,
    /// Threads back from the network that wait for their turn.
    back: usize,
    /// How many of `jobs` open a track.
    opening: usize,
    /// The track opened last is only passed on.
    passes: bool,
}

impl State {
    fn take(&mut self) -> Option<Box<dyn Job>> {
        let Reverse(due) = self.jobs.pop()?;
        self.opening -= usize::from(due.opens);
        Some(due.job)
    }
}

pub(crate) struct Pool {
    state: Mutex<State>,
    wake: Condvar,
    /// Wakes the threads in `back`.
    turn: Condvar,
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
    /// Counts the thread again, also after a panic. Servers may answer many
    /// at once, so it waits for its turn, before the jobs that have not begun.
    struct Back(Arc<Pool>);
    impl Drop for Back {
        fn drop(&mut self) {
            let pool = &self.0;
            let mut state = pool.lock();
            state.back += 1;
            state = pool
                .turn
                .wait_while(state, |state| state.busy >= pool.places(state))
                .unwrap_or_else(PoisonError::into_inner);
            state.back -= 1;
            state.busy += 1;
            // There may be room for another.
            pool.staff(state);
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
            turn: Condvar::new(),
            limit,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many threads may be at work now.
    fn places(&self, state: &State) -> usize {
        let left_out = usize::from(state.passes && state.opening > 0);
        self.limit.saturating_sub(left_out).max(1)
    }

    /// Told by every worker that has opened its track.
    pub fn opened(self: &Arc<Self>, passes: bool) {
        let mut state = self.lock();
        let places = self.places(&state);
        state.passes = passes;
        if self.places(&state) > places {
            self.staff(state);
        }
    }

    pub fn threads(&self) -> usize {
        self.lock().threads
    }

    /// Whether others wait for their turn.
    pub fn is_crowded(&self) -> bool {
        let state = self.lock();
        state.back > 0 || !state.jobs.is_empty()
    }

    /// Runs `job` as soon as it has its turn. What it is to add to lasts for
    /// another `reserve`.
    pub fn submit(self: &Arc<Self>, job: Box<dyn Job>, reserve: Duration) {
        let at = Instant::now() + reserve;
        let opens = job.opens();
        let mut state = self.lock();
        let number = state.submitted;
        state.submitted += 1;
        state.opening += usize::from(opens);
        state.jobs.push(Reverse(Due {
            at,
            number,
            opens,
            job,
        }));
        self.staff(state);
    }

    /// Gives a free place to a thread that came back, or else to a job.
    fn staff(self: &Arc<Self>, mut state: MutexGuard<'_, State>) {
        let places = self.places(&state);
        if state.busy >= places {
            return;
        }
        if state.back > 0 {
            drop(state);
            self.turn.notify_one();
            return;
        }
        if state.jobs.is_empty() {
            return;
        }
        if state.idle >= state.jobs.len() || state.busy + state.idle >= places {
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
                let refused: Vec<_> = std::iter::from_fn(|| state.take()).collect();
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
            let places = self.places(&state);
            if state.back == 0
                && state.busy <= places
                && let Some(job) = state.take()
            {
                // The last track to open gives the place back.
                if self.places(&state) > places {
                    self.staff(state);
                } else {
                    drop(state);
                }
                job.resume();
                state = self.lock();
                continue;
            }
            state.busy -= 1;
            if state.back > 0 {
                self.turn.notify_one();
            }
            if state.idle >= self.limit {
                break;
            }
            let no_turn = |state: &State| {
                state.jobs.is_empty() || state.busy >= self.places(state) || state.back > 0
            };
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
    use std::sync::{Barrier, mpsc};

    use super::*;

    const SOON: Duration = Duration::from_secs(10);

    struct Task<F>(F);

    impl<F: FnOnce() + Send> Job for Task<F> {
        fn resume(self: Box<Self>) {
            (self.0)();
        }

        fn opens(&self) -> bool {
            false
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
            pool.submit(Box::new(task), Duration::ZERO);
            assert!(pool.threads() <= 3, "{} threads", pool.threads());
        }
        for _ in 0..200 {
            finished.recv_timeout(SOON).expect("a job was left behind");
        }
        assert_eq!(most.load(Ordering::SeqCst), 3);
    }

    /// They had their turns in the order they came, and a track with seconds in
    /// reserve kept one waiting that had nothing left to play.
    #[test]
    fn the_track_that_runs_out_first_goes_first() {
        let pool = Arc::new(Pool::with_limit(1));
        let (done, finished) = mpsc::channel();
        let (open, gate) = mpsc::channel::<()>();
        // Keeps the only thread until the others are all there.
        let first = Task(move || gate.recv_timeout(SOON).unwrap());
        pool.submit(Box::new(first), Duration::ZERO);
        for reserve in [3000, 0, 2000, 1000] {
            let done = done.clone();
            let task = Task(move || done.send(reserve).unwrap());
            pool.submit(Box::new(task), Duration::from_millis(reserve));
        }
        open.send(()).unwrap();
        let order: Vec<_> = (0..4)
            .map(|_| finished.recv_timeout(SOON).unwrap())
            .collect();
        assert_eq!(order, [0, 1000, 2000, 3000]);
    }

    struct Opening<F>(F);

    impl<F: FnOnce() + Send> Job for Opening<F> {
        fn resume(self: Box<Self>) {
            (self.0)();
        }

        fn opens(&self) -> bool {
            true
        }

        fn refuse(self: Box<Self>, error: &io::Error) {
            panic!("{error}");
        }
    }

    /// With 200 skips at once the answers waited for the workers, which had
    /// taken every processor.
    #[test]
    fn a_processor_is_left_out_while_tracks_wait_to_be_opened() {
        let pool = Arc::new(Pool::with_limit(3));
        pool.opened(true);
        let (now, most) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
        let (done, finished) = mpsc::channel();
        // The last one has nobody behind it, so it may have the third place.
        for n in 0..100 {
            let (now, most, done) = (now.clone(), most.clone(), done.clone());
            let opening = Opening(move || {
                if n < 99 {
                    most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(1));
                    now.fetch_sub(1, Ordering::SeqCst);
                }
                done.send(()).unwrap();
            });
            pool.submit(Box::new(opening), Duration::ZERO);
        }
        for _ in 0..100 {
            finished.recv_timeout(SOON).expect("a job was left behind");
        }
        assert_eq!(most.load(Ordering::SeqCst), 2);

        // Nobody waits for a track any more: all of them are used again.
        let all = Arc::new(Barrier::new(3));
        for _ in 0..3 {
            let (all, done) = (all.clone(), done.clone());
            let task = Task(move || {
                all.wait();
                done.send(()).unwrap();
            });
            pool.submit(Box::new(task), Duration::ZERO);
        }
        for _ in 0..3 {
            finished
                .recv_timeout(SOON)
                .expect("a processor stays unused");
        }
        assert_eq!(pool.lock().opening, 0);
    }

    /// Regression: with a processor left out for them too, the pause between two
    /// MP3 tracks went from 80 to 200 ms when 100 were skipped at once.
    #[test]
    fn tracks_to_be_decoded_get_every_processor() {
        let pool = Arc::new(Pool::with_limit(2));
        pool.opened(true);
        let (done, finished) = mpsc::channel();
        let (open, gate) = mpsc::channel::<()>();
        let (told, both) = (pool.clone(), Arc::new(Barrier::new(2)));
        let (with, said) = (both.clone(), done.clone());
        let first = Opening(move || {
            gate.recv_timeout(SOON).unwrap();
            told.opened(false);
            with.wait();
            said.send(()).unwrap();
        });
        pool.submit(Box::new(first), Duration::ZERO);
        for _ in 0..3 {
            let (both, done) = (both.clone(), done.clone());
            let next = Opening(move || {
                both.wait();
                done.send(()).unwrap();
            });
            pool.submit(Box::new(next), Duration::ZERO);
        }
        open.send(()).unwrap();
        for _ in 0..4 {
            finished
                .recv_timeout(SOON)
                .expect("a processor stays unused");
        }
    }

    /// What fills up queues gets the place back as soon as the last track that
    /// waited has its turn, and not only when that one is done.
    #[test]
    fn the_last_track_to_open_gives_the_place_back() {
        let pool = Arc::new(Pool::with_limit(2));
        pool.opened(true);
        let (done, finished) = mpsc::channel();
        let (open, gate) = mpsc::channel::<()>();
        let first = Task(move || gate.recv_timeout(SOON).unwrap());
        pool.submit(Box::new(first), Duration::ZERO);
        let both = Arc::new(Barrier::new(2));
        let (with, said) = (both.clone(), done.clone());
        let opening = Opening(move || {
            with.wait();
            said.send(()).unwrap();
        });
        pool.submit(Box::new(opening), Duration::ZERO);
        let task = Task(move || {
            both.wait();
            done.send(()).unwrap();
        });
        pool.submit(Box::new(task), Duration::from_secs(1));
        open.send(()).unwrap();
        for _ in 0..2 {
            finished
                .recv_timeout(SOON)
                .expect("they waited for each other");
        }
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
            pool.submit(Box::new(task), Duration::ZERO);
            replies.push(reply);
        }
        // All of them wait at once, or this one would never have its turn.
        let last = Task(move || {
            for reply in replies {
                reply.send(()).unwrap();
            }
        });
        pool.submit(Box::new(last), Duration::ZERO);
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
    #[test]
    fn workers_that_come_back_together_take_turns() {
        // Regression: they went on at once, as many as there were, when a
        // server that had kept them all waiting answered.
        let pool = Arc::new(Pool::with_limit(2));
        let (now, most) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
        let (done, finished) = mpsc::channel();
        let mut replies = Vec::new();
        for _ in 0..50 {
            let (now, most, done) = (now.clone(), most.clone(), done.clone());
            let (reply, network) = mpsc::channel::<()>();
            replies.push(reply);
            pool.submit(
                Box::new(Task(move || {
                    waiting(|| network.recv_timeout(SOON)).expect("no answer");
                    most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(2));
                    now.fetch_sub(1, Ordering::SeqCst);
                    done.send(()).unwrap();
                })),
                Duration::ZERO,
            );
        }
        let end = Instant::now() + SOON;
        while pool.threads() < 50 || pool.lock().busy > 0 {
            assert!(Instant::now() < end, "not all of them wait");
            std::thread::yield_now();
        }
        // New work, which has to have its turn as well.
        for _ in 0..50 {
            let done = done.clone();
            pool.submit(
                Box::new(Task(move || done.send(()).unwrap())),
                Duration::ZERO,
            );
        }
        drop(
            replies
                .drain(..)
                .map(|reply| reply.send(()))
                .collect::<Vec<_>>(),
        );
        for _ in 0..100 {
            finished.recv_timeout(SOON).expect("a job was left behind");
        }
        assert_eq!(most.load(Ordering::SeqCst), 2);
    }

    /// Hundreds come back in the same moment, again and again, while others
    /// have only just been handed in and every thread is taken.
    #[test]
    fn hundreds_released_at_the_limit_all_get_their_turn() {
        const LIMIT: usize = 4;
        const WAITING: usize = 400;
        let pool = Arc::new(Pool::with_limit(LIMIT));
        let (now, most) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
        let (done, finished) = mpsc::channel();
        let work = move |now: &AtomicUsize, most: &AtomicUsize| {
            most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            // Not worked out by the compiler, or it takes no time at all.
            (0..20_000_u64).for_each(|n| _ = std::hint::black_box(n));
            now.fetch_sub(1, Ordering::SeqCst);
        };
        for wave in 0..5 {
            let gate = Arc::new((Mutex::new(false), Condvar::new()));
            for _ in 0..WAITING {
                let (now, most, done) = (now.clone(), most.clone(), done.clone());
                let gate = gate.clone();
                pool.submit(
                    Box::new(Task(move || {
                        for _ in 0..3 {
                            work(&now, &most);
                            waiting(|| {
                                let (open, opened) = &*gate;
                                let mut open = open.lock().unwrap();
                                while !*open {
                                    open = opened.wait(open).unwrap();
                                }
                            });
                            work(&now, &most);
                        }
                        done.send(()).unwrap();
                    })),
                    Duration::ZERO,
                );
            }
            let end = Instant::now() + SOON;
            while pool.lock().busy > 0 || !pool.lock().jobs.is_empty() {
                assert!(Instant::now() < end, "wave {wave}: not all of them wait");
                std::thread::yield_now();
            }
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| {
                        for _ in 0..50 {
                            let (now, most) = (now.clone(), most.clone());
                            let done = done.clone();
                            pool.submit(
                                Box::new(Task(move || {
                                    work(&now, &most);
                                    done.send(()).unwrap();
                                })),
                                Duration::ZERO,
                            );
                        }
                    });
                }
                let (open, opened) = &*gate;
                *open.lock().unwrap() = true;
                opened.notify_all();
            });
            for left in 0..WAITING + 400 {
                let told = finished.recv_timeout(SOON);
                told.unwrap_or_else(|_| panic!("wave {wave}: stuck after {left}"));
            }
        }
        let most = most.load(Ordering::SeqCst);
        assert!(most <= LIMIT, "{most} at once");
        // The threads are given back, not kept for the next time.
        let end = Instant::now() + SOON;
        while pool.threads() > 0 {
            assert!(Instant::now() < end, "{} threads stay", pool.threads());
            std::thread::sleep(Duration::from_millis(20));
        }
        // No place was lost on the way: as many as may work at once still do.
        // Each waits for all the others, since a machine with fewer processors
        // than that seldom shows them at work in the same moment. No thread is
        // left that could find a forgotten job when it is done waiting.
        let together = Arc::new(Barrier::new(LIMIT));
        for _ in 0..LIMIT {
            let (together, done) = (together.clone(), done.clone());
            let task = Task(move || {
                together.wait();
                done.send(()).unwrap();
            });
            pool.submit(Box::new(task), Duration::ZERO);
        }
        for _ in 0..LIMIT {
            finished.recv_timeout(SOON).expect("a place was lost");
        }
    }
}
