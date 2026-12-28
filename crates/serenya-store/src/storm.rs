//! Playlists changed by many at once, on a disk that gives up at every point.

use std::collections::{BTreeMap, HashSet};

use rusqlite::Transaction;

use crate::entry::Entry;
use crate::error::{Error, Result};
use crate::playlist::{Playlist, PlaylistId, PlaylistRef};
use crate::{MatchMode, ProviderId, Store, StoreLimits, Visibility};

const OWNER: u64 = 1;

fn entry(id: impl Into<String>) -> Entry {
    let id = id.into();
    Entry {
        provider: ProviderId::YouTube,
        url: format!("https://www.youtube.com/watch?v={id}"),
        title: format!("Song {id}"),
        artists: vec![format!("Artist {id}")],
        album: None,
        duration_ms: Some(200_000),
        isrc: None,
        match_mode: MatchMode::Exact,
        excerpt: false,
        provider_item_id: id,
    }
}

fn entries(ids: impl IntoIterator<Item = &'static str>) -> Vec<Entry> {
    ids.into_iter().map(entry).collect()
}

/// Every row there is, and whether the positions have no hole.
async fn all(store: &Store) -> Vec<String> {
    store
        .read(|tx| {
            let mut rows = Vec::new();
            for table in ["playlists ORDER BY id", "playlist_entries ORDER BY 1, 2"] {
                let mut statement = tx.prepare(&format!("SELECT * FROM {table}"))?;
                let columns = statement.column_count();
                let mut found = statement.query([])?;
                while let Some(row) = found.next()? {
                    let values = (0..columns)
                        .map(|i| row.get::<_, rusqlite::types::Value>(i))
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    rows.push(format!("{values:?}"));
                }
            }
            let holes: i64 = tx.query_row(
                "SELECT count(*) FROM (SELECT 1 FROM playlist_entries GROUP BY playlist_id
                 HAVING min(position) <> 1 OR max(position) <> count(*))",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(holes, 0, "positions with a hole");
            Ok(rows)
        })
        .await
        .unwrap()
}

/// How a write is made to fail.
#[derive(Clone, Copy, Debug)]
enum Fault {
    /// The statement is undone, and the transaction is still open.
    Abort,
    /// SQLite ends the transaction itself.
    Rollback,
}

/// Has the write after `spared` others fail.
async fn break_after(store: &Store, spared: u32, fault: Fault) {
    let raise = match fault {
        Fault::Abort => "ABORT",
        Fault::Rollback => "ROLLBACK",
    };
    let mut sql = format!(
        "CREATE TEMP TABLE fuse (left INTEGER NOT NULL);
         INSERT INTO fuse VALUES ({spared});"
    );
    for table in ["playlists", "playlist_entries"] {
        for (at, what) in ["INSERT", "UPDATE", "DELETE"].iter().enumerate() {
            sql.push_str(&format!(
                "CREATE TEMP TRIGGER fuse_{table}_{at} BEFORE {what} ON main.{table} BEGIN
                     SELECT RAISE({raise}, 'the disk broke') WHERE (SELECT left FROM fuse) = 0;
                     UPDATE fuse SET left = left - 1;
                 END;"
            ));
        }
    }
    store
        .call(move |conn| Ok(conn.execute_batch(&sql)?))
        .await
        .unwrap();
}

async fn mend(store: &Store) {
    let mut sql = String::new();
    for table in ["playlists", "playlist_entries"] {
        for at in 0..3 {
            sql.push_str(&format!("DROP TRIGGER fuse_{table}_{at};"));
        }
    }
    sql.push_str("DROP TABLE temp.fuse;");
    store
        .call(move |conn| {
            assert!(conn.is_autocommit(), "a transaction was left open");
            Ok(conn.execute_batch(&sql)?)
        })
        .await
        .unwrap();
}

const CHANGES: [&str; 12] = [
    "create",
    "import",
    "add",
    "remove",
    "move",
    "swap",
    "shuffle",
    "deduplicate",
    "clone",
    "rename",
    "publish",
    "delete",
];

