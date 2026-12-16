use rand::SeedableRng;
use rand::rngs::StdRng;
use resonare::ProviderId;

use super::*;

fn new(name: &str, owner: UserId) -> NewEntry {
    let track = TrackInfo::new(ProviderId::Direct, name, "https://example.com/", name);
    NewEntry::by(owner, track, MatchMode::Exact)
}

fn queue(names: &[&str]) -> Queue {
    let mut q = Queue::default();
    q.push(names.iter().map(|n| new(n, 1)).collect(), 100)
        .unwrap();
    q.start();
    q
}

fn current(q: &Queue) -> &str {
    q.current().map_or("-", |e| e.track.title.as_str())
}

fn waiting(q: &Queue) -> Vec<&str> {
    q.waiting().map(|e| e.track.title.as_str()).collect()
}

#[test]
fn natural_end_follows_loop_mode() {
    let mut q = queue(&["a", "b"]);
    q.loop_mode = LoopMode::Track;
    q.advance(Ending::Natural);
    assert_eq!(current(&q), "a");
    q.loop_mode = LoopMode::Queue;
    q.advance(Ending::Natural);
    assert_eq!((current(&q), waiting(&q)), ("b", vec!["a"]));
    q.loop_mode = LoopMode::Off;
    q.advance(Ending::Natural);
    q.advance(Ending::Natural);
    assert!(q.is_empty());
}

#[test]
fn skipped_and_failed_entries_are_not_requeued() {
    let mut q = queue(&["a", "b", "c"]);
    q.loop_mode = LoopMode::Queue;
    q.skip(1).unwrap();
    q.advance(Ending::Failed);
    assert_eq!((current(&q), waiting(&q)), ("c", vec![]));
    // A skip overrides track looping.
    q.loop_mode = LoopMode::Track;
    assert!(q.skip(1).unwrap().is_none());
    // Failed entries never enter history.
    assert_eq!(q.history().count(), 2);
}

#[test]
fn multi_skip_and_range_rejection() {
    let mut q = queue(&["a", "b", "c", "d"]);
    assert_eq!(
        q.skip(5).unwrap_err(),
        QueueError::NotEnough { available: 4 }
    );
    assert_eq!(
        q.skip(0).unwrap_err(),
        QueueError::NotEnough { available: 4 }
    );
    assert_eq!(q.skip_targets(3).unwrap().len(), 3);
    q.skip(3).unwrap();
    assert_eq!(current(&q), "d");
}

#[test]
fn jump_starts_the_selected_entry() {
    let mut q = queue(&["a", "b", "c", "d"]);
    q.jump(2).unwrap();
    assert_eq!((current(&q), waiting(&q)), ("c", vec!["d"]));
    assert!(q.jump(2).is_err());
}

#[test]
fn previous_does_not_oscillate() {
    let mut q = queue(&["a", "b", "c"]);
    q.advance(Ending::Natural);
    q.advance(Ending::Natural);
    assert_eq!(current(&q), "c");
    q.previous(1, 100).unwrap();
    assert_eq!((current(&q), waiting(&q)), ("b", vec!["c"]));
    q.previous(1, 100).unwrap();
    assert_eq!((current(&q), waiting(&q)), ("a", vec!["b", "c"]));
    assert!(q.previous(1, 100).is_err());
}

#[test]
fn previous_multiple_restores_order() {
    let mut q = queue(&["a", "b", "c", "d"]);
    for _ in 0..3 {
        q.advance(Ending::Natural);
    }
    q.previous(3, 100).unwrap();
    assert_eq!((current(&q), waiting(&q)), ("a", vec!["b", "c", "d"]));
}

#[test]
fn previous_returns_only_what_actually_played() {
    // "b" is passed over by the skip without ever being played.
    let mut q = queue(&["a", "b", "c"]);
    q.skip(2).unwrap();
    assert_eq!(current(&q), "c");
    assert_eq!(q.history().count(), 1);
    q.previous(1, 100).unwrap();
    assert_eq!((current(&q), waiting(&q)), ("a", vec!["c"]));
    assert!(q.previous(1, 100).is_err());

    let mut q = queue(&["a", "b", "c", "d"]);
    q.jump(2).unwrap();
    assert_eq!(current(&q), "c");
    assert_eq!(q.history().count(), 1);
    assert!(q.previous(2, 100).is_err());
}

#[test]
fn previous_under_queue_loop_does_not_duplicate() {
    let mut q = queue(&["a", "b"]);
    q.loop_mode = LoopMode::Queue;
    q.advance(Ending::Natural);
    q.previous(1, 100).unwrap();
    assert_eq!((current(&q), waiting(&q)), ("a", vec!["b"]));
}

#[test]
fn going_back_through_repeats_restores_each_entry_once() {
    let mut q = queue(&["a", "b"]);
    q.loop_mode = LoopMode::Queue;
    for _ in 0..4 {
        q.advance(Ending::Natural);
    }
    // Played so far: a, b, a, b; "a" plays again.
    assert_eq!((current(&q), waiting(&q)), ("a", vec!["b"]));
    q.previous(3, 100).unwrap();
    assert_eq!((current(&q), waiting(&q)), ("b", vec!["a"]));

    let mut q = queue(&["a"]);
    q.loop_mode = LoopMode::Queue;
    for _ in 0..3 {
        q.advance(Ending::Natural);
    }
    q.previous(2, 100).unwrap();
    assert_eq!((current(&q), waiting(&q)), ("a", vec![]));
}

