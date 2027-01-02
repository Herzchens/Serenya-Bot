use resonare::MatchMode;

use super::*;

const ALICE: UserId = 10;
const BOB: UserId = 11;
const CAROL: UserId = 12;

fn actor(user: UserId) -> Actor {
    Actor {
        user,
        in_channel: true,
        ..Actor::default()
    }
}

fn entry(title: &str, owner: UserId) -> NewEntry {
    let mut track = TrackInfo::new(ProviderId::YouTube, title, "https://example.com/", title);
    track.duration = Some(Duration::from_secs(200));
    NewEntry::by(owner, track, MatchMode::Exact)
}

/// What autoplay found by `seed`.
fn suggested(title: &str, seed: &str) -> Suggestion {
    let mut entry = entry(title, ALICE);
    entry.autoplay = true;
    Suggestion {
        entry,
        seed: (ProviderId::YouTube, seed.into()),
    }
}

/// The last request for a suggestion.
fn wanted(effects: &[Effect]) -> Option<(Taste, u64)> {
    effects.iter().rev().find_map(|e| match e {
        Effect::Autoplay { from, token, .. } => Some((Taste::clone(from), *token)),
        _ => None,
    })
}

fn titles(tracks: &[TrackInfo]) -> Vec<&str> {
    tracks.iter().map(|t| t.title.as_str()).collect()
}

fn session(users: &[UserId]) -> SessionState {
    let mut s = SessionState::new(SessionSettings::default());
    s.on_connected(1);
    s.on_presence(Presence(users.iter().copied().collect()), Duration::ZERO);
    s.take_effects();
    s
}

fn playing(users: &[UserId], titles: &[(&str, UserId)]) -> SessionState {
    let mut s = session(users);
    for (title, owner) in titles {
        s.play(actor(*owner), vec![entry(title, *owner)]).unwrap();
    }
    let g = s.generation();
    s.on_started(g, true);
    s.take_effects();
    s
}

fn starts(effects: &[Effect]) -> Vec<(&str, Duration)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Start(r) => Some((r.entry.track.title.as_str(), r.position)),
            _ => None,
        })
        .collect()
}

fn armed(effects: &[Effect], wanted: TimerKind) -> Option<(Duration, u64)> {
    effects.iter().find_map(|e| match e {
        Effect::Arm { kind, after, token } if *kind == wanted => Some((*after, *token)),
        _ => None,
    })
}

fn current(s: &SessionState) -> &str {
    s.queue.current().map_or("-", |e| e.track.title.as_str())
}

#[test]
fn play_starts_when_idle_and_appends_otherwise() {
    let mut s = session(&[ALICE]);
    assert!(s.play(actor(ALICE), vec![entry("a", ALICE)]).unwrap());
    assert_eq!(starts(&s.take_effects()), [("a", Duration::ZERO)]);
    assert_eq!(s.status(), Status::Loading);
    assert!(!s.play(actor(ALICE), vec![entry("b", ALICE)]).unwrap());
    assert!(starts(&s.take_effects()).is_empty());
    assert_eq!(s.session_owner, Some(ALICE));
}

#[test]
fn stale_events_are_ignored() {
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE), ("c", ALICE)]);
    let old = s.generation();
    s.skip(actor(ALICE), 1, false).unwrap();
    s.on_finished(old);
    s.on_failed(old, FailureKind::Delivery, None, Duration::ZERO, "x");
    assert_eq!(current(&s), "b");
    s.on_finished(s.generation());
    assert_eq!(current(&s), "c");
}

#[test]
fn empty_channel_holds_then_expires() {
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE)]);
    s.on_presence(Presence::default(), Duration::from_secs(42));
    let effects = s.take_effects();
    assert!(effects.iter().any(|e| matches!(e, Effect::StopAudio)));
    let (after, token) = armed(&effects, TimerKind::EmptyChannel).unwrap();
    assert_eq!(after, Duration::from_secs(10_800));
    assert_eq!(s.status(), Status::Held);
    assert_eq!(s.queue.len(), 1);

    // Returning cancels the expiry but stays paused until a manual resume.
    s.on_presence(Presence([ALICE].into()), Duration::ZERO);
    assert!(starts(&s.take_effects()).is_empty());
    s.on_timer(TimerKind::EmptyChannel, token);
    assert_eq!(current(&s), "a");
    s.resume(actor(ALICE)).unwrap();
    assert_eq!(starts(&s.take_effects()), [("a", Duration::from_secs(42))]);

    // A new empty interval starts a fresh timer; expiry clears and leaves.
    let g = s.generation();
    s.on_started(g, true);
    s.on_presence(Presence::default(), Duration::from_secs(50));
    let (_, fresh) = armed(&s.take_effects(), TimerKind::EmptyChannel).unwrap();
    assert_ne!(fresh, token);
    s.on_timer(TimerKind::EmptyChannel, fresh);
    let effects = s.take_effects();
    assert!(effects.iter().any(|e| matches!(e, Effect::Disconnect)));
    assert!(s.queue.is_empty() && s.channel.is_none());
}

#[test]
fn expiry_with_247_stays_connected() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.set_247(true);
    s.on_presence(Presence::default(), Duration::ZERO);
    let (_, token) = armed(&s.take_effects(), TimerKind::EmptyChannel).unwrap();
    s.on_timer(TimerKind::EmptyChannel, token);
    let effects = s.take_effects();
    assert!(!effects.iter().any(|e| matches!(e, Effect::Disconnect)));
    assert!(s.queue.is_empty() && s.channel == Some(1));
}

#[test]
fn idle_timer_disconnects_unless_replaced_by_new_playback() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.on_finished(s.generation());
    let (_, token) = armed(&s.take_effects(), TimerKind::Idle).unwrap();
    s.play(actor(ALICE), vec![entry("b", ALICE)]).unwrap();
    s.take_effects();
    s.on_timer(TimerKind::Idle, token);
    assert!(s.take_effects().is_empty());
    s.on_finished(s.generation());
    let (_, token) = armed(&s.take_effects(), TimerKind::Idle).unwrap();
    s.on_timer(TimerKind::Idle, token);
    assert!(
        s.take_effects()
            .iter()
            .any(|e| matches!(e, Effect::Disconnect))
    );
}

