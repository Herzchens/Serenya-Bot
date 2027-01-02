//! SQLite access on one dedicated thread, driven through a bounded channel.

use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, Transaction, TransactionBehavior};
use tokio::sync::{mpsc, oneshot};

use crate::config::{Config, LimitsConfig, VoiceConfig};
use crate::error::{Error, Result};
use crate::guild::GuildSettings;
use crate::known::Known;
use crate::log::{self, Writer};
use crate::schema;
use crate::user::UserSettings;

const QUEUE_DEPTH: usize = 64;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Host limits enforced by the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreLimits {
    pub max_queue_size: u32,
    pub max_playlists_per_user: usize,
    pub max_playlist_entries: usize,
    pub playlist_name_max: usize,
    pub history_per_user: usize,
    /// Upper bound of the per-guild idle timeout override.
    pub idle_timeout_seconds: u64,
    /// Upper bound of the per-guild empty-channel hold override.
    pub empty_channel_hold_seconds: u64,
}

impl Default for StoreLimits {
    fn default() -> Self {
        Self::from_parts(&LimitsConfig::default(), &VoiceConfig::default())
    }
}

impl StoreLimits {
    pub fn from_config(config: &Config) -> Self {
        Self::from_parts(&config.limits, &config.voice)
    }

    fn from_parts(limits: &LimitsConfig, voice: &VoiceConfig) -> Self {
        Self {
            max_queue_size: limits.max_queue_size,
            max_playlists_per_user: limits.max_playlists_per_user,
            max_playlist_entries: limits.max_playlist_entries,
            playlist_name_max: limits.playlist_name_max,
            history_per_user: limits.history_per_user,
            idle_timeout_seconds: voice.idle_timeout_seconds,
            empty_channel_hold_seconds: voice.empty_channel_hold_seconds,
        }
    }
}

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

enum Message {
    Run(Job),
    Close(oneshot::Sender<Result<()>>),
}

