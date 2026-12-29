//! Settings that were read or written lately, for the many who only want to
//! know them: every command asks for those of its server and its user.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::{Connection, Transaction};

use crate::db::{Store, committed};
use crate::error::Result;

const MOST: usize = 1024;

/// Another process may use the same database. So long after it was last asked
/// for changes that are not from here, it is asked again.
const TRUSTED: Duration = Duration::from_secs(10);

/// What the database has under some ids. Only its thread puts something in, in
/// the order of its work, so nothing here is older than the last change that
/// this process made.
#[derive(Debug)]
pub(crate) struct Known<T>(Mutex<Kept<T>>);

#[derive(Debug)]
struct Kept<T> {
    all: HashMap<u64, T>,
    /// When the database was asked for changes of others, and its answer.
    asked: Option<(Instant, i64)>,
}

impl<T> Default for Known<T> {
    fn default() -> Self {
        Self(Mutex::new(Kept {
            all: HashMap::new(),
            asked: None,
        }))
    }
}

impl<T: Clone> Known<T> {
    fn kept(&self) -> MutexGuard<'_, Kept<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Nothing if the database has to be asked first.
    fn get(&self, id: u64) -> Option<T> {
        let kept = self.kept();
        let (at, _) = kept.asked?;
        (at.elapsed() < TRUSTED).then(|| kept.all.get(&id).cloned())?
    }

    /// Forgets everything if somebody else has changed the database.
    fn ask(&self, conn: &Connection) -> Result<()> {
        let version = conn.pragma_query_value(None, "data_version", |row| row.get(0))?;
        let mut kept = self.kept();
        if kept.asked.is_none_or(|(_, before)| before != version) {
            kept.all.clear();
        }
        kept.asked = Some((Instant::now(), version));
        Ok(())
    }

    fn forget(&self, id: u64) {
        self.kept().all.remove(&id);
    }

    fn keep(&self, id: u64, value: &T) {
        let all = &mut self.kept().all;
        if all.len() >= MOST && !all.contains_key(&id) {
            // Any one: it is read again when it is wanted.
            let other = all.keys().next().copied();
            other.map(|id| all.remove(&id));
        }
        all.insert(id, value.clone());
    }
}

type Load<T> = fn(&Transaction<'_>, u64) -> Result<Option<T>>;

impl Store {
    /// The settings under `id`, or the defaults.
    pub(crate) async fn known<T>(&self, known: &Arc<Known<T>>, id: u64, load: Load<T>) -> Result<T>
    where
        T: Clone + Default + Send + 'static,
    {
        if let Some(value) = known.get(id) {
            return Ok(value);
        }
        let known = Arc::clone(known);
        self.call(move |conn| {
            known.ask(conn)?;
            if let Some(value) = known.get(id) {
                return Ok(value);
            }
            let value = load(&conn.transaction()?, id)?.unwrap_or_default();
            known.keep(id, &value);
            Ok(value)
        })
        .await
    }

    /// Changes the settings under `id` in one transaction, as [`Store::write`]
    /// and [`Store::write_soon`] do. If that fails they are what they were.
    pub(crate) async fn change_known<T, F>(
        &self,
        known: &Arc<Known<T>>,
        id: u64,
        synchronous: &'static str,
        operation: F,
    ) -> Result<T>
    where
        T: Clone + Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    {
        let known = Arc::clone(known);
        self.call(move |conn: &mut Connection| {
            known.ask(conn)?;
            known.forget(id);
            let value = committed(conn, synchronous, operation)?;
            known.keep(id, &value);
            Ok(value)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{Error, StoreLimits};

    async fn store() -> Store {
        Store::open_in_memory(StoreLimits::default()).await.unwrap()
    }

    /// Ends with the returned sender: the database is busy until then.
    fn busy(store: &Store) -> std::sync::mpsc::Sender<()> {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let store = store.clone();
        tokio::spawn(async move {
            store
                .call(move |_| {
                    let _ = wait.recv();
                    Ok(())
                })
                .await
        });
        go
    }

    #[tokio::test]
    async fn settings_that_are_known_do_not_wait_for_the_database() {
        let store = store().await;
        store.guild_settings(1).await.unwrap();
        store
            .update_user_settings(2, |s| s.autoplay = Some(true))
            .await
            .unwrap();
        let busy = busy(&store);
        tokio::task::yield_now().await;
        let asked = async {
            (
                store.guild_settings(1).await.unwrap().announce,
                store.user_settings(2).await.unwrap().autoplay,
            )
        };
        let answer = tokio::time::timeout(Duration::from_secs(5), asked).await;
        drop(busy);
        assert_eq!(answer.expect("waited for the database"), (true, Some(true)));
    }

    #[tokio::test]
    async fn a_change_is_seen_by_whoever_asks_next() {
        let store = store().await;
        for on in [true, false, true] {
            store
                .update_guild_settings(1, move |s| s.hints = on)
                .await
                .unwrap();
            assert_eq!(store.guild_settings(1).await.unwrap().hints, on);
            store
                .set_filter_profile(2, on.then(|| "{}".into()))
                .await
                .unwrap();
            let user = store.user_settings(2).await.unwrap();
            assert_eq!(user.filter_profile.is_some(), on);
        }
        store.reset_user_settings(2).await.unwrap();
        assert_eq!(
            store.user_settings(2).await.unwrap(),
            crate::UserSettings::default()
        );
        store
            .update_guild_settings(1, |s| s.hints = false)
            .await
            .unwrap();
        store.reset_guild_settings(1).await.unwrap();
        assert!(store.guild_settings(1).await.unwrap().hints);
    }

    #[tokio::test]
    async fn a_change_that_fails_changes_nothing() {
        let store = store().await;
        store
            .update_guild_settings(1, |s| s.queue_limit = Some(7))
            .await
            .unwrap();
        let refused = store
            .update_guild_settings(1, |s| s.queue_limit = Some(0))
            .await;
        assert!(matches!(refused, Err(Error::Invalid(_))));
        let broken = store
            .update_guild_settings(1, |_| panic!("interrupted"))
            .await;
        assert!(matches!(broken, Err(Error::Closed)));
        assert_eq!(store.guild_settings(1).await.unwrap().queue_limit, Some(7));
    }

    /// A second bot with the same database, or a hand that edits it.
    #[tokio::test]
    async fn what_another_process_changes_is_seen_in_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        let open = || Store::open(&path, StoreLimits::default());
        let (here, there) = (open().await.unwrap(), open().await.unwrap());
        assert!(here.guild_settings(1).await.unwrap().hints);
        there
            .update_guild_settings(1, |s| s.hints = false)
            .await
            .unwrap();
        let long_ago = Instant::now().checked_sub(TRUSTED).unwrap();
        here.guilds.kept().asked.as_mut().unwrap().0 = long_ago;
        assert!(!here.guild_settings(1).await.unwrap().hints);
    }

    #[test]
    fn only_so_many_are_kept() {
        let known = Known::default();
        known.kept().asked = Some((Instant::now(), 0));
        for id in 0..MOST as u64 + 10 {
            known.keep(id, &id);
        }
        assert_eq!(known.kept().all.len(), MOST);
        assert_eq!(known.get(MOST as u64 + 9), Some(MOST as u64 + 9));
        known.keep(MOST as u64 + 9, &0);
        assert_eq!(known.kept().all.len(), MOST);
    }
}