#[test]
fn voting_counts_eligible_listeners_once() {
    let mut s = playing(&[ALICE, BOB, CAROL], &[("a", ALICE), ("b", ALICE)]);
    assert_eq!(
        s.skip(actor(BOB), 1, false),
        Ok(SkipOutcome::Voted { have: 1, need: 2 })
    );
    assert_eq!(
        s.skip(actor(BOB), 1, false),
        Err(SessionError::AlreadyVoted)
    );
    assert_eq!(
        s.skip(actor(BOB), 1, true),
        Err(SessionError::Denied(Denied::NotTrackController))
    );
    assert_eq!(s.skip(actor(CAROL), 1, false), Ok(SkipOutcome::Skipped(1)));
    assert_eq!(current(&s), "b");
    // Votes were reset by the track change.
    assert_eq!(
        s.skip(actor(BOB), 1, false),
        Ok(SkipOutcome::Voted { have: 1, need: 2 })
    );
}

#[test]
fn one_of_two_listeners_does_not_skip_what_the_other_asked_for() {
    let mut s = playing(&[ALICE, BOB], &[("a", ALICE), ("b", ALICE)]);
    let vote = Ok(SkipOutcome::Voted { have: 1, need: 2 });
    assert_eq!(s.skip(actor(BOB), 1, false), vote);
    assert_eq!(current(&s), "a");
    assert_eq!(s.skip(actor(ALICE), 1, false), Ok(SkipOutcome::Skipped(1)));
    assert_eq!(s.skip(actor(BOB), 1, false), vote);
}

#[test]
fn any_listener_controls_what_autoplay_found_but_not_what_it_leads_back_to() {
    let mut s = playing(&[ALICE, BOB, CAROL], &[("a", ALICE)]);
    let mut found = entry("found", ALICE);
    found.autoplay = true;
    s.play(actor(ALICE), vec![found]).unwrap();
    s.skip(actor(ALICE), 1, false).unwrap();
    assert_eq!(current(&s), "found");
    s.on_started(s.generation(), true);
    s.seek(actor(BOB), Duration::from_secs(10)).unwrap();
    s.previous(actor(BOB), 1).unwrap();
    assert_eq!(current(&s), "a");
    s.on_started(s.generation(), true);
    assert!(s.seek(actor(BOB), Duration::from_secs(10)).is_err());
    let vote = Ok(SkipOutcome::Voted { have: 1, need: 2 });
    assert_eq!(s.skip(actor(BOB), 1, false), vote);
    s.skip(actor(ALICE), 1, false).unwrap();
    assert_eq!(current(&s), "found");
    assert_eq!(s.skip(actor(BOB), 1, false), Ok(SkipOutcome::Skipped(1)));
}

#[test]
fn departures_can_satisfy_a_vote_and_remove_voters() {
    let mut s = playing(&[ALICE, BOB, CAROL, 13, 14], &[("a", ALICE), ("b", ALICE)]);
    s.skip(actor(BOB), 1, false).unwrap();
    s.skip(actor(CAROL), 1, false).unwrap();
    s.on_presence(Presence([ALICE, BOB, 13].into()), Duration::ZERO);
    assert_eq!(current(&s), "a", "the departed vote does not count");
    s.skip(actor(13), 1, false).unwrap();
    assert_eq!(current(&s), "b");
}

#[test]
fn seek_past_end_advances_exactly_once_with_skip_rights() {
    let mut s = playing(&[ALICE, BOB], &[("a", ALICE), ("b", ALICE), ("c", ALICE)]);
    s.set_loop(actor(ALICE), LoopMode::Track).unwrap();
    assert!(s.seek(actor(BOB), Duration::from_secs(500)).is_err());
    s.pause(actor(ALICE)).unwrap();
    s.take_effects();
    s.seek(actor(ALICE), Duration::from_secs(10)).unwrap();
    assert_eq!(s.status(), Status::Paused, "seeking does not resume");
    s.seek(actor(ALICE), Duration::from_secs(200)).unwrap();
    assert_eq!(current(&s), "b");
    assert_eq!(
        starts(&s.take_effects()).last(),
        Some(&("b", Duration::ZERO))
    );
}

#[test]
fn delivery_failures_retry_then_switch_source_then_give_up() {
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE)]);
    let youtube = Some(ProviderId::YouTube);
    let at = Duration::from_secs(30);
    s.on_failed(s.generation(), FailureKind::Delivery, youtube, at, "403");
    let effects = s.take_effects();
    let Some(Effect::Start(first)) = effects.iter().find(|e| matches!(e, Effect::Start(_))) else {
        panic!("{effects:?}");
    };
    assert!(first.refresh && first.exclude.is_empty());
    assert_eq!(first.position, at);
    s.on_failed(s.generation(), FailureKind::Delivery, youtube, at, "403");
    let effects = s.take_effects();
    let Some(Effect::Start(second)) = effects.iter().find(|e| matches!(e, Effect::Start(_))) else {
        panic!("{effects:?}");
    };
    assert_eq!(second.exclude, [ProviderId::YouTube]);
    s.on_failed(s.generation(), FailureKind::Delivery, youtube, at, "403");
    assert_eq!(current(&s), "b");
    let effects = s.take_effects();
    assert!(effects.iter().any(|e| matches!(e, Effect::Notice(_))));
    // The next entry starts clean.
    let Some(Effect::Start(next)) = effects.iter().find(|e| matches!(e, Effect::Start(_))) else {
        panic!("{effects:?}");
    };
    assert!(next.exclude.is_empty() && !next.refresh);
}

