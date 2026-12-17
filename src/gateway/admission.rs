//! How many commands may run at once, so that a flood of them cannot pile up
//! tasks without end. Those beyond wait for their turn for a while.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::tr;
use crate::ui::reply::Reply;

/// Enough for someone pressing buttons while a search is still running.
const PER_USER: usize = 4;
/// At work at once, across all servers of one account.
const RUNNING: usize = 128;
/// At work or waiting for it.
const IN_ALL: usize = 2048;
/// How long a command waits for its turn. Discord is told after two seconds
/// that the answer takes longer.
const PATIENCE: Duration = Duration::from_secs(10);

pub(super) struct Admission {
    admitted: Mutex<Admitted>,
    turns: Arc<Semaphore>,
}

impl Default for Admission {
    fn default() -> Self {
        Self {
            admitted: Mutex::default(),
            turns: Arc::new(Semaphore::new(RUNNING)),
        }
    }
}

#[derive(Default)]
struct Admitted {
    all: usize,
    users: HashMap<u64, usize>,
}

/// A command's place among those admitted, given back when dropped.
struct Place {
    admission: Arc<Admission>,
    user: u64,
}

/// What a command holds while it runs.
pub(super) struct Permit {
    _turn: OwnedSemaphorePermit,
    _place: Place,
}

impl Admission {
    fn admitted(&self) -> MutexGuard<'_, Admitted> {
        self.admitted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn place(self: &Arc<Self>, user: u64) -> Option<Place> {
        let mut admitted = self.admitted();
        let own = admitted.users.get(&user).copied().unwrap_or(0);
        if admitted.all >= IN_ALL || own >= PER_USER {
            return None;
        }
        admitted.all += 1;
        admitted.users.insert(user, own + 1);
        drop(admitted);
        Some(Place {
            admission: self.clone(),
            user,
        })
    }

    /// Waits for a turn, in the order of arrival. `None` when there are too
    /// many already or it takes too long.
    pub(super) async fn enter(self: &Arc<Self>, user: u64) -> Option<Permit> {
        let place = self.place(user)?;
        let turn = tokio::time::timeout(PATIENCE, self.turns.clone().acquire_owned()).await;
        Some(Permit {
            _turn: turn.ok()?.ok()?,
            _place: place,
        })
    }

    /// Runs `work` when it is its turn, and says so if that never comes.
    pub(super) async fn run(
        self: Arc<Self>,
        user: u64,
        work: impl Future<Output = Reply>,
    ) -> Reply {
        match self.enter(user).await {
            Some(_permit) => work.await,
            None => Reply::error(tr!("gateway.busy")),
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut admitted = self.admission.admitted();
        admitted.all -= 1;
        if let Some(own) = admitted.users.get_mut(&self.user) {
            *own -= 1;
            if *own == 0 {
                admitted.users.remove(&self.user);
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
        let mine: Vec<_> = (0..PER_USER).filter_map(|_| admission.place(1)).collect();
        assert_eq!(mine.len(), PER_USER);
        assert!(admission.place(1).is_none());
        let others: Vec<_> = (2..)
            .take(IN_ALL)
            .filter_map(|user| admission.place(user))
            .collect();
        assert_eq!(others.len(), IN_ALL - PER_USER);
        drop((mine, others));
        assert_eq!(admission.admitted().all, 0);
        assert!(admission.admitted().users.is_empty());
        assert!(admission.place(1).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn a_command_whose_turn_never_comes_is_told_so() {
        let admission = Arc::new(Admission::default());
        let mut running = Vec::new();
        for user in 0..RUNNING as u64 {
            running.push(admission.enter(user).await.unwrap());
        }
        let late = admission.clone().run(9999, async { Reply::ok("done") });
        assert_eq!(late.await.body, tr!("gateway.busy"));
        assert_eq!(admission.admitted().all, RUNNING);
        running.pop();
        let next = admission.clone().run(9999, async { Reply::ok("done") });
        assert_eq!(next.await.body, "done");
        drop(running);
        assert_eq!(admission.admitted().all, 0);
    }

    #[tokio::test]
    async fn people_who_press_at_once_wait_for_their_turn() {
        // Regression: of 200 who played a track in the same moment, those
        // beyond the 128th were told to try again.
        let admission = Arc::new(Admission::default());
        let all: Vec<_> = (0..2 * RUNNING as u64)
            .map(|user| {
                let work = async {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    Reply::ok("done")
                };
                tokio::spawn(admission.clone().run(user, work))
            })
            .collect();
        let mut refused = 0;
        for one in all {
            refused += usize::from(one.await.unwrap().body != "done");
        }
        assert_eq!(refused, 0);
    }
}
