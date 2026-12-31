//! Writes the log of changes back to the database while others go on.
//!
//! SQLite does that itself after a thousand pages, but on the connection that
//! made the last change. It waits for the disk twice, and so did every command
//! that came meanwhile.

use std::ffi::c_int;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use rusqlite::hooks::Wal;
use rusqlite::{Connection, OpenFlags};

use crate::error::Result;

/// Pages in the log after which it is written back, as SQLite would.
const PAGES: c_int = 1_000;

/// With so many the connection helps itself: whoever changes something waits,
/// but the log, which takes room on the disk, does not grow for ever.
const MOST: c_int = 8 * PAGES;

/// How often in a row to write back what has come meanwhile. The log only starts
/// over when nothing is left in it.
const ROUNDS: usize = 3;

type WriteBack = fn(&Path) -> Result<()>;

/// The thread that writes the log back, if there is one.
#[derive(Clone, Default)]
pub(crate) struct Writer(Arc<Mutex<Option<JoinHandle<()>>>>);

impl Writer {
    fn thread(&self) -> std::sync::MutexGuard<'_, Option<JoinHandle<()>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_at_work(&self) -> bool {
        self.thread().as_ref().is_some_and(|t| !t.is_finished())
    }

    fn start(&self, path: &Path, write_back: WriteBack) {
        let path = path.to_owned();
        let thread = std::thread::Builder::new()
            .name("serenya-log".into())
            .spawn(move || {
                if let Err(error) = write_back(&path) {
                    tracing::warn!(%error, "cannot write the database log back yet");
                }
            });
        match thread {
            Ok(thread) => *self.thread() = Some(thread),
            Err(error) => tracing::warn!(%error, "cannot start writing the database log back"),
        }
    }

    /// Waits until it does not use the database.
    pub fn finish(&self) {
        let thread = self.thread().take();
        if thread.is_some_and(|thread| thread.join().is_err()) {
            tracing::error!("writing the database log back panicked");
        }
    }
}

/// Has the log of `conn`, which is the database at `path`, written back by
/// another thread from now on. Of a `new` one the disk may have nothing yet.
pub(crate) fn hand_over(conn: &mut Connection, path: &Path, new: bool) -> Result<Writer> {
    hand_over_to(conn, path, new, write_back)
}

fn hand_over_to(
    conn: &mut Connection,
    path: &Path,
    mut new: bool,
    write_back: WriteBack,
) -> Result<Writer> {
    let writer = Writer::default();
    let (path, at_work) = (PathBuf::from(path), writer.clone());
    let (mut last, mut due) = (0, PAGES);
    // This takes the place of what SQLite does by itself.
    conn.wal_hook(Some(move |log: &mut Wal, pages: c_int| {
        if pages < last {
            due = PAGES;
        }
        last = pages;
        // The first change of a new database waits for the database as well:
        // should its file be empty after a power cut, the log would not count.
        let first = std::mem::take(&mut new);
        if pages < due && !first {
            return Ok(());
        }
        if pages >= MOST || first {
            // While the thread is at it, the log cannot start over.
            at_work.finish();
            // The change itself is saved, so this must not make it fail.
            if let Err(error) = log.checkpoint() {
                tracing::warn!(%error, pages, "cannot write the database log back");
            }
        } else if at_work.is_at_work() {
            return Ok(());
        } else {
            at_work.start(&path, write_back);
        }
        due = pages + PAGES;
        Ok(())
    }))?;
    Ok(writer)
}