#[test]
fn an_address_may_outlive_its_time_as_often_as_it_likes() {
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE)]);
    let youtube = Some(ProviderId::YouTube);
    for second in 1..10 {
        let at = Duration::from_secs(second);
        s.on_failed(s.generation(), FailureKind::Expired, youtube, at, "x");
        let effects = s.take_effects();
        let Some(Effect::Start(again)) = effects.iter().find(|e| matches!(e, Effect::Start(_)))
        else {
            panic!("{effects:?}");
        };
        assert!(again.refresh && again.exclude.is_empty());
        assert_eq!(again.position, at);
        s.on_started(s.generation(), true);
    }
    // A seek that met the end of one keeps its target.
    let target = Duration::from_secs(90);
    s.seek(actor(ALICE), target).unwrap();
    s.on_failed(
        s.generation(),
        FailureKind::Expired,
        youtube,
        Duration::ZERO,
        "x",
    );
    assert_eq!(starts(&s.take_effects()).last(), Some(&("a", target)));
    s.on_started(s.generation(), true);
    // Addresses that are never good do not go round for ever.
    s.on_failed(
        s.generation(),
        FailureKind::Expired,
        youtube,
        Duration::ZERO,
        "x",
    );
    for _ in 0..3 {
        assert_eq!(current(&s), "a");
        s.on_failed(
            s.generation(),
            FailureKind::Expired,
            youtube,
            Duration::ZERO,
            "x",
        );
    }
    assert_eq!(current(&s), "b");
}

#[test]
fn only_the_failing_song_is_skipped_however_many_fail_in_a_row() {
    let songs = ["a", "b", "c", "d", "e", "f", "g", "h"].map(|id| (id, ALICE));
    let mut s = playing(&[ALICE], &songs);
    for next in ["b", "c", "d", "e", "f", "g"] {
        for _ in 0..3 {
            s.on_failed(
                s.generation(),
                FailureKind::Source,
                None,
                Duration::ZERO,
                "x",
            );
        }
        assert_eq!(current(&s), next);
    }
    assert_eq!(s.queue.len(), 1, "the untried song is still queued");
}

#[test]
fn a_looping_queue_of_broken_songs_drains_instead_of_spinning() {
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE)]);
    s.set_loop(actor(ALICE), LoopMode::Queue).unwrap();
    for _ in 0..6 {
        s.on_failed(
            s.generation(),
            FailureKind::Source,
            None,
            Duration::ZERO,
            "x",
        );
    }
    assert!(s.queue.current().is_none() && s.queue.is_empty());
}

#[test]
fn server_mute_pauses_and_needs_manual_resume() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.on_server_mute(true);
    assert_eq!(s.status(), Status::Paused);
    assert_eq!(s.resume(actor(ALICE)), Err(SessionError::ServerMuted));
    s.on_server_mute(false);
    assert_eq!(s.status(), Status::Paused);
    s.resume(actor(ALICE)).unwrap();
}

#[test]
fn removal_by_staff_or_kick_clears_but_network_loss_does_not() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.set_247(true);
    s.on_disconnected(Departure::Lost);
    assert_eq!(current(&s), "a");
    s.on_disconnected(Departure::Removed);
    assert!(s.queue.is_empty() && s.channel.is_none());
}

#[test]
fn jump_requires_rights_over_every_passed_entry() {
    let mut s = playing(&[ALICE, BOB], &[("a", BOB), ("b", ALICE), ("c", BOB)]);
    assert!(s.jump(actor(BOB), 2).is_err());
    // Alice created the session and still may not discard Bob's tracks...
    assert!(s.jump(actor(BOB), 1).is_err(), "b belongs to Alice");
    s.on_presence(Presence([BOB].into()), Duration::ZERO);
    // ...but the sole listener manages the session.
    s.jump(actor(BOB), 2).unwrap();
    assert_eq!(current(&s), "c");
}

#[test]
fn autoplay_only_when_empty_and_enabled() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.set_autoplay(actor(ALICE), true).unwrap();
    s.on_finished(s.generation());
    let token = s
        .take_effects()
        .iter()
        .find_map(|e| match e {
            Effect::Autoplay { token, .. } => Some(*token),
            _ => None,
        })
        .unwrap();
    let auto = suggested("related", "a");
    s.on_autoplay(token, Some(auto.clone()));
    assert_eq!(current(&s), "related");
    // A user addition made meanwhile invalidates the pending suggestion.
    s.on_finished(s.generation());
    s.take_effects();
    s.play(actor(ALICE), vec![entry("mine", ALICE)]).unwrap();
    s.on_autoplay(token + 1, Some(auto));
    assert_eq!((current(&s), s.queue.len()), ("mine", 0));
}

/// The token of the suggestion asked for.
fn asked(effects: &[Effect]) -> Option<u64> {
    effects.iter().find_map(|e| match e {
        Effect::Autoplay { token, .. } => Some(*token),
        _ => None,
    })
}

/// It was only noted, and somebody had to add a song by hand.
#[test]
fn autoplay_switched_on_after_the_queue_ended_goes_on_from_there() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.on_finished(s.generation());
    assert_eq!(asked(&s.take_effects()), None, "it is off");
    s.set_autoplay(actor(ALICE), true).unwrap();
    let (taste, token) = wanted(&s.take_effects()).expect("a song is asked for");
    assert_eq!(taste.last.title, "a");
    s.on_autoplay(token, Some(suggested("related", "a")));
    assert_eq!(current(&s), "related");

    // Somebody who ended the music does not want it back.
    s.stop(actor(ALICE)).unwrap();
    s.set_autoplay(actor(ALICE), false).unwrap();
    s.take_effects();
    s.set_autoplay(actor(ALICE), true).unwrap();
    assert_eq!(asked(&s.take_effects()), None);
}

#[test]
fn autoplay_has_its_song_before_the_last_one_ends() {
    let mut s = session(&[ALICE]);
    s.autoplay = true;
    s.play(actor(ALICE), vec![entry("a", ALICE)]).unwrap();
    assert_eq!(asked(&s.take_effects()), None, "nothing plays yet");
    s.on_started(s.generation(), true);
    let token = asked(&s.take_effects()).unwrap();
    // Without one there is still time to ask again.
    s.on_autoplay(token, None);
    assert!(notices(&s.take_effects()).is_empty());

    let auto = suggested("related", "a");
    s.on_autoplay(token, Some(auto.clone()));
    assert_eq!((current(&s), s.queue.len()), ("a", 1));
    s.take_effects();
    // One that is not wanted is not suggested again.
    s.remove(actor(ALICE), &[1]).unwrap();
    let effects = s.take_effects();
    let (taste, token) = wanted(&effects).unwrap();
    assert!(titles(&taste.heard).contains(&"related"));
    s.on_autoplay(token, Some(auto));
    // It goes first when autoplay does, and gives way to any other song.
    s.set_autoplay(actor(ALICE), false).unwrap();
    assert_eq!(s.queue.len(), 0);
    s.on_finished(s.generation());
    assert_eq!(asked(&s.take_effects()), None);
}