async fn change(store: &Store, what: &str, list: &Playlist) -> Result<()> {
    let (id, seen) = (list.id, list.revision);
    let new = || entries(["x", "y", "z"]);
    match what {
        "create" => store.create_playlist(OWNER, "New", new()).await.map(drop),
        "import" => {
            let import = store.begin_import(OWNER)?;
            import.commit("Imported", new()).await.map(drop)
        }
        "add" => store.add_entries(OWNER, id, new()).await.map(drop),
        "remove" => {
            let removed = store.remove_entries(OWNER, id, seen, vec![1, 3]).await;
            removed.map(drop)
        }
        "move" => store.move_entry(OWNER, id, seen, 1, 4).await.map(drop),
        "swap" => store.swap_entries(OWNER, id, seen, 1, 4).await.map(drop),
        "shuffle" => store.shuffle_playlist(OWNER, id).await.map(drop),
        "deduplicate" => store.deduplicate_playlist(OWNER, id).await.map(drop),
        "clone" => {
            let copy = store.clone_playlist(OWNER, id.into(), Some("Copy"));
            copy.await.map(drop)
        }
        "rename" => store.rename_playlist(OWNER, id, "Other").await.map(drop),
        "publish" => {
            let shown = store.set_playlist_visibility(OWNER, id, Visibility::Public);
            shown.await.map(drop)
        }
        "delete" => store.delete_playlist(OWNER, id).await,
        _ => unreachable!("{what}"),
    }
}

#[tokio::test]
async fn a_write_that_fails_at_any_step_leaves_everything_as_it_was() {
    for fault in [Fault::Abort, Fault::Rollback] {
        for what in CHANGES {
            let store = Store::open_in_memory(StoreLimits::default()).await.unwrap();
            let songs = entries(["a", "b", "a", "c", "d"]);
            let list = store.create_playlist(OWNER, "Mine", songs).await.unwrap();
            let before = all(&store).await;
            let mut failures = 0;
            loop {
                break_after(&store, failures, fault).await;
                let done = change(&store, what, &list).await;
                mend(&store).await;
                let after = all(&store).await;
                if done.is_ok() {
                    assert_ne!(after, before, "{what} changed nothing");
                    break;
                }
                assert_eq!(after, before, "{what}, {fault:?} after {failures} writes");
                failures += 1;
                assert!(failures < 100, "{what} never works");
            }
            assert!(failures > 0, "{what} writes nothing");
            store.health_check().await.unwrap();
        }
    }
}

/// The real thing: not a page more fits on the disk.
#[tokio::test]
async fn a_full_disk_costs_nothing_that_was_saved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let store = Store::open(&path, StoreLimits::default()).await.unwrap();
    let songs = |from: usize, count| (from..from + count).map(|n| entry(format!("{n}")));
    let list = store
        .create_playlist(OWNER, "Mine", songs(0, 50).collect())
        .await
        .unwrap();
    let before = all(&store).await;
    let pages = |more: Option<i64>| {
        let store = store.clone();
        async move {
            let set = move |conn: &mut rusqlite::Connection| {
                let now: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
                let most = more.map_or(1_000_000, |more| now + more);
                conn.query_row(&format!("PRAGMA max_page_count = {most}"), [], |_| Ok(()))?;
                Ok(())
            };
            store.call(set).await.unwrap();
        }
    };
    let mut refused = 0;
    for more in 0..40 {
        pages(Some(more)).await;
        let added = store.add_entries(OWNER, list.id, songs(100, 400).collect());
        if added.await.is_ok() {
            break;
        }
        refused += 1;
        assert_eq!(all(&store).await, before, "{more} pages");
    }
    assert!(refused > 3, "the disk was never full");
    pages(None).await;
    store
        .add_entries(OWNER, list.id, songs(1_000, 3).collect())
        .await
        .unwrap();
    store.health_check().await.unwrap();
    store.close().await.unwrap();
    let again = Store::open(&path, StoreLimits::default()).await.unwrap();
    let (list, songs) = again.load_playlist(OWNER, list.id.into()).await.unwrap();
    assert_eq!(list.entry_count, songs.len());
}