/// Cheap to clone. All clones share one connection thread.
///
/// Operations are queued in order. Dropping a returned future after it was
/// queued does not cancel the operation: it still commits or fails as a whole.
#[derive(Clone)]
pub struct Store {
    tx: mpsc::Sender<Message>,
    pub(crate) limits: StoreLimits,
    pub(crate) imports: Arc<Mutex<HashSet<u64>>>,
    pub(crate) guilds: Arc<Known<GuildSettings>>,
    pub(crate) users: Arc<Known<UserSettings>>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl Store {
    /// Opens or creates the database and migrates it to the current schema.
    /// A database written by a newer version is refused without modification.
    pub async fn open(path: impl AsRef<Path>, limits: StoreLimits) -> Result<Self> {
        Self::start(Some(path.as_ref().to_path_buf()), limits).await
    }

    /// A private, non-persistent database (diagnostics and tests).
    pub async fn open_in_memory(limits: StoreLimits) -> Result<Self> {
        Self::start(None, limits).await
    }

    async fn start(path: Option<PathBuf>, limits: StoreLimits) -> Result<Self> {
        let (tx, mut rx) = mpsc::channel::<Message>(QUEUE_DEPTH);
        let (ready_tx, ready_rx) = oneshot::channel();
        std::thread::Builder::new()
            .name("serenya-store".into())
            .spawn(move || {
                let (mut conn, log) = match connect(path.as_deref()) {
                    Ok(conn) => conn,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                if ready_tx.send(Ok(())).is_err() {
                    return;
                }
                while let Some(message) = rx.blocking_recv() {
                    match message {
                        Message::Run(job) => {
                            // A panicking job drops its transaction (rollback)
                            // and its reply channel; later jobs keep working.
                            if catch_unwind(AssertUnwindSafe(|| job(&mut conn))).is_err() {
                                tracing::error!("store operation panicked");
                            }
                        }
                        Message::Close(reply) => {
                            rx.close();
                            log.finish();
                            let result = conn.close().map_err(|(_, error)| Error::from(error));
                            let _ = reply.send(result);
                            // Dropping the queue would lose the work of a
                            // sender that has its place but has not put
                            // anything there yet, and it would wait for good.
                            while rx.blocking_recv().is_some() {}
                            return;
                        }
                    }
                }
                // Nobody has the store any more.
                log.finish();
            })
            .map_err(|error| Error::invalid(format!("cannot start store thread: {error}")))?;
        ready_rx.await.map_err(|_| Error::Closed)??;
        Ok(Self {
            tx,
            limits,
            imports: Arc::default(),
            guilds: Arc::default(),
            users: Arc::default(),
        })
    }

    pub fn limits(&self) -> StoreLimits {
        self.limits
    }

    /// Finishes queued operations and closes the database for every clone.
    pub async fn close(&self) -> Result<()> {
        let (reply, response) = oneshot::channel();
        self.tx
            .send(Message::Close(reply))
            .await
            .map_err(|_| Error::Closed)?;
        response.await.map_err(|_| Error::Closed)?
    }

    /// Runs `PRAGMA quick_check` inside a write transaction. Intended for
    /// startup preflight and diagnostics.
    pub async fn health_check(&self) -> Result<()> {
        self.write(|tx| {
            let status: String = tx.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
            if status != "ok" {
                return Err(Error::Corrupt("quick_check failed".into()));
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn call<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let (reply, response) = oneshot::channel();
        let job: Job = Box::new(move |conn| {
            let _ = reply.send(operation(conn));
        });
        self.tx
            .send(Message::Run(job))
            .await
            .map_err(|_| Error::Closed)?;
        response.await.map_err(|_| Error::Closed)?
    }

    /// Runs `operation` in an immediate transaction; an error rolls back. What
    /// it changed is on the disk when this returns.
    pub(crate) async fn write<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    {
        self.commit("FULL", operation).await
    }

    /// Like [`Store::write`], for what may be lost: it does not wait for the
    /// disk, and neither do the commands behind it. The change survives the end
    /// of this process, but a power cut can take the last seconds back. The
    /// database stays consistent either way.
    pub(crate) async fn write_soon<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    {
        self.commit("NORMAL", operation).await
    }

    async fn commit<T, F>(&self, synchronous: &'static str, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    {
        self.call(move |conn| committed(conn, synchronous, operation))
            .await
    }

    /// Runs `operation` on one consistent snapshot.
    pub(crate) async fn read<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    {
        self.call(move |conn| {
            let tx = conn.transaction()?;
            operation(&tx)
        })
        .await
    }
}

/// What `operation` returned, once its changes are in the database.
pub(crate) fn committed<T>(
    conn: &mut Connection,
    synchronous: &str,
    operation: impl FnOnce(&Transaction<'_>) -> Result<T>,
) -> Result<T> {
    conn.pragma_update(None, "synchronous", synchronous)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let value = operation(&tx)?;
    tx.commit()?;
    Ok(value)
}

/// The connection, and who writes its log back.
fn connect(path: Option<&Path>) -> Result<(Connection, Writer)> {
    let (mut conn, new) = connect_after(path, keep_copy)?;
    let Some(path) = path else {
        return Ok((conn, Writer::default()));
    };
    let log = log::hand_over(&mut conn, path, new)?;
    Ok((conn, log))
}

/// Updates an older database only after `copy` has saved it. Also returns whether
/// the database is new and the disk may not have it yet.
fn connect_after(
    path: Option<&Path>,
    copy: fn(&Connection, &Path) -> Result<PathBuf>,
) -> Result<(Connection, bool)> {
    let mut conn = match path {
        Some(path) => Connection::open(path)?,
        None => Connection::open_in_memory()?,
    };
    conn.busy_timeout(BUSY_TIMEOUT)?;
    // Checked before anything that could modify a newer database.
    let latest = schema::MIGRATIONS.len();
    let version = schema::check_version(&conn, latest)?;
    let new = conn.query_row(
        "PRAGMA page_count",
        [],
        |row| Ok(row.get::<_, i64>(0)? == 0),
    )?;
    if new {
        // It has nothing to lose yet, and the start would wait for the disk
        // six times. Every change says for itself how it is to be saved.
        conn.pragma_update(None, "synchronous", "OFF")?;
    }
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if path.is_some() && !mode.eq_ignore_ascii_case("wal") {
        return Err(Error::invalid(format!(
            "the database location does not support WAL (journal mode {mode})"
        )));
    }
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "trusted_schema", false)?;
    // A new one has nothing to lose.
    if let Some(path) = path.filter(|_| (1..latest).contains(&version)) {
        let copy = copy(&conn, path).map_err(|error| {
            Error::invalid(format!(
                "cannot copy the database, which an update has to come after: {error}"
            ))
        })?;
        tracing::info!(copy = %copy.display(), "copied the database before updating it");
    }
    schema::migrate(&mut conn, schema::MIGRATIONS)?;
    Ok((conn, new))
}

/// Copies the database as it is to a file next to it. An older version of the
/// bot refuses an updated database, so this is the way back to it.
fn keep_copy(conn: &Connection, path: &Path) -> Result<PathBuf> {
    let beside = |end: String| {
        let mut name = path.as_os_str().to_owned();
        name.push(end);
        PathBuf::from(name)
    };
    // Processes that share the database may be updated at the same time.
    let partial = beside(format!(".{}.partial", uuid::Uuid::new_v4()));
    let kept = write_copy(conn, &partial).and_then(|version| {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let seconds = now.unwrap_or_default().as_secs();
        let copy = beside(format!(".v{version}-{seconds}.bak"));
        std::fs::rename(&partial, &copy)
            .map_err(|error| Error::invalid(format!("{}: {error}", copy.display())))?;
        Ok(copy)
    });
    if kept.is_err()
        && partial.exists()
        && let Err(error) = std::fs::remove_file(&partial)
    {
        tracing::warn!(%error, copy = %partial.display(), "cannot remove an incomplete copy");
    }
    kept
}

/// Returns the schema version of what was copied, which another process may have
/// updated by then.
fn write_copy(conn: &Connection, to: &Path) -> Result<i64> {
    let into = to
        .to_str()
        .ok_or_else(|| Error::invalid("its path is not valid Unicode"))?;
    // It holds what users saved, so it is for the owner of the file alone.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(to)
        .map_err(|error| Error::invalid(format!("{into}: {error}")))?;
    conn.execute("VACUUM INTO ?1", [into])?;
    let copy = Connection::open(to)?;
    let version = copy.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    // Closed here, or Windows would not rename it.
    copy.close().map_err(|(_, error)| error)?;
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSERT: &str = "INSERT INTO guild_settings (guild_id) VALUES (1)";

    async fn rows(store: &Store) -> i64 {
        store
            .read(|tx| Ok(tx.query_row("SELECT count(*) FROM guild_settings", [], |r| r.get(0))?))
            .await
            .unwrap()
    }

    /// A sender that has its place when the store closes puts its work where
    /// nobody looks any more, and keeps the queue that holds it alive.
    #[tokio::test]
    async fn whoever_asks_while_the_store_closes_gets_an_answer() {
        let store = Store::open_in_memory(StoreLimits::default()).await.unwrap();
        let place = store.tx.reserve().await.unwrap();
        store.close().await.unwrap();
        // The thread is gone by now, or waits for this one.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let (reply, answer) = oneshot::channel::<()>();
        place.send(Message::Run(Box::new(move |_| drop(reply))));
        let answer = tokio::time::timeout(std::time::Duration::from_secs(5), answer).await;
        assert!(matches!(answer, Ok(Err(_))), "never answered");
    }

    #[tokio::test]
    async fn failed_and_panicking_transactions_roll_back_and_the_store_survives() {
        let store = Store::open_in_memory(StoreLimits::default()).await.unwrap();

        let failed: Result<()> = store
            .write(|tx| {
                tx.execute(INSERT, [])?;
                Err(Error::invalid("interrupted"))
            })
            .await;
        assert!(matches!(failed, Err(Error::Invalid(_))));

        let panicked: Result<()> = store
            .write(|tx| {
                tx.execute(INSERT, [])?;
                panic!("interrupted");
            })
            .await;
        assert!(matches!(panicked, Err(Error::Closed)));

        assert_eq!(rows(&store).await, 0);
        store.health_check().await.unwrap();
    }

    #[tokio::test]
    async fn an_uncommitted_transaction_is_gone_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        let store = Store::open(&path, StoreLimits::default()).await.unwrap();
        store.close().await.unwrap();

        // A connection dropped between a write and its commit.
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!("BEGIN IMMEDIATE; {INSERT};"))
                .unwrap();
        }

        let store = Store::open(&path, StoreLimits::default()).await.unwrap();
        assert_eq!(rows(&store).await, 0);
    }

    /// SQLite throws the log away when the file it belongs to is still empty, as
    /// it could be after a power cut, and with it what was saved since.
    #[test]
    fn the_first_change_saves_a_new_database_without_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let (mut conn, _log) = connect(Some(&dir.path().join("new.db"))).unwrap();
        // Of an empty file SQLite throws the log away.
        committed(&mut conn, "FULL", |tx| {
            Ok(tx.execute_batch("CREATE TABLE saved (a)")?)
        })
        .unwrap();
        let alone = dir.path().join("alone.db");
        std::fs::copy(dir.path().join("new.db"), &alone).unwrap();
        let alone = Connection::open(alone).unwrap();
        alone.prepare("SELECT a FROM saved").unwrap();
        let version = schema::check_version(&alone, usize::MAX);
        assert_eq!(version.unwrap(), schema::MIGRATIONS.len());
    }

    #[tokio::test]
    async fn connection_pragmas_are_applied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        let store = Store::open(&path, StoreLimits::default()).await.unwrap();
        let (mode, keys, timeout): (String, i64, i64) = store
            .read(|tx| {
                Ok((
                    tx.query_row("PRAGMA journal_mode", [], |r| r.get(0))?,
                    tx.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?,
                    tx.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?,
                ))
            })
            .await
            .unwrap();
        assert_eq!((mode.as_str(), keys, timeout), ("wal", 1, 5000));
    }