/// Regression: one suggestion that could not be played ended autoplay.
#[test]
fn autoplay_goes_on_after_a_song_that_does_not_play() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.set_autoplay(actor(ALICE), true).unwrap();
    s.on_finished(s.generation());
    let mut tried = Vec::new();
    for name in ["x", "y", "z"] {
        let (taste, token) = wanted(&s.take_effects()).expect("autoplay gave up");
        assert_eq!(taste.last.title, "a", "what played, not what did not");
        for old in &tried {
            assert!(titles(&taste.heard).contains(old), "{old} again");
        }
        s.on_autoplay(token, Some(suggested(name, "a")));
        assert_eq!(current(&s), name);
        s.take_effects();
        s.on_failed(
            s.generation(),
            FailureKind::Unmatched,
            None,
            Duration::ZERO,
            "none",
        );
        tried.push(name);
    }
    // It does not go on for ever when nothing plays.
    assert_eq!(asked(&s.take_effects()), None);
}

#[test]
fn autoplay_goes_by_the_newest_songs_anybody_added() {
    let songs = [("a1", ALICE), ("b1", BOB), ("a2", ALICE), ("b2", BOB)];
    let mut s = playing(&[ALICE, BOB], &songs);
    s.autoplay = true;
    for _ in songs {
        s.on_started(s.generation(), true);
        s.on_finished(s.generation());
    }
    for (turn, name) in ["x", "y", "z"].into_iter().enumerate() {
        let (taste, token) = wanted(&s.take_effects()).unwrap();
        assert_eq!((taste.owner, taste.turn), (Some(ALICE), turn));
        // What autoplay found is not taken for a wish.
        assert_eq!(titles(&taste.own), ["b2", "a2", "b1", "a1"]);
        s.on_autoplay(token, Some(suggested(name, "b2")));
        s.take_effects();
        s.on_started(s.generation(), true);
        s.on_finished(s.generation());
    }
}

#[test]
fn a_song_whose_followers_are_skipped_leads_no_more() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.autoplay = true;
    s.on_finished(s.generation());
    let (_, mut token) = wanted(&s.take_effects()).unwrap();
    let mut skipped_after = |played: Duration, name: &str| {
        s.on_autoplay(token, Some(suggested(name, "a")));
        s.on_started(s.generation(), true);
        s.begun = Instant::now().checked_sub(played);
        s.skip(actor(ALICE), 1, false).unwrap();
        let (taste, next) = wanted(&s.take_effects()).unwrap();
        token = next;
        taste.own.len()
    };
    // Heard for a while and then skipped says nothing against it.
    assert_eq!(skipped_after(Duration::from_secs(90), "w"), 1);
    assert_eq!(skipped_after(Duration::from_secs(90), "x"), 1);
    assert_eq!(skipped_after(Duration::from_secs(5), "y"), 1);
    assert_eq!(skipped_after(Duration::from_secs(5), "z"), 0);
}

#[test]
fn the_first_to_add_a_song_after_the_owner_left_owns_the_session() {
    let present = |s: &mut SessionState, users: &[UserId]| {
        s.on_presence(Presence(users.iter().copied().collect()), Duration::ZERO);
    };
    let mut s = playing(&[ALICE, BOB, CAROL], &[("a", ALICE)]);
    s.play(actor(BOB), vec![entry("b", BOB)]).unwrap();
    assert_eq!(s.session_owner, Some(ALICE), "still here");
    // Nobody takes over by staying, and who comes back in time stays the owner.
    present(&mut s, &[BOB, CAROL]);
    assert_eq!(s.session_owner, Some(ALICE));
    present(&mut s, &[ALICE, BOB, CAROL]);
    s.play(actor(CAROL), vec![entry("c", CAROL)]).unwrap();
    assert_eq!(s.session_owner, Some(ALICE));

    present(&mut s, &[BOB, CAROL]);
    s.play(actor(CAROL), vec![entry("d", CAROL)]).unwrap();
    assert_eq!(s.session_owner, Some(CAROL));
    present(&mut s, &[ALICE, BOB, CAROL]);
    s.play(actor(ALICE), vec![entry("e", ALICE)]).unwrap();
    assert_eq!(s.session_owner, Some(CAROL), "it does not go back");
}

#[test]
fn a_loop_repeats_no_suggestion() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.set_autoplay(actor(ALICE), true).unwrap();
    let token = asked(&s.take_effects()).unwrap();
    let auto = suggested("related", "a");
    s.on_autoplay(token, Some(auto));
    s.set_loop(actor(ALICE), LoopMode::Queue).unwrap();
    assert_eq!(s.queue.len(), 0);
    assert_eq!(asked(&s.take_effects()), None);
}

#[test]
fn what_plays_next_is_looked_at_once_for_each_change() {
    let ahead = |s: &mut SessionState| {
        let effects = s.take_effects();
        let looks = effects.iter().filter(|e| matches!(e, Effect::LookAhead(_)));
        looks.count()
    };
    let mut s = session(&[ALICE]);
    s.play(actor(ALICE), vec![entry("a", ALICE)]).unwrap();
    assert_eq!(ahead(&mut s), 0, "nothing plays yet");
    s.on_started(s.generation(), true);
    assert_eq!(ahead(&mut s), 0, "nothing follows");
    let more = ["b", "c", "d"].map(|title| entry(title, ALICE));
    s.play(actor(ALICE), more.into()).unwrap();
    assert_eq!(ahead(&mut s), 1);
    s.play(actor(ALICE), vec![entry("e", ALICE)]).unwrap();
    assert_eq!(ahead(&mut s), 0, "the next one is the same");
    s.move_entry(actor(ALICE), 2, 1).unwrap();
    assert_eq!(ahead(&mut s), 1);
    let next = s.following(s.generation(), 2);
    let next: Vec<&str> = next.iter().map(|e| e.track.title.as_str()).collect();
    assert_eq!(next, ["c", "b"]);
}