fn write_back(path: &Path) -> Result<()> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    for _ in 0..ROUNDS {
        let (busy, all, written): (bool, i64, i64) =
            conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        // Busy: another process does the same.
        if busy || written == all {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Condvar;
    use std::time::Duration;

    use super::*;

    fn database(dir: &tempfile::TempDir) -> (Connection, PathBuf) {
        let path = dir.path().join("log.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; CREATE TABLE t (b BLOB);",
        )
        .unwrap();
        (conn, path)
    }

    /// Adds about `pages` pages to the log.
    fn change(conn: &Connection, pages: usize) {
        for _ in 0..pages / 10 {
            conn.execute("INSERT INTO t VALUES (zeroblob(32768))", [])
                .unwrap();
        }
    }

    fn log_pages(path: &Path) -> u64 {
        let mut log = path.as_os_str().to_owned();
        log.push("-wal");
        std::fs::metadata(log).unwrap().len() / 4096
    }

    #[test]
    fn nobody_waits_while_the_log_is_written_back() {
        static MAY_END: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
        fn slow_disk(path: &Path) -> Result<()> {
            let ended = MAY_END.0.lock().unwrap();
            drop(MAY_END.1.wait_while(ended, |ended| !*ended).unwrap());
            write_back(path)
        }

        let dir = tempfile::tempdir().unwrap();
        let (mut conn, path) = database(&dir);
        let writer = hand_over_to(&mut conn, &path, false, slow_disk).unwrap();
        change(&conn, 3_000);
        // All of that was saved and can be read, and the disk is still at it.
        assert!(writer.is_at_work());
        let rows: i64 = conn
            .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 300);

        *MAY_END.0.lock().unwrap() = true;
        MAY_END.1.notify_all();
        writer.finish();
        // Everything was written back, so the next change starts the log over.
        let before = log_pages(&path);
        change(&conn, 500);
        assert_eq!(log_pages(&path), before, "the log goes on growing");
    }

    #[test]
    fn the_log_stays_small_although_changes_never_pause() {
        let dir = tempfile::tempdir().unwrap();
        let (mut conn, path) = database(&dir);
        let writer = hand_over(&mut conn, &path, false).unwrap();
        change(&conn, 40_000);
        writer.finish();
        assert!(log_pages(&path) < 2 * MOST as u64, "{}", log_pages(&path));
    }

    /// While another connection reads or writes the log back, it cannot start
    /// over, however much of it is written back.
    #[test]
    fn the_log_stays_small_on_a_slow_disk() {
        fn slow_disk(path: &Path) -> Result<()> {
            let conn = Connection::open(path)?;
            conn.execute_batch("BEGIN; SELECT count(*) FROM t;")?;
            // For as long as changes are saved meanwhile.
            let mut before = 0;
            while log_pages(path) > before {
                before = log_pages(path);
                std::thread::sleep(Duration::from_millis(300));
            }
            Ok(())
        }
        let dir = tempfile::tempdir().unwrap();
        let (mut conn, path) = database(&dir);
        let writer = hand_over_to(&mut conn, &path, false, slow_disk).unwrap();
        change(&conn, 20_000);
        assert!(log_pages(&path) < 2 * MOST as u64, "{}", log_pages(&path));
        writer.finish();
    }

    #[test]
    fn a_log_that_is_never_written_back_still_ends() {
        let dir = tempfile::tempdir().unwrap();
        let (mut conn, path) = database(&dir);
        let failing: WriteBack = |_| Err(crate::Error::invalid("the disk broke"));
        let writer = hand_over_to(&mut conn, &path, false, failing).unwrap();
        change(&conn, 40_000);
        writer.finish();
        assert!(log_pages(&path) < 2 * MOST as u64, "{}", log_pages(&path));
    }

    #[test]
    fn changes_survive_a_process_that_ends_meanwhile() {
        fn never(_: &Path) -> Result<()> {
            std::thread::sleep(Duration::from_millis(200));
            Ok(())
        }
        let dir = tempfile::tempdir().unwrap();
        let (mut conn, path) = database(&dir);
        let _writer = hand_over_to(&mut conn, &path, false, never).unwrap();
        change(&conn, 1_500);
        // As it is on the disk at this moment, without closing anything.
        let copy = dir.path().join("copy.db");
        std::fs::copy(&path, &copy).unwrap();
        let log = dir.path().join("log.db-wal");
        std::fs::copy(log, dir.path().join("copy.db-wal")).unwrap();
        let copy = Connection::open(copy).unwrap();
        let rows: i64 = copy
            .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 150);
    }
}