    #[tokio::test]
    async fn only_what_may_be_lost_does_not_wait_for_the_disk() {
        const FULL: i64 = 2;
        const NORMAL: i64 = 1;
        let mode = |tx: &Transaction<'_>| {
            let mode: i64 = tx.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
            Ok(mode)
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        let store = Store::open(&path, StoreLimits::default()).await.unwrap();
        assert_eq!(store.write(mode).await.unwrap(), FULL);
        assert_eq!(store.write_soon(mode).await.unwrap(), NORMAL);
        assert_eq!(store.write(mode).await.unwrap(), FULL);

        // Neither an error nor a panic leaves the next one without it.
        let panicked: Result<()> = store.write_soon(|_| panic!("interrupted")).await;
        assert!(matches!(panicked, Err(Error::Closed)));
        assert_eq!(store.write(mode).await.unwrap(), FULL);

        // Another process would see it at once, so this one may be killed.
        let insert = |tx: &Transaction<'_>| Ok(tx.execute(INSERT, [])?);
        store.write_soon(insert).await.unwrap();
        let other = Store::open(&path, StoreLimits::default()).await.unwrap();
        assert_eq!(rows(&other).await, 1);
    }

    /// The copies made next to the database at `path`.
    fn copies(path: &Path) -> Vec<PathBuf> {
        let files = std::fs::read_dir(path.parent().unwrap()).unwrap();
        let files = files.map(|file| file.unwrap().path());
        files
            .filter(|file| file.extension().is_some_and(|e| e == "bak"))
            .collect()
    }