#[test]
fn a_song_that_is_nowhere_is_not_asked_for_again() {
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE)]);
    s.on_failed(
        s.generation(),
        FailureKind::Unmatched,
        Some(ProviderId::Spotify),
        Duration::ZERO,
        "none",
    );
    assert_eq!(starts(&s.take_effects()), [("b", Duration::ZERO)]);
}

#[test]
fn sleep_stops_and_cancel_invalidates() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.set_sleep(actor(ALICE), Some(Duration::from_secs(60)))
        .unwrap();
    let (_, token) = armed(&s.take_effects(), TimerKind::Sleep).unwrap();
    assert!(s.set_sleep(actor(ALICE), None).unwrap());
    s.on_timer(TimerKind::Sleep, token);
    assert_eq!(current(&s), "a");
    s.set_sleep(actor(ALICE), Some(Duration::from_secs(60)))
        .unwrap();
    let (_, token) = armed(&s.take_effects(), TimerKind::Sleep).unwrap();
    s.on_timer(TimerKind::Sleep, token);
    assert!(s.queue.is_empty() && s.channel == Some(1));
}

#[test]
fn history_is_recorded_once_for_user_tracks_that_start() {
    let mut s = session(&[ALICE]);
    s.play(actor(ALICE), vec![entry("a", ALICE)]).unwrap();
    s.take_effects();
    s.on_started(s.generation(), true);
    assert!(
        s.take_effects()
            .iter()
            .any(|e| matches!(e, Effect::Played(_)))
    );
}

#[test]
fn filter_changes_only_touch_the_owner_of_the_current_track() {
    let mut s = playing(&[ALICE, BOB], &[("a", ALICE)]);
    assert!(!s.filters_changed(BOB));
    assert!(s.filters_changed(ALICE));
}

#[test]
fn a_rebuilt_voice_connection_resumes_where_it_was() {
    let mut s = playing(&[ALICE], &[("one", ALICE)]);
    s.reconnected(Duration::from_secs(42));
    let restarted = s.take_effects().into_iter().find_map(|e| match e {
        Effect::Start(request) => Some(request.position),
        _ => None,
    });
    assert_eq!(restarted, Some(Duration::from_secs(42)));

    let mut idle = session(&[ALICE]);
    idle.reconnected(Duration::ZERO);
    assert!(idle.take_effects().is_empty());
}

#[test]
fn crossing_over_follows_only_the_queue_as_it_stands() {
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE), ("c", ALICE)]);
    let g = s.generation();
    let b = s.upcoming(g).unwrap().id;

    // Paused audio is not blended.
    s.pause(actor(ALICE)).unwrap();
    assert!(s.upcoming(g).is_none());
    assert!(s.cross_over(g, b).is_none());
    s.resume(actor(ALICE)).unwrap();

    // The next entry changed after it was prepared.
    s.swap(actor(ALICE), 1, 2).unwrap();
    assert!(s.cross_over(g, b).is_none());
    assert_eq!(current(&s), "a");
    s.swap(actor(ALICE), 1, 2).unwrap();
    s.take_effects();

    let request = s.cross_over(g, b).unwrap();
    assert_eq!(request.entry.track.title, "b");
    assert_eq!(current(&s), "b");
    assert!(starts(&s.take_effects()).is_empty(), "the caller blends");
    // The old track's end arrives later and changes nothing.
    s.on_finished(g);
    assert_eq!(current(&s), "b");
}

fn notices(effects: &[Effect]) -> Vec<&str> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Notice(card) => Some(card.body.as_str()),
            _ => None,
        })
        .collect()
}

fn told(s: &mut SessionState, key: &str) {
    let idle = SessionSettings::default().idle_timeout;
    let duration = crate::domain::input::format_time(idle);
    let expected = crate::language::text(key, &[("duration", duration)]);
    let effects = s.take_effects();
    assert!(
        notices(&effects).contains(&expected.as_str()),
        "{key}: {:?}",
        notices(&effects)
    );
}

#[test]
fn the_end_of_the_queue_is_announced_however_it_is_reached() {
    // The last song ends.
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.on_finished(s.generation());
    told(&mut s, "notice.queue_ended");
    // The last song cannot be played.
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    for _ in 0..ATTEMPTS_PER_ENTRY {
        let g = s.generation();
        s.on_failed(g, FailureKind::Source, None, Duration::ZERO, "x");
    }
    told(&mut s, "notice.queue_ended");
    // Not between two songs.
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE)]);
    s.on_finished(s.generation());
    assert!(notices(&s.take_effects()).is_empty());
}

#[test]
fn what_the_bot_does_on_its_own_is_announced() {
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.on_presence(Presence::default(), Duration::ZERO);
    let effects = s.take_effects();
    let (_, token) = armed(&effects, TimerKind::EmptyChannel).unwrap();
    let paused = crate::language::text("notice.room_empty", &[]);
    assert_eq!(notices(&effects), [paused.as_str()]);
    s.on_timer(TimerKind::EmptyChannel, token);
    told(&mut s, "notice.left_empty");

    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.on_finished(s.generation());
    let (_, token) = armed(&s.take_effects(), TimerKind::Idle).unwrap();
    s.on_timer(TimerKind::Idle, token);
    told(&mut s, "notice.left_idle");

    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.on_disconnected(Departure::Removed);
    told(&mut s, "notice.removed");
    // Leaving on command is answered by the command.
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.leave(actor(ALICE)).unwrap();
    assert!(notices(&s.take_effects()).is_empty());
}

