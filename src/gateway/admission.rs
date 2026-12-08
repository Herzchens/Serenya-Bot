//! How many commands may run at once, so that a flood of them cannot pile up
//! tasks without end.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::tr;
use crate::ui::reply::Reply;

/// Enough for someone pressing buttons while a search is still running.
const PER_USER: usize = 4;
/// Across all servers of one account.
const IN_ALL: usize = 128;

#[derive(Default)]
pub(super) struct Admission(Mutex<Running>);

#[derive(Default)]
struct Running {
    all: usize,
    users: HashMap<u64, usize>,
}

/// A running command's place, given back when dropped.
pub(super) struct Permit {
    admission: Arc<Admission>,
    user: u64,
}

impl Admission {
    fn running(&self) -> MutexGuard<'_, Running> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn enter(self: &Arc<Self>, user: u64) -> Option<Permit> {
        let mut running = self.running();
        let own = running.users.get(&user).copied().unwrap_or(0);
        if running.all >= IN_ALL || own >= PER_USER {
            return None;
        }
        running.all += 1;
        running.users.insert(user, own + 1);
        drop(running);
        Some(Permit {
            admission: self.clone(),
            user,
        })
    }

    /// Runs `work` if there is room for it, and says so otherwise.
    pub(super) async fn run(
        self: Arc<Self>,
        user: u64,
        work: impl Future<Output = Reply>,
    ) -> Reply {
        match self.enter(user) {
            Some(_permit) => work.await,
            None => Reply::error(tr!("gateway.busy")),
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut running = self.admission.running();
        running.all -= 1;
        if let Some(own) = running.users.get_mut(&self.user) {
            *own -= 1;
            if *own == 0 {
                running.users.remove(&self.user);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_user_and_the_account_are_both_bounded_and_places_come_back() {
        let admission = Arc::new(Admission::default());
        let mine: Vec<_> = (0..PER_USER).filter_map(|_| admission.enter(1)).collect();
        assert_eq!(mine.len(), PER_USER);
        assert!(admission.enter(1).is_none());
        let others: Vec<_> = (2..)
            .take(IN_ALL)
            .filter_map(|user| admission.enter(user))
            .collect();
        assert_eq!(others.len(), IN_ALL - PER_USER);
        drop((mine, others));
        assert_eq!(admission.running().all, 0);
        assert!(admission.running().users.is_empty());
        assert!(admission.enter(1).is_some());
    }
}