    /// What users of 2.0.0 have, in the schema that 2.0.0 made.
    fn as_2_0_0(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(include_str!("../tests/data/2.0.0.sql"))
            .unwrap();
    }

    #[tokio::test]
    async fn a_database_of_2_0_0_is_copied_and_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        as_2_0_0(&path);
        let store = Store::open(&path, StoreLimits::default()).await.unwrap();

        let guild = store.guild_settings(1).await.unwrap();
        assert_eq!(guild.prefix.as_deref(), Some("s."));
        assert_eq!(guild.allowed_text_channels, [11, 12]);
        assert_eq!(guild.queue_limit, Some(50));
        assert!(!guild.announce && guild.hints && guild.skip_segments);
        assert!(!guild.compact_panel);
        let user = store.user_settings(5).await.unwrap();
        assert_eq!(user.vocal_language.as_deref(), Some("ja"));
        assert_eq!(user.filter_profile.as_deref(), Some("{}"));
        assert_eq!((user.autoplay, user.history_enabled), (Some(true), true));
        assert_eq!(user.compact_panel, None);
        let stays = store.stays(7).await.unwrap();
        assert_eq!(stays.len(), 1);
        assert_eq!((stays[0].channel, stays[0].volume), (10, 100));
        let count = |table: &'static str| {
            store.read(move |tx| {
                let sql = format!("SELECT count(*) FROM {table}");
                Ok(tx.query_row(&sql, [], |row| row.get::<_, i64>(0))?)
            })
        };
        assert_eq!(count("playlists").await.unwrap(), 1);
        assert_eq!(count("playlist_entries").await.unwrap(), 2);
        assert_eq!(count("history").await.unwrap(), 1);
        store.health_check().await.unwrap();

        let found = copies(&path);
        assert_eq!(found.len(), 1, "{found:?}");
        let copy = Connection::open(&found[0]).unwrap();
        // 2.0.0 opens this one.
        assert_eq!(schema::check_version(&copy, 4).unwrap(), 4);
        let titles: i64 = copy
            .query_row("SELECT count(*) FROM playlist_entries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(titles, 2);
        // Nothing to update, nothing to copy.
        store.close().await.unwrap();
        Store::open(&path, StoreLimits::default()).await.unwrap();
        assert_eq!(copies(&path).len(), 1);
    }

    #[test]
    fn a_database_that_cannot_be_copied_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        as_2_0_0(&path);
        let refused = connect_after(Some(&path), |_, _| Err(Error::invalid("the disk is full")));
        let reason = refused.unwrap_err().to_string();
        assert!(reason.contains("the disk is full"), "{reason}");
        let conn = Connection::open(&path).unwrap();
        assert_eq!(schema::check_version(&conn, 4).unwrap(), 4);

        // SQLite refuses this only after the file is there.
        conn.execute_batch("BEGIN").unwrap();
        keep_copy(&conn, &path).unwrap_err();
        let files = std::fs::read_dir(dir.path()).unwrap();
        let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        let left: Vec<_> = names
            .filter(|name| !name.starts_with("store.db-"))
            .collect();
        assert_eq!(left, ["store.db"]);
    }

    #[test]
    fn a_copy_is_named_after_what_is_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        as_2_0_0(&path);
        let ours = Connection::open(&path).unwrap();
        assert_eq!(schema::check_version(&ours, 4).unwrap(), 4);
        // Another process is faster.
        let mut other = Connection::open(&path).unwrap();
        schema::migrate(&mut other, schema::MIGRATIONS).unwrap();
        let copy = keep_copy(&ours, &path).unwrap();
        let name = copy.file_name().unwrap().to_str().unwrap();
        let latest = schema::MIGRATIONS.len();
        assert!(name.starts_with(&format!("store.db.v{latest}-")), "{name}");
    }

    #[tokio::test]
    async fn a_new_database_is_not_copied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        Store::open(&path, StoreLimits::default()).await.unwrap();
        assert!(copies(&path).is_empty());
    }

    #[tokio::test]
    async fn closed_store_rejects_operations() {
        let store = Store::open_in_memory(StoreLimits::default()).await.unwrap();
        let clone = store.clone();
        store.close().await.unwrap();
        assert!(matches!(clone.health_check().await, Err(Error::Closed)));
    }
}