#[test]
fn a_lost_voice_connection_is_repaired_and_reported_only_when_that_fails() {
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE)]);
    let start = Instant::now();
    assert!(s.on_voice_lost());
    assert!(!s.on_voice_lost(), "two repairs at once");
    let mut now = start;
    let mut waits = 0;
    while let Some(wait) = s.next_repair(now) {
        assert!(notices(&s.take_effects()).is_empty());
        now += wait;
        waits += 1;
    }
    assert_eq!(waits, 4);
    told(&mut s, "notice.voice_lost");
    assert_eq!(current(&s), "a");

    // One that breaks at once after each repair does not go on for ever.
    s.on_connected(10);
    assert!(s.on_voice_lost());
    assert_eq!(s.next_repair(now), None);
    // Later it is a new loss, and a repair that worked says nothing.
    let later = now + Duration::from_secs(600);
    s.take_effects();
    assert!(s.on_voice_lost());
    assert!(s.next_repair(later).is_some());
    s.reconnected(Duration::ZERO);
    assert_eq!(s.next_repair(later), None);
    assert!(notices(&s.take_effects()).is_empty());

    // Nothing is left to repair once the bot has been told to leave.
    assert!(s.on_voice_lost());
    s.on_disconnected(Departure::Left);
    assert_eq!(s.next_repair(later), None);
    assert!(!s.on_voice_lost());
}

#[test]
fn music_queued_while_muted_waits_and_says_why() {
    let mut s = session(&[ALICE]);
    s.on_server_mute(true);
    s.play(actor(ALICE), vec![entry("a", ALICE)]).unwrap();
    told(&mut s, "notice.muted");
    // The session agrees with the audio, so unmuting leaves `resume` usable.
    s.on_server_mute(false);
    s.resume(actor(ALICE)).unwrap();
}

#[test]
fn a_seek_is_shown_at_its_target_until_the_audio_gets_there() {
    let mut s = session(&[ALICE]);
    s.play(actor(ALICE), vec![entry("a", ALICE)]).unwrap();
    let generation = s
        .take_effects()
        .iter()
        .find_map(|e| match e {
            Effect::Start(request) => Some(request.generation),
            _ => None,
        })
        .unwrap();
    s.on_started(generation, true);
    let target = Duration::from_secs(30);
    s.seek(actor(ALICE), target).unwrap();
    assert_eq!(s.seeking(), Some(target));
    s.on_sought(generation + 1);
    assert_eq!(s.seeking(), Some(target), "an older seek says nothing");
    s.on_sought(generation);
    assert_eq!(s.seeking(), None);
}

#[test]
fn leaving_ends_the_wait_for_audio() {
    let mut s = session(&[ALICE]);
    s.play(actor(ALICE), vec![entry("a", ALICE)]).unwrap();
    let mut settled = s.when_settled();
    s.leave(actor(ALICE)).unwrap();
    assert_eq!(
        settled.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    );
}

#[test]
fn a_full_host_keeps_the_queue_for_later() {
    let mut s = session(&[ALICE]);
    s.play(actor(ALICE), vec![entry("a", ALICE), entry("b", ALICE)])
        .unwrap();
    let mut settled = s.when_settled();
    s.take_effects();
    s.on_failed(
        s.generation(),
        FailureKind::Host,
        None,
        Duration::ZERO,
        "full",
    );
    assert_eq!(settled.try_recv(), Ok(false));
    assert_eq!(current(&s), "a");
    assert!(starts(&s.take_effects()).is_empty());
    s.resume(actor(ALICE)).unwrap();
    assert_eq!(starts(&s.take_effects()), [("a", Duration::ZERO)]);
}

/// It may fail before the command that asked for it gets to wait, which then
/// waited for ten minutes.
#[test]
fn nobody_waits_for_audio_that_has_failed_already() {
    let mut s = session(&[ALICE]);
    s.play(actor(ALICE), vec![entry("a", ALICE)]).unwrap();
    s.on_failed(
        s.generation(),
        FailureKind::Host,
        None,
        Duration::ZERO,
        "no voice",
    );
    assert_eq!(s.when_settled().try_recv(), Ok(false));
    // Once it is on its way again, there is something to wait for.
    s.resume(actor(ALICE)).unwrap();
    let mut settled = s.when_settled();
    assert!(settled.try_recv().is_err());
    s.on_started(s.generation(), true);
    assert_eq!(settled.try_recv(), Ok(true));
}

#[test]
fn an_empty_room_ends_the_wait_for_audio() {
    let mut s = session(&[ALICE]);
    s.play(actor(ALICE), vec![entry("a", ALICE)]).unwrap();
    let mut settled = s.when_settled();
    s.on_presence(Presence::default(), Duration::ZERO);
    assert_eq!(settled.try_recv(), Ok(false));
    assert_eq!(s.when_settled().try_recv(), Ok(false));
}

#[test]
fn nobody_waits_for_audio_after_the_session_was_left() {
    let mut s = session(&[ALICE]);
    s.play(actor(ALICE), vec![entry("a", ALICE)]).unwrap();
    s.leave(actor(ALICE)).unwrap();
    assert_eq!(
        s.when_settled().try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    );
}

#[test]
fn going_back_never_exceeds_the_queue_limit() {
    let mut s = playing(&[1], &[("a", 1), ("b", 1), ("c", 1)]);
    s.skip(actor(1), 1, true).unwrap();
    s.settings.queue_limit = 1;
    let before = s.queue.revision();
    assert_eq!(
        s.previous(actor(1), 1),
        Err(SessionError::Queue(QueueError::Full(1)))
    );
    // Refused as a whole: nothing moved and the track plays on.
    assert_eq!((current(&s), s.queue.len()), ("b", 1));
    assert_eq!(s.queue.revision(), before);
    s.settings.queue_limit = 2;
    s.previous(actor(1), 1).unwrap();
    assert_eq!((current(&s), s.queue.len()), ("a", 2));
}

#[test]
fn a_new_title_on_air_is_shown() {
    let mut s = playing(&[ALICE], &[("station", ALICE)]);
    let shown = s.fingerprint();
    s.on_title(s.generation, "Some Song".to_owned().into());
    assert!(s.fingerprint() != shown);
}

