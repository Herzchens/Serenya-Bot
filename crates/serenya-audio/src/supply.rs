//! What the network has ready for a demuxer, so that a worker can wait for
//! more of it without a thread.

use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use crate::pipeline::Shared;

#[derive(Debug, Default, Clone, Copy)]
struct State {
    /// Distinguishes transfers: one that was replaced may report once more.
    transfer: u64,
    /// The transfer is running, so more can arrive.
    open: bool,
    /// Received and not read yet, in bytes.
    ready: u64,
    /// The transfer waits for the reader, however little is ready.
    held_back: bool,
    /// Size and number of the reads made by the demuxer.
    last_read: u64,
    reads: u64,
}

#[derive(Default)]
pub(crate) struct Supply {
    state: Mutex<State>,
    reader: OnceLock<Weak<Shared>>,
}

impl std::fmt::Debug for Supply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.lock().fmt(f)
    }
}

impl Supply {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets the pipeline to wake when something arrives.
    pub fn set_reader(&self, shared: Weak<Shared>) {
        let _ = self.reader.set(shared);
    }

    /// Starts over for a new transfer and returns its number.
    pub fn begin(&self) -> u64 {
        let mut state = self.lock();
        state.transfer += 1;
        state.open = true;
        state.ready = 0;
        state.held_back = false;
        state.transfer
    }

    fn update(&self, transfer: u64, change: impl FnOnce(&mut State)) {
        {
            let mut state = self.lock();
            if state.transfer != transfer {
                return;
            }
            change(&mut state);
        }
        // Without the lock: waking looks at this supply again.
        if let Some(shared) = self.reader.get().and_then(Weak::upgrade) {
            shared.wake();
        }
    }

    pub fn arrived(&self, transfer: u64, bytes: usize, held_back: bool) {
        self.update(transfer, |state| {
            state.ready += bytes as u64;
            state.held_back = held_back;
        });
    }

    /// The broadcaster names what it plays.
    pub fn titled(&self, transfer: u64, title: String) {
        if self.lock().transfer == transfer
            && let Some(shared) = self.reader.get().and_then(Weak::upgrade)
        {
            shared.titled(title);
        }
    }

    /// Nothing more arrives: what a reader finds next, it finds at once.
    pub fn end(&self, transfer: u64) {
        self.update(transfer, |state| state.open = false);
    }

    pub fn taken(&self, bytes: usize) {
        let mut state = self.lock();
        state.ready = state.ready.saturating_sub(bytes as u64);
    }

    pub fn read(&self, bytes: usize) {
        let mut state = self.lock();
        state.last_read = bytes as u64;
        state.reads += 1;
    }

    /// Number and size of the last read.
    pub fn last_read(&self) -> (u64, u64) {
        let state = self.lock();
        (state.reads, state.last_read)
    }

    /// Whether reading `bytes` would not wait for the network.
    pub fn has(&self, bytes: u64) -> bool {
        let state = self.lock();
        !state.open || state.held_back || state.ready >= bytes
    }
}