/// What a crowd did to one playlist, played back by one after the other in the
/// order of the revisions, has to give what is stored.
#[tokio::test(flavor = "multi_thread")]
async fn a_crowd_at_one_playlist_loses_no_change_and_makes_none_twice() {
    type Step = Box<dyn FnOnce(&mut Vec<String>) + Send>;
    let store = Store::open_in_memory(StoreLimits::default()).await.unwrap();
    let list = store.create_playlist(OWNER, "Mine", vec![]).await.unwrap();
    let id: PlaylistId = list.id;
    let mut crowd = tokio::task::JoinSet::new();
    for person in 0..40_usize {
        let store = store.clone();
        crowd.spawn(async move {
            let mut done: Vec<(u64, Step)> = Vec::new();
            let mut refused = 0;
            for turn in 0..25_usize {
                let now = store.get_playlist(OWNER, id.into()).await.unwrap();
                let (seen, count) = (now.revision, now.entry_count);
                let pick = |salt: usize| (person * 31 + turn * 17 + salt) % count.max(1);
                let made: Result<(u64, Step)> = match (person + turn) % 5 {
                    0 | 1 => {
                        let names: Vec<_> =
                            (0..3).map(|n| format!("{person}-{turn}-{n}")).collect();
                        let new = names.iter().cloned().map(entry).collect();
                        let added = store.add_entries(OWNER, id, new).await;
                        added.map(|p| {
                            let step: Step = Box::new(move |all| all.extend(names));
                            (p.revision, step)
                        })
                    }
                    2 => {
                        let at = pick(0);
                        let removed = store.remove_entries(OWNER, id, seen, vec![at + 1]).await;
                        removed.map(|(p, _)| {
                            let step: Step = Box::new(move |all| drop(all.remove(at)));
                            (p.revision, step)
                        })
                    }
                    3 => {
                        let (from, to) = (pick(0), pick(7));
                        let moved = store.move_entry(OWNER, id, seen, from + 1, to + 1).await;
                        moved.map(|p| {
                            let step: Step = Box::new(move |all| {
                                let song = all.remove(from);
                                all.insert(to, song);
                            });
                            (p.revision, step)
                        })
                    }
                    _ => {
                        let (a, b) = (pick(0), pick(11));
                        let swapped = store.swap_entries(OWNER, id, seen, a + 1, b + 1).await;
                        swapped.map(|p| {
                            let step: Step = Box::new(move |all| all.swap(a, b));
                            (p.revision, step)
                        })
                    }
                };
                match made {
                    Ok(step) => done.push(step),
                    // Somebody was faster, or there was nothing yet.
                    Err(Error::Conflict { .. } | Error::InvalidPosition { .. }) => refused += 1,
                    Err(error) => panic!("{error}"),
                }
            }
            (done, refused)
        });
    }
    let (mut steps, mut refused) = (BTreeMap::new(), 0);
    for (done, no) in crowd.join_all().await {
        refused += no;
        for (revision, step) in done {
            assert!(
                steps.insert(revision, step).is_none(),
                "revision {revision} twice"
            );
        }
    }
    assert!(refused > 0, "they never met");
    let changes = steps.len() as u64;
    let mut expected = Vec::new();
    for step in steps.into_values() {
        step(&mut expected);
    }
    let (list, songs) = store
        .load_playlist(OWNER, PlaylistRef::Id(id))
        .await
        .unwrap();
    let songs: Vec<_> = songs.into_iter().map(|e| e.provider_item_id).collect();
    assert_eq!(songs, expected);
    assert_eq!(list.revision, 1 + changes);
    assert_eq!(songs.iter().collect::<HashSet<_>>().len(), songs.len());
    let known = |tx: &Transaction<'_>| {
        let count: i64 = tx.query_row("SELECT count(*) FROM playlist_entries", [], |r| r.get(0))?;
        Ok(count)
    };
    assert_eq!(store.read(known).await.unwrap(), songs.len() as i64);
}

/// One that ends for any reason must not lock its user out of the next.
#[tokio::test(flavor = "multi_thread")]
async fn imports_that_fail_or_are_given_up_make_room_for_the_next() {
    let store = Store::open_in_memory(StoreLimits::default()).await.unwrap();
    let mut crowd = tokio::task::JoinSet::new();
    for n in 0..200 {
        let store = store.clone();
        crowd.spawn(async move {
            let Ok(import) = store.begin_import(OWNER) else {
                return;
            };
            let name = if n % 3 == 0 { "" } else { "Same" };
            let commit = import.commit(name, entries(["a"]));
            if n % 2 == 0 {
                // Fails for the name, or works once.
                let _ = commit.await;
            } else {
                let _ = tokio::time::timeout(std::time::Duration::ZERO, commit).await;
            }
        });
    }
    crowd.join_all().await;
    let import = store.begin_import(OWNER).expect("nobody imports any more");
    import.commit("After", entries(["b"])).await.unwrap();
}