/// A Twitch channel begins with half a minute of them, and the bot said that
/// the source was too slow.
#[test]
fn an_advertisement_is_told_and_not_taken_for_a_fault() {
    let mut s = playing(&[ALICE], &[("channel", ALICE)]);
    let text = crate::language::text("notice.advert", &[]);
    let told = |s: &mut SessionState| {
        let effects = s.take_effects();
        let told = notices(&effects);
        (told.len(), told.contains(&text.as_str()))
    };
    let shown = s.fingerprint();
    s.take_effects();
    s.on_advert(s.generation + 1, true);
    assert_eq!(told(&mut s), (0, false), "another one's");
    s.on_advert(s.generation, true);
    assert!(s.has_advert() && s.fingerprint() != shown);
    assert_eq!(told(&mut s), (1, true));
    let gaps = |gaps| Sample {
        round_trip: Some(Duration::from_millis(20)),
        gaps,
        ..Sample::default()
    };
    for heartbeat in 0..5 {
        s.on_heartbeat(gaps(heartbeat * 700));
    }
    assert_eq!(told(&mut s), (0, false));
    s.on_advert(s.generation, false);
    assert!(!s.has_advert());
    assert_eq!(told(&mut s), (0, false));
}

/// Listeners heard the music break up for minutes, and the bot said nothing.
#[test]
fn a_bad_path_to_discord_is_told_while_music_plays() {
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE)]);
    let missing = Sample::default();
    let answered = Sample {
        round_trip: Some(Duration::from_millis(40)),
        ..missing
    };
    for sample in [answered, missing] {
        s.on_heartbeat(sample);
        assert!(notices(&s.take_effects()).is_empty());
    }
    s.on_heartbeat(missing);
    told(&mut s, "notice.unstable_network");
    // A pause between two bursts of losses is not their end.
    for _ in 0..8 {
        s.on_heartbeat(answered);
        assert!(notices(&s.take_effects()).is_empty());
    }
    s.on_heartbeat(answered);
    told(&mut s, "notice.calm");
    assert_eq!(current(&s), "a");
}

#[test]
fn one_message_follows_the_losses_until_it_is_too_old_to_be_seen() {
    let mut s = playing(&[ALICE], &[("a", ALICE), ("b", ALICE)]);
    let answered = Sample {
        round_trip: Some(Duration::from_millis(40)),
        ..Sample::default()
    };
    let place = |s: &mut SessionState| {
        let effects = s.take_effects();
        let places: Vec<_> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::Notice(card) => card.place.clone(),
                _ => None,
            })
            .collect();
        assert_eq!(places.len(), 1);
        places[0].clone()
    };
    s.on_loss(0.25);
    let first = place(&mut s);
    for _ in 0..10 {
        s.on_heartbeat(answered);
    }
    assert_eq!(place(&mut s), first);
    s.on_loss(0.25);
    assert_eq!(place(&mut s), first);
    for _ in 0..10 {
        s.on_heartbeat(answered);
    }
    place(&mut s);
    if let Some((_, last)) = &mut s.condition {
        *last = last.checked_sub(CONDITION_FOLLOWED).unwrap();
    }
    s.on_loss(0.25);
    assert_ne!(place(&mut s), first);
}

#[test]
fn a_part_of_a_song_lasts_as_long_as_what_plays() {
    let mut s = session(&[ALICE]);
    let mut part = entry("part", ALICE);
    part.track.duration = Some(Duration::from_secs(17));
    part.track.excerpt = true;
    s.play(actor(ALICE), vec![part, entry("next", ALICE)])
        .unwrap();
    let whole = Some(Duration::from_secs(222));
    s.on_length(s.generation(), whole);
    s.on_started(s.generation(), true);
    let lasts = |s: &SessionState| s.queue.current().and_then(|e| e.track.duration);
    assert_eq!(lasts(&s), whole);
    s.seek(actor(ALICE), Duration::from_secs(100)).unwrap();
    assert_eq!(current(&s), "part");

    // The song was gone: the sound of the video plays after all.
    let clip = Some(Duration::from_secs(17));
    s.on_length(s.generation(), clip);
    assert_eq!(lasts(&s), clip);

    // What a source says of its own recording still counts.
    s.skip(actor(ALICE), 1, false).unwrap();
    s.on_length(s.generation(), whole);
    assert_eq!(lasts(&s), Some(Duration::from_secs(200)));
}

fn station(title: &str) -> NewEntry {
    let mut entry = entry(title, ALICE);
    entry.track.url = format!("https://example.com/{title}");
    entry.track.live = true;
    entry.track.duration = None;
    entry
}

/// What was last written down to go on after a restart, if anything was.
fn written(effects: &[Effect]) -> Option<Option<&str>> {
    effects.iter().rev().find_map(|e| match e {
        Effect::Station(station) => Some(station.as_ref().map(|s| s.track.title.as_str())),
        _ => None,
    })
}

/// 24/7 mode with the station `r` on.
fn on_air() -> SessionState {
    let mut s = session(&[ALICE]);
    s.set_247(true);
    s.play(actor(ALICE), vec![station("r")]).unwrap();
    s.on_started(s.generation(), false);
    assert_eq!(written(&s.take_effects()), Some(Some("r")));
    s
}

#[test]
fn only_what_somebody_ends_is_no_longer_the_station() {
    let ends: [fn(&mut SessionState); 6] = [
        |s| s.stop(actor(ALICE)).unwrap(),
        |s| s.leave(actor(ALICE)).unwrap(),
        |s| s.set_247(false),
        |s| {
            s.skip(actor(ALICE), 1, false).unwrap();
        },
        |s| {
            s.set_sleep(actor(ALICE), Some(Duration::from_secs(1)))
                .unwrap();
            let (_, token) = armed(&s.take_effects(), TimerKind::Sleep).unwrap();
            s.on_timer(TimerKind::Sleep, token);
        },
        |s| {
            // The broadcast ends, and a song follows.
            s.play(actor(ALICE), vec![entry("song", ALICE)]).unwrap();
            s.on_finished(s.generation());
            s.on_started(s.generation(), true);
        },
    ];
    for (index, end) in ends.into_iter().enumerate() {
        let mut s = on_air();
        end(&mut s);
        assert_eq!(written(&s.take_effects()), Some(None), "{index}");
    }

    // The broadcaster stops, or cannot be reached.
    let mut s = on_air();
    s.on_finished(s.generation());
    assert_eq!(written(&s.take_effects()), None);
    let mut s = on_air();
    while s.queue.current().is_some() {
        s.on_failed(
            s.generation(),
            FailureKind::Delivery,
            None,
            Duration::ZERO,
            "x",
        );
    }
    assert_eq!(written(&s.take_effects()), None);
    // Neither does the process say goodbye to it.
    let mut s = on_air();
    s.on_shutdown();
    assert_eq!(written(&s.take_effects()), None);
}

