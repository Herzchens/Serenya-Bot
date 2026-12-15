//! Threads shared by the decode workers of every pipeline. A worker takes one
//! only while there is something to decode, so many buffered streams need few.
//!
//! Not tokio's blocking pool: that one is bounded and also resolves host names,
//! which workers wait for, so enough of them together would never finish.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::worker::Run;

/// How long a thread waits for more work before it ends.
const KEEP_ALIVE: Duration = Duration::from_secs(2);

#[derive(Default)]
struct State {
    jobs: VecDeque<Box<Run>>,
    /// Threads waiting for a job.
    idle: usize,
    threads: usize,
}

pub(crate) struct Pool {
    state: Mutex<State>,
    wake: Condvar,
    /// Threads kept waiting at most; a burst beyond it ends with its work.
    spare: usize,
}

impl Pool {
    pub fn new() -> Self {
        Self {
            state: Mutex::default(),
            wake: Condvar::new(),
            spare: std::thread::available_parallelism().map_or(1, usize::from),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn threads(&self) -> usize {
        self.lock().threads
    }

    /// Runs `job` at once, on a thread of its own if none is waiting. Gives it
    /// back when the system refuses one.
    pub fn submit(self: &Arc<Self>, job: Box<Run>) -> Result<(), (Box<Run>, io::Error)> {
        let mut state = self.lock();
        state.jobs.push_back(job);
        if state.idle >= state.jobs.len() {
            drop(state);
            self.wake.notify_one();
            return Ok(());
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
                Ok(())
            }
            Err(error) => match state.jobs.pop_back() {
                Some(job) => Err((job, error)),
                None => Ok(()),
            },
        }
    }

    fn serve(&self) {
        let mut state = self.lock();
        loop {
            if let Some(job) = state.jobs.pop_front() {
                drop(state);
                job.resume();
                state = self.lock();
                continue;
            }
            if state.idle >= self.spare {
                break;
            }
            state.idle += 1;
            state = self
                .wake
                .wait_timeout_while(state, KEEP_ALIVE, |state| state.jobs.is_empty())
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            state.idle -= 1;
            if state.jobs.is_empty() {
                break;
            }
        }
        state.threads -= 1;
    }
}
