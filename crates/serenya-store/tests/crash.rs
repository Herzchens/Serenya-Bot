//! The process is killed in the middle of whatever it is writing, again and
//! again, on one database. What it had confirmed is there, and nothing is there
//! in part.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use serenya_store::{Store, StoreLimits};
use serenya_testkit::store::entries;

const OWNER: u64 = 1;
const VICTIM: &str = "SERENYA_STORE_VICTIM";
const WHOLE: usize = 60;
const KEPT: u64 = 4;

fn songs(count: usize) -> Vec<serenya_store::Entry> {
    let ids: Vec<String> = (0..count).map(|n| format!("song{n}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    entries(&ids)
}

/// Writes until it is killed, and says what is done.
async fn victim(path: &str) {
    let store = Store::open(path, StoreLimits::default()).await.unwrap();
    let said = |what: &str, n: u64| {
        let mut out = std::io::stdout().lock();
        writeln!(out, "DONE {what} {n}").unwrap();
        out.flush().unwrap();
    };
    let known = store.list_playlists(OWNER, OWNER).await.unwrap();
    let mut n = known
        .iter()
        .map(|p| p.name.parse::<u64>().unwrap())
        .max()
        .unwrap_or(0);
    loop {
        n += 1;
        let list = store
            .create_playlist(OWNER, &n.to_string(), songs(WHOLE))
            .await
            .unwrap();
        said("made", n);
        let more = songs(WHOLE);
        store.add_entries(OWNER, list.id, more).await.unwrap();
        said("grown", n);
        for old in store.list_playlists(OWNER, OWNER).await.unwrap() {
            let number = old.name.parse::<u64>().unwrap();
            if number + KEPT <= n {
                store.delete_playlist(OWNER, old.id).await.unwrap();
                said("deleted", number);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_killed_process_leaves_whole_playlists() {
    if let Ok(path) = std::env::var(VICTIM) {
        return victim(&path).await;
    }
    let rounds = std::env::var("CRASHES").map_or(25, |n| n.parse().unwrap());
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("serenya.db");
    let mut confirmed = 0;
    for round in 0..rounds {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["a_killed_process", "--nocapture"])
            .env(VICTIM, &path)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let reader = std::thread::spawn(move || {
            let lines = output.lines().map_while(Result::ok);
            let done = lines.filter_map(|line| {
                let at = line.find("DONE ")?;
                let (what, n) = line[at + 5..].split_once(' ')?;
                Some((what.to_owned(), n.parse::<u64>().ok()?))
            });
            done.collect::<Vec<_>>()
        });
        tokio::time::sleep(Duration::from_micros(150_000 + round * 7_919 % 60_000)).await;
        child.kill().unwrap();
        child.wait().unwrap();
        let done = reader.join().unwrap();
        confirmed += done.len();

        let store = Store::open(&path, StoreLimits::default()).await.unwrap();
        store.health_check().await.unwrap();
        let there = store.list_playlists(OWNER, OWNER).await.unwrap();
        let entries = |n: u64| {
            let list = there.iter().find(|p| p.name == n.to_string());
            list.map(|p| p.entry_count)
        };
        for list in &there {
            let (_, songs) = store.load_playlist(OWNER, list.id.into()).await.unwrap();
            assert_eq!(
                songs.len(),
                list.entry_count,
                "round {round}: {}",
                list.name
            );
            assert_eq!(songs.len() % WHOLE, 0, "round {round}: a part of a write");
        }
        let last = |what: &str| done.iter().rev().find(|(w, _)| w == what).map(|(_, n)| *n);
        if let Some(n) = last("made") {
            assert!(entries(n) >= Some(WHOLE), "round {round}: {n} is gone");
        }
        if let Some(n) = last("grown") {
            assert_eq!(entries(n), Some(2 * WHOLE), "round {round}: {n} shrank");
        }
        if let Some(n) = last("deleted") {
            assert_eq!(entries(n), None, "round {round}: {n} is back");
        }
        store.close().await.unwrap();
    }
    assert!(
        confirmed as u64 > rounds,
        "only {confirmed} writes were seen"
    );
}