#[test]
fn a_station_is_kept_only_in_247_mode_also_when_that_comes_later() {
    let mut s = session(&[ALICE]);
    s.play(actor(ALICE), vec![station("r")]).unwrap();
    s.on_started(s.generation(), false);
    assert_eq!(written(&s.take_effects()), None);
    s.set_247(true);
    assert_eq!(written(&s.take_effects()), Some(Some("r")));

    let mut s = playing(&[ALICE], &[("song", ALICE)]);
    s.set_247(true);
    assert_eq!(written(&s.take_effects()), None);
}

#[test]
fn a_station_goes_on_when_somebody_comes_back() {
    let come = |s: &mut SessionState| {
        s.on_presence(Presence([BOB].into()), Duration::ZERO);
        !starts(&s.take_effects()).is_empty()
    };
    let mut s = on_air();
    s.on_presence(Presence::default(), Duration::from_secs(9));
    let (_, token) = armed(&s.take_effects(), TimerKind::EmptyChannel).unwrap();
    assert!(come(&mut s));
    assert_eq!(s.status(), Status::Loading);

    // Also after the queue was cleared.
    s.on_presence(Presence::default(), Duration::ZERO);
    let (_, fresh) = armed(&s.take_effects(), TimerKind::EmptyChannel).unwrap();
    assert_ne!(token, fresh);
    s.on_timer(TimerKind::EmptyChannel, fresh);
    assert!(s.queue.is_empty());
    assert!(come(&mut s));
    assert_eq!(current(&s), "r");

    // Not one that was paused by hand, and not once it was stopped.
    s.on_started(s.generation(), false);
    s.pause(actor(BOB))
        .unwrap_or_else(|_| s.pause(actor(ALICE)).unwrap());
    s.on_presence(Presence::default(), Duration::ZERO);
    assert!(!come(&mut s));
    let mut s = on_air();
    s.stop(actor(ALICE)).unwrap();
    s.on_presence(Presence::default(), Duration::ZERO);
    assert!(!come(&mut s));
}

#[test]
fn the_station_of_the_last_run_begins_once_somebody_listens() {
    let mut s = SessionState::new(SessionSettings::default());
    s.stay_247 = true;
    let mut kept = station("r");
    // This is not written down.
    kept.track.live = false;
    s.restore_station(kept);
    s.on_connected(1);
    s.on_presence(Presence::default(), Duration::ZERO);
    assert!(starts(&s.take_effects()).is_empty());
    s.on_presence(Presence([BOB].into()), Duration::ZERO);
    assert_eq!(starts(&s.take_effects()), [("r", Duration::ZERO)]);
    assert!(s.queue.current().unwrap().track.live);
}

/// The station fails until the session has given up on it for now.
fn breaks(s: &mut SessionState) {
    while s.queue.current().is_some() {
        s.on_failed(
            s.generation(),
            FailureKind::Delivery,
            None,
            Duration::ZERO,
            "x",
        );
    }
}

#[test]
fn a_station_that_breaks_off_is_tried_until_it_is_back() {
    let mut s = on_air();
    s.autoplay = true;
    let mut last = Duration::ZERO;
    for round in 0..8 {
        if round % 2 == 0 {
            breaks(&mut s);
        } else {
            // The broadcaster hangs up.
            s.on_finished(s.generation());
        }
        let effects = s.take_effects();
        // Said once, not each time.
        let said = notices(&effects);
        assert_eq!(said.len(), usize::from(round == 0), "{said:?}");
        assert!(wanted(&effects).is_none());
        let (after, token) = armed(&effects, TimerKind::Station).unwrap();
        assert!(after >= last && after <= Duration::from_secs(300));
        last = after;
        s.on_timer(TimerKind::Station, token);
        assert_eq!(starts(&s.take_effects()), [("r", Duration::ZERO)]);
        // Good for a moment only.
        s.on_started(s.generation(), false);
        s.take_effects();
    }

    // Nobody is there to hear it: it waits for them instead.
    breaks(&mut s);
    let (_, token) = armed(&s.take_effects(), TimerKind::Station).unwrap();
    s.on_presence(Presence::default(), Duration::ZERO);
    s.on_timer(TimerKind::Station, token);
    assert!(starts(&s.take_effects()).is_empty());
    s.on_presence(Presence([ALICE].into()), Duration::ZERO);
    assert_eq!(starts(&s.take_effects()).len(), 1);

    // Not after somebody ended it.
    breaks(&mut s);
    let (_, token) = armed(&s.take_effects(), TimerKind::Station).unwrap();
    s.stop(actor(ALICE)).unwrap();
    s.on_timer(TimerKind::Station, token);
    assert!(starts(&s.take_effects()).is_empty());
}

#[test]
fn songs_that_wait_are_played_when_the_station_breaks_off() {
    let mut s = on_air();
    s.play(actor(ALICE), vec![entry("song", ALICE)]).unwrap();
    s.on_finished(s.generation());
    assert_eq!(current(&s), "song");
    assert!(armed(&s.take_effects(), TimerKind::Station).is_none());
}

/// The end was announced, and the song somebody had asked for came after it.
#[test]
fn the_end_of_the_queue_waits_for_songs_that_are_being_looked_up() {
    let ended = |s: &mut SessionState| {
        let text = crate::language::text("notice.queue_ended", &[]);
        notices(&s.take_effects()).contains(&text.as_str())
    };
    let mut s = playing(&[ALICE], &[("a", ALICE)]);
    s.on_lookup(true);
    s.on_lookup(true);
    s.on_finished(s.generation());
    assert!(!ended(&mut s));
    s.play(actor(ALICE), vec![entry("b", ALICE)]).unwrap();
    s.on_lookup(false);
    s.on_lookup(false);
    assert!(!ended(&mut s), "it goes on");

    // Nothing was found.
    s.on_lookup(true);
    s.on_finished(s.generation());
    assert!(!ended(&mut s));
    s.on_lookup(false);
    assert!(ended(&mut s));
    s.on_lookup(true);
    s.on_lookup(false);
    assert!(!ended(&mut s), "once is enough");
}
