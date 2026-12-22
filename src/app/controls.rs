//! Which sent messages still have working controls, so that one can be switched
//! off before its time or given a new one.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

/// Messages with controls by their key: the message's own ID, or that of the
/// interaction it answers where Discord does not tell the former.
#[derive(Default)]
pub struct OpenControls(Mutex<HashMap<u64, oneshot::Sender<()>>>);

impl OpenControls {
    fn open(&self) -> MutexGuard<'_, HashMap<u64, oneshot::Sender<()>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits on behalf of the message `key`, instead of whoever did so far.
    /// The answer is `Ok` once its controls are used up, and an error once the
    /// message has become another one that is not for the waiter to touch.
    pub fn add(&self, key: u64) -> oneshot::Receiver<()> {
        let (used_up, wait) = oneshot::channel();
        self.open().insert(key, used_up);
        wait
    }

    /// The first of `keys` whose controls work.
    pub fn find(&self, keys: impl IntoIterator<Item = u64>) -> Option<u64> {
        let open = self.open();
        keys.into_iter().find(|key| open.contains_key(key))
    }

    /// Has the controls of the message switched off now.
    pub fn use_up(&self, key: u64) {
        if let Some(used_up) = self.open().remove(&key) {
            // Unheard, they are being switched off already.
            let _ = used_up.send(());
        }
    }

    /// The message was replaced by one without controls.
    pub fn forget(&self, key: u64) {
        self.open().remove(&key);
    }

    /// Drops those nobody waits for any more.
    pub fn sweep(&self) {
        self.open().retain(|_, used_up| !used_up.is_closed());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_waited_for_once() {
        let controls = OpenControls::default();
        let mut first = controls.add(7);
        assert_eq!(controls.find([1, 7]), Some(7));
        // Shown anew: the first wait must not bring the old content back.
        let mut second = controls.add(7);
        assert_eq!(first.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        controls.sweep();
        assert_eq!(controls.find([7]), Some(7));
        controls.use_up(7);
        assert_eq!(second.try_recv(), Ok(()));
        assert_eq!(controls.find([7]), None);

        drop(controls.add(8));
        controls.sweep();
        assert_eq!(controls.find([8]), None);
        let mut replaced = controls.add(9);
        controls.forget(9);
        assert!(replaced.try_recv().is_err());
    }
}
