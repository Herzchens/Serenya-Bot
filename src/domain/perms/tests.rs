use resonare::{MatchMode, ProviderId, TrackInfo};

use super::*;
use crate::domain::queue::EntryId;

const BOT_OWNER: UserId = 1;
const ADMIN: UserId = 2;
const SESSION: UserId = 3;
const TRACK: UserId = 4;
const MEMBER: UserId = 5;

fn entry(owner: UserId) -> Entry {
    Entry {
        id: EntryId(owner),
        track: TrackInfo::new(ProviderId::Direct, "x", "https://example.com/", "x"),
        owner,
        requester: owner,
        order: 1,
        order_owner: owner,
        mode: MatchMode::Exact,
        autoplay: false,
    }
}

fn everyone() -> Presence {
    Presence([BOT_OWNER, ADMIN, SESSION, TRACK, MEMBER].into())
}

fn gate(user: UserId, presence: &Presence) -> Gate<'_> {
    Gate {
        actor: Actor {
            user,
            bot_owner: user == BOT_OWNER,
            guild_admin: user == ADMIN,
            in_channel: presence.contains(user),
        },
        session_owner: Some(SESSION),
        presence,
    }
}

#[test]
fn matrix_with_everyone_present() {
    let here = everyone();
    let current = entry(TRACK);
    // user, skip, pause, seek, stop, move-active
    let rows = [
        (MEMBER, SkipRight::Vote, false, false, false, false),
        (TRACK, SkipRight::Immediate, true, true, false, false),
        (SESSION, SkipRight::Vote, true, false, true, false),
        (ADMIN, SkipRight::Immediate, true, true, true, false),
        (BOT_OWNER, SkipRight::Immediate, true, true, true, true),
    ];
    for (user, skip, pause, seek, stop, move_active) in rows {
        let g = gate(user, &here);
        assert!(g.play().is_ok(), "{user} play");
        assert_eq!(g.skip(&current).unwrap(), skip, "{user} skip");
        assert_eq!(g.control_current(&current).is_ok(), pause, "{user} pause");
        assert_eq!(g.seek(&current).is_ok(), seek, "{user} seek");
        assert_eq!(g.manage_session().is_ok(), stop, "{user} stop");
        assert_eq!(g.move_channel(true).is_ok(), move_active, "{user} move");
        assert!(g.move_channel(false).is_ok(), "{user} idle move");
    }
}

#[test]
fn absent_track_owner_unprotects_only_that_track() {
    let mut here = everyone();
    here.0.remove(&TRACK);
    let current = entry(TRACK);
    let other = entry(SESSION);
    let abandoned = entry(TRACK);
    let g = gate(MEMBER, &here);
    assert_eq!(g.skip(&current).unwrap(), SkipRight::Immediate);
    assert!(g.force_skip(&current).is_ok());
    // No rights over other people's entries or the owner's waiting entries.
    assert!(g.skip_many(&[&current, &other]).is_err());
    assert!(g.skip_many(&[&current, &abandoned]).is_err());
    assert!(g.mutate(&[&abandoned]).is_err());
    assert!(g.seek(&current).is_err());
    // Session owner is conditional: abandoned entries only.
    let s = gate(SESSION, &here);
    assert!(s.seek(&current).is_ok());
    assert!(s.mutate(&[&abandoned]).is_ok());
    assert!(s.mutate(&[&entry(MEMBER)]).is_err());
}

#[test]
fn no_bypass_through_multi_skip() {
    let here = everyone();
    let mine = entry(MEMBER);
    let theirs = entry(TRACK);
    let g = gate(MEMBER, &here);
    assert!(g.skip_many(&[&mine, &mine]).is_ok());
    assert!(g.skip_many(&[&mine, &theirs]).is_err());
    assert!(g.skip_many(&[&theirs, &mine]).is_err());
    assert!(g.insert_ahead(&[&theirs]).is_err());
    assert!(g.insert_ahead(&[&mine]).is_ok());
}

#[test]
fn outsiders_cannot_control_but_overrides_can() {
    let here = Presence([TRACK, MEMBER].into());
    let current = entry(TRACK);
    let outsider = gate(99, &here);
    assert_eq!(outsider.play(), Err(Denied::NotInChannel));
    assert_eq!(outsider.skip(&current), Err(Denied::NotInChannel));
    // A session owner who left loses control.
    assert_eq!(
        gate(SESSION, &here).manage_session(),
        Err(Denied::NotInChannel)
    );
    assert!(gate(ADMIN, &here).manage_session().is_ok());
    assert!(gate(BOT_OWNER, &here).seek(&current).is_ok());
}

#[test]
fn sole_listener_manages_the_session_but_cannot_move_it() {
    let here = Presence([MEMBER].into());
    let g = gate(MEMBER, &here);
    assert!(g.manage_session().is_ok());
    assert!(g.seek(&entry(TRACK)).is_ok());
    assert!(g.mutate(&[&entry(TRACK)]).is_ok());
    assert_eq!(g.move_channel(true), Err(Denied::OwnerOnlyMove));
    assert_eq!(g.guild_admin(), Err(Denied::AdminOnly));
}

#[test]
fn vote_threshold_matches_legacy_half_rounded_up() {
    assert_eq!(votes_required(0, 50), 1);
    assert_eq!(votes_required(1, 50), 1);
    assert_eq!(votes_required(3, 50), 2);
    assert_eq!(votes_required(4, 50), 2);
    assert_eq!(votes_required(5, 50), 3);
    assert_eq!(votes_required(4, 100), 4);
}