#[test]
fn replay_revives_without_duplicating() {
    let mut q = queue(&["a"]);
    assert_eq!(q.replay().unwrap().track.title, "a");
    q.advance(Ending::Natural);
    assert_eq!(q.replay().unwrap().track.title, "a");
    assert!(waiting(&q).is_empty());
    assert_eq!(q.history().count(), 0);
}

#[test]
fn steer_positions() {
    let mut q = queue(&["a", "b"]);
    assert!(q.steer(new("now", 2), SteerPosition::Now, 100).unwrap());
    assert_eq!((current(&q), waiting(&q)), ("now", vec!["a", "b"]));
    assert!(!q.steer(new("next", 2), SteerPosition::Next, 100).unwrap());
    q.steer(new("third", 2), SteerPosition::Index(3), 100)
        .unwrap();
    assert_eq!(waiting(&q), ["next", "a", "third", "b"]);
    assert!(q.steer(new("x", 2), SteerPosition::Index(9), 100).is_err());
    assert_eq!(
        q.steer(new("x", 2), SteerPosition::Now, 4).unwrap_err(),
        QueueError::Full(4)
    );
    assert_eq!(current(&q), "now", "failed steer keeps the old state");
}

#[test]
fn removal_is_atomic_and_stable() {
    let mut q = queue(&["cur", "a", "b", "c"]);
    assert!(q.remove(&[1, 9]).is_err());
    assert_eq!(waiting(&q).len(), 3);
    let revision = q.revision();
    let removed = q.remove(&[3, 1, 3]).unwrap();
    assert_eq!(removed.len(), 2);
    assert_eq!(waiting(&q), ["b"]);
    assert_eq!(q.check_revision(revision), Err(QueueError::Stale));
}

#[test]
fn move_swap_clear_stop() {
    let mut q = queue(&["cur", "a", "b", "c"]);
    q.move_entry(1, 3).unwrap();
    assert_eq!(waiting(&q), ["b", "c", "a"]);
    q.swap(1, 3).unwrap();
    assert_eq!(waiting(&q), ["a", "c", "b"]);
    q.loop_mode = LoopMode::Queue;
    q.stop();
    assert!(q.is_empty());
    assert_eq!(q.loop_mode, LoopMode::Off);
}

#[test]
fn capacity_and_autoplay_precedence() {
    let mut q = Queue::default();
    assert_eq!(
        q.push(vec![new("a", 1), new("b", 1)], 1).unwrap_err(),
        QueueError::Full(1)
    );
    let mut auto = new("auto", 0);
    auto.autoplay = true;
    q.push(vec![auto], 1).unwrap();
    q.push(vec![new("user", 1)], 1).unwrap();
    assert_eq!(waiting(&q), ["user"]);
}

#[test]
fn shuffle_keeps_entries_and_reaches_every_order() {
    let mut rng = StdRng::seed_from_u64(7);
    let mut seen = std::collections::HashSet::new();
    for _ in 0..200 {
        let mut q = queue(&["cur", "a", "b", "c"]);
        q.shuffle(&mut rng);
        assert_eq!(current(&q), "cur");
        seen.insert(waiting(&q).join(""));
    }
    assert_eq!(seen.len(), 6);
}

#[test]
fn deduplicate_never_touches_current() {
    let mut q = queue(&["a", "b", "a", "b", "c"]);
    let removed = q.deduplicate(|x, y| x.title == y.title);
    assert_eq!(removed, 2);
    assert_eq!((current(&q), waiting(&q)), ("a", vec!["b", "c"]));
}

#[test]
fn entry_ownership_survives_mutation_and_looping() {
    let mut q = Queue::default();
    q.push(vec![new("a", 1)], 10).unwrap();
    q.push(vec![new("b", 2)], 10).unwrap();
    q.start();
    q.loop_mode = LoopMode::Queue;
    let owner = |q: &Queue| q.current().map(|e| e.owner);
    q.advance(Ending::Natural);
    assert_eq!(owner(&q), Some(2));
    q.advance(Ending::Natural);
    assert_eq!(owner(&q), Some(1));
    assert_ne!(
        q.current().map(|e| e.order),
        q.waiting().next().map(|e| e.order)
    );
}

#[test]
fn a_large_queue_gives_its_memory_back_when_cleared_or_stopped() {
    for clear in [true, false] {
        let mut q = Queue::default();
        q.push((0..1000).map(|n| new(&n.to_string(), 1)).collect(), 1000)
            .unwrap();
        q.start();
        if clear {
            q.clear();
        } else {
            q.stop();
        }
        assert!(q.waiting.capacity() <= 128, "{}", q.waiting.capacity());
    }
}

#[test]
fn entries_of_different_sessions_never_share_an_id() {
    // A control left over from a session that ended names its entries.
    let (old, new) = (queue(&["a", "b"]), queue(&["c", "d"]));
    let ids = |q: &Queue| q.waiting().map(|e| e.id).collect::<Vec<_>>();
    assert!(ids(&old).iter().all(|id| !ids(&new).contains(id)));
}
