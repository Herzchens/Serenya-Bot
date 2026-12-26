use serde_json::{Value, json};
use serenity::all::{ChannelId, GuildId, PartialMember, RoleId, UserId};

use super::*;

pub(in crate::gateway) const GUILD: u64 = 1 << 22;
pub(in crate::gateway) const VOICE: u64 = 50;
const TEXT: u64 = 60;
const THREAD: u64 = 70;
/// The accounts and two listeners.
const FIRST: u64 = 1_001;
const SECOND: u64 = 1_002;
pub(in crate::gateway) const ALICE: u64 = 2_001;
const BOB: u64 = 2_002;

fn user(id: u64, bot: bool) -> Value {
    json!({"id": id.to_string(), "username": "u", "discriminator": "0", "avatar": null, "bot": bot})
}

pub(in crate::gateway) fn member(id: u64, bot: bool) -> Value {
    json!({"user": user(id, bot), "roles": [], "joined_at": null, "deaf": false, "mute": false, "flags": 0})
}

fn channel(id: u64, kind: u8, name: &str, overwrites: Value) -> Value {
    json!({
        "id": id.to_string(), "guild_id": GUILD.to_string(), "type": kind, "name": name,
        "position": 0, "permission_overwrites": overwrites,
    })
}

fn thread(archived: bool) -> Value {
    let mut thread = channel(THREAD, 11, "thread", json!([]));
    thread["parent_id"] = TEXT.to_string().into();
    thread["thread_metadata"] = json!({
        "archived": archived, "auto_archive_duration": 60, "archive_timestamp": null, "locked": false,
    });
    thread
}

pub(in crate::gateway) fn voice(user: u64, channel: Option<u64>, who: Option<Value>) -> Value {
    json!({
        "guild_id": GUILD.to_string(), "channel_id": channel.map(|c| c.to_string()),
        "user_id": user.to_string(), "member": who, "session_id": "s", "deaf": false,
        "mute": false, "self_deaf": false, "self_mute": false, "self_video": false,
        "suppress": false, "request_to_speak_timestamp": null,
    })
}

/// An event as it comes off the wire.
pub(in crate::gateway) fn event(name: &str, data: Value) -> Event {
    serde_json::from_value(json!({"t": name, "d": data})).unwrap_or_else(|e| panic!("{name}: {e}"))
}

pub(in crate::gateway) fn ready(user_id: u64, guilds: &[u64], shard: [u64; 2]) -> Event {
    let guilds: Vec<Value> = guilds
        .iter()
        .map(|id| json!({"id": id.to_string(), "unavailable": true}))
        .collect();
    let mut own = user(user_id, true);
    own["mfa_enabled"] = false.into();
    event(
        "READY",
        json!({
            "v": 10, "user": own, "guilds": guilds, "session_id": "s", "shard": shard,
            "resume_gateway_url": "wss://example.com",
            "application": {"id": "1", "flags": 0},
        }),
    )
}

pub(in crate::gateway) fn create(id: u64, states: Vec<Value>, members: Vec<Value>) -> Event {
    let mut guild = serde_json::to_value(Guild::default()).unwrap();
    guild["id"] = id.to_string().into();
    guild["owner_id"] = "9".into();
    guild["channels"] = json!([
        channel(VOICE, 2, "Lounge", json!([])),
        channel(TEXT, 0, "chat", json!([])),
    ]);
    guild["threads"] = json!([thread(false)]);
    guild["voice_states"] = states.into();
    guild["members"] = members.into();
    event("GUILD_CREATE", guild)
}

fn people(servers: &Servers) -> Vec<u64> {
    let read = |s: &Server| s.people_in(VOICE).collect::<Vec<_>>();
    let mut people = servers.read_server(0, GUILD, read).unwrap_or_default();
    people.sort_unstable();
    people
}

fn two_accounts() -> Servers {
    let servers = Servers::new(2);
    for (account, user) in [(0, FIRST), (1, SECOND)] {
        servers.apply(account, &ready(user, &[GUILD], [0, 1]));
        servers.apply(account, &create(GUILD, vec![], vec![]));
    }
    servers
}

#[test]
fn listeners_follow_voice_states_and_leave_bots_out() {
    let servers = Servers::new(1);
    servers.apply(0, &ready(FIRST, &[GUILD], [0, 1]));
    let states = vec![
        voice(ALICE, Some(VOICE), None),
        voice(BOB, Some(VOICE), None),
    ];
    let members = vec![member(ALICE, false), member(BOB, true)];
    servers.apply(0, &create(GUILD, states, members));
    assert_eq!(people(&servers), [ALICE]);

    // A later state without the member keeps what is known of Bob.
    servers.apply(
        0,
        &event("VOICE_STATE_UPDATE", voice(BOB, Some(VOICE), None)),
    );
    assert_eq!(people(&servers), [ALICE]);
    servers.apply(0, &event("VOICE_STATE_UPDATE", voice(ALICE, None, None)));
    assert_eq!(people(&servers), [0u64; 0]);
    let who = Some(member(ALICE, false));
    servers.apply(
        0,
        &event("VOICE_STATE_UPDATE", voice(ALICE, Some(VOICE), who)),
    );
    assert_eq!(people(&servers), [ALICE]);
}

#[test]
fn a_server_lasts_until_the_last_account_leaves() {
    let servers = two_accounts();
    let gone = event("GUILD_DELETE", json!({"id": GUILD.to_string()}));
    servers.apply(0, &gone);
    assert_eq!(servers.standing(0, GUILD), None);
    assert_eq!(servers.standing(1, GUILD), Some(None));
    servers.apply(1, &gone);
    assert!(servers.read_server(1, GUILD, |_| ()).is_none());
}

#[test]
fn where_an_account_is_comes_from_its_own_connection() {
    let servers = two_accounts();
    let join = event("VOICE_STATE_UPDATE", voice(FIRST, Some(VOICE), None));
    let left = event("VOICE_STATE_UPDATE", voice(FIRST, None, None));
    servers.apply(0, &join);
    servers.apply(1, &join);
    servers.apply(0, &left);
    assert_eq!(servers.standing(0, GUILD), Some(None));
    // The second connection lags behind, and then starts over.
    servers.apply(1, &join);
    assert_eq!(servers.standing(0, GUILD), Some(None));
    servers.apply(0, &join);
    servers.apply(1, &create(GUILD, vec![], vec![]));
    assert_eq!(servers.standing(0, GUILD), Some(Some(VOICE)));
}

#[test]
fn completion_is_told_once_per_connection() {
    let other = GUILD * 2;
    let servers = Servers::new(1);
    servers.apply(0, &ready(FIRST, &[GUILD, other], [0, 1]));
    servers.apply(0, &create(GUILD, vec![], vec![]));
    assert!(!servers.take_complete(0));
    servers.apply(0, &create(other, vec![], vec![]));
    assert!(servers.take_complete(0));
    assert!(!servers.take_complete(0));
    // After a lost connection everything is announced, and awaited, again.
    servers.apply(0, &ready(FIRST, &[GUILD], [0, 1]));
    assert!(servers.read_server(0, other, |_| ()).is_none());
    assert!(!servers.take_complete(0));
    servers.apply(0, &create(GUILD, vec![], vec![]));
    assert!(servers.take_complete(0));
}

#[test]
fn a_shard_starting_over_keeps_the_servers_of_the_others() {
    let servers = Servers::new(1);
    let (even, odd) = (GUILD * 2, GUILD);
    servers.apply(0, &ready(FIRST, &[even], [0, 2]));
    servers.apply(0, &create(even, vec![], vec![]));
    servers.apply(0, &ready(FIRST, &[odd], [1, 2]));
    servers.apply(0, &create(odd, vec![], vec![]));
    servers.apply(0, &ready(FIRST, &[odd], [1, 2]));
    assert_eq!(servers.standing(0, even), Some(None));
    assert_eq!(servers.standing(0, odd), None);
}

#[test]
fn voice_channels_are_listed_and_renamed() {
    let servers = two_accounts();
    let names = || {
        let read = |s: &Server| {
            let all = s.voice_channels().map(|(id, name)| (id, name.to_owned()));
            all.collect::<Vec<_>>()
        };
        servers.read_server(0, GUILD, read).unwrap()
    };
    assert_eq!(names(), [(VOICE, "Lounge".to_owned())]);
    let renamed = channel(VOICE, 2, "Den", json!([]));
    servers.apply(0, &event("CHANNEL_UPDATE", renamed.clone()));
    assert_eq!(names(), [(VOICE, "Den".to_owned())]);
    servers.apply(0, &event("CHANNEL_DELETE", renamed));
    assert!(names().is_empty());
}

#[test]
fn threads_take_the_rights_of_their_channel_until_archived() {
    let servers = two_accounts();
    let known = || {
        let read = |s: &Server| s.permissions_in(GUILD, THREAD, ALICE, |_| false);
        servers.read_server(0, GUILD, read).unwrap().is_some()
    };
    assert!(known());
    servers.apply(0, &event("THREAD_UPDATE", thread(true)));
    assert!(!known());
    servers.apply(0, &event("THREAD_UPDATE", thread(false)));
    assert!(known());
}

#[test]
fn a_thread_list_takes_the_place_of_the_threads_known() {
    let sync = |channels: Value, threads: Value| {
        let list = json!({
            "guild_id": GUILD.to_string(), "channel_ids": channels, "threads": threads,
            "members": [],
        });
        event("THREAD_LIST_SYNC", list)
    };
    let servers = two_accounts();
    let known = || {
        let read = |s: &Server| s.permissions_in(GUILD, THREAD, ALICE, |_| false);
        servers.read_server(0, GUILD, read).unwrap().is_some()
    };
    // Another channel's threads say nothing about this one's.
    servers.apply(0, &sync(json!([VOICE.to_string()]), json!([])));
    assert!(known());
    servers.apply(0, &sync(json!([TEXT.to_string()]), json!([])));
    assert!(!known());
    servers.apply(0, &sync(json!([TEXT.to_string()]), json!([thread(false)])));
    assert!(known());
    // Without channels the list is that of the whole server.
    servers.apply(0, &sync(Value::Null, json!([])));
    assert!(!known());
}

#[test]
fn a_voice_channel_admits_those_who_could_enter_it() {
    let servers = two_accounts();
    let role = |p: Permissions| {
        let role = json!({
            "id": GUILD.to_string(), "guild_id": GUILD.to_string(), "name": "r", "color": 0,
            "colors": {"primary_color": 0}, "hoist": false, "managed": false,
            "mentionable": false, "position": 0, "permissions": p.bits().to_string(),
        });
        event(
            "GUILD_ROLE_UPDATE",
            json!({"guild_id": GUILD.to_string(), "role": role}),
        )
    };
    let admits = |channel| {
        let read = |s: &Server| s.admits(GUILD, channel, ALICE, |_| false);
        servers.read_server(0, GUILD, read).unwrap()
    };
    let both = Permissions::VIEW_CHANNEL | Permissions::CONNECT;
    for (held, admitted) in [
        (Permissions::CONNECT, false),
        (Permissions::VIEW_CHANNEL, false),
        (both, true),
    ] {
        servers.apply(0, &role(held));
        assert_eq!(admits(VOICE), admitted, "{held:?}");
    }
    // Neither text channels nor those of other servers.
    assert!(!admits(TEXT));
    assert!(!admits(12_345));
    let deny = json!([{
        "id": GUILD.to_string(), "type": 0, "allow": "0",
        "deny": Permissions::VIEW_CHANNEL.bits().to_string(),
    }]);
    servers.apply(
        0,
        &event("CHANNEL_UPDATE", channel(VOICE, 2, "Private", deny)),
    );
    assert!(!admits(VOICE));
}

/// Small and deterministic: which cases are drawn does not matter, only that
/// there are many different ones.
struct Draw(u64);

impl Draw {
    fn next(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % below
    }

    fn permissions(&mut self) -> u64 {
        let of = [
            Permissions::ADMINISTRATOR,
            Permissions::MANAGE_GUILD,
            Permissions::MANAGE_MESSAGES,
            Permissions::VIEW_CHANNEL,
        ];
        let weights = [12, 3, 2, 2];
        of.iter().zip(weights).fold(0, |all, (one, weight)| {
            if self.next(weight) == 0 {
                all | one.bits()
            } else {
                all
            }
        })
    }
}

#[test]
fn permissions_agree_with_serenity() {
    let mut draw = Draw(0x9e37_79b9_7f4a_7c15);
    for case in 0..2_000 {
        let roles: Vec<u64> = std::iter::once(GUILD).chain(101..105).collect();
        let mut guild = Guild::default();
        guild.id = GuildId::new(GUILD);
        guild.owner_id = UserId::new(if draw.next(20) == 0 { ALICE } else { 9 });
        for id in &roles {
            let role = json!({
                "id": id.to_string(), "guild_id": GUILD.to_string(), "name": "r", "color": 0,
                "colors": {"primary_color": 0}, "hoist": false, "managed": false,
                "mentionable": false, "position": 0,
                "permissions": draw.permissions().to_string(),
            });
            let role: Role = serde_json::from_value(role).unwrap();
            guild.roles.insert(RoleId::new(*id), role);
        }
        let mut overwrites = Vec::new();
        for (id, kind) in roles.iter().map(|r| (*r, 0)).chain([(ALICE, 1), (BOB, 1)]) {
            if draw.next(2) == 0 {
                overwrites.push(json!({
                    "id": id.to_string(), "type": kind,
                    "allow": draw.permissions().to_string(),
                    "deny": draw.permissions().to_string(),
                }));
            }
        }
        let text: GuildChannel =
            serde_json::from_value(channel(TEXT, 0, "chat", overwrites.into())).unwrap();
        guild.channels.insert(ChannelId::new(TEXT), text.clone());
        let held: Vec<u64> = roles[1..]
            .iter()
            .copied()
            .filter(|_| draw.next(2) == 0)
            .collect();
        let who = json!({"roles": held.iter().map(u64::to_string).collect::<Vec<_>>(), "deaf": false, "mute": false});
        let who: PartialMember = serde_json::from_value(who).unwrap();

        let mut server = Server::default();
        server.replace(&guild, |_| false);
        assert_eq!(
            server.permissions_in(GUILD, TEXT, ALICE, |role| held.contains(&role)),
            Some(guild.partial_member_permissions_in(&text, UserId::new(ALICE), &who)),
            "case {case}"
        );
    }
}

#[test]
fn the_same_overwrites_are_held_once() {
    let same = json!([{"id": "101", "type": 0, "allow": "8", "deny": "0"}]);
    let mut server = Server::default();
    for id in 1..=50 {
        let channel = serde_json::from_value(channel(id, 0, "c", same.clone())).unwrap();
        server.set_channel(&channel);
    }
    assert_eq!(Arc::strong_count(&server.channels[0].overwrites), 50);
}

#[test]
fn delayed_update_from_second_account_cannot_restore_revoked_permissions() {
    let servers = two_accounts();
    let grant = channel(
        TEXT,
        0,
        "chat",
        json!([{"id": ALICE.to_string(), "type": 1, "allow": Permissions::MANAGE_GUILD.bits().to_string(), "deny": "0"}]),
    );
    let revoke = channel(TEXT, 0, "chat", json!([]));
    let allowed = || {
        servers
            .read_server(0, GUILD, |s| {
                s.permissions_in(GUILD, TEXT, ALICE, |_| false)
                    .unwrap()
                    .contains(Permissions::MANAGE_GUILD)
            })
            .unwrap()
    };
    servers.apply(0, &event("CHANNEL_UPDATE", grant.clone()));
    assert!(allowed());
    servers.apply(0, &event("CHANNEL_UPDATE", revoke));
    assert!(!allowed());
    // Account 1 is still processing its older event.
    servers.apply(1, &event("CHANNEL_UPDATE", grant));
    assert!(!allowed(), "older event restored a revoked right");
}

#[test]
fn delayed_human_voice_event_cannot_restore_old_channel() {
    let servers = two_accounts();
    let joined = event(
        "VOICE_STATE_UPDATE",
        voice(ALICE, Some(VOICE), Some(member(ALICE, false))),
    );
    let left = event("VOICE_STATE_UPDATE", voice(ALICE, None, None));
    servers.apply(0, &joined);
    servers.apply(0, &left);
    assert!(people(&servers).is_empty());
    servers.apply(1, &joined);
    assert!(
        people(&servers).is_empty(),
        "old voice event resurrected a listener"
    );
}

#[test]
fn delayed_role_event_cannot_restore_revoked_manage_guild() {
    let servers = two_accounts();
    let update = |p: Permissions| {
        event(
            "GUILD_ROLE_UPDATE",
            json!({
                "guild_id": GUILD.to_string(), "role": {
                    "id": GUILD.to_string(), "guild_id": GUILD.to_string(),
                    "name": "@everyone", "color": 0, "colors": {"primary_color": 0},
                    "hoist": false, "managed": false, "mentionable": false,
                    "position": 0, "permissions": p.bits().to_string()
                }
            }),
        )
    };
    let grant = update(Permissions::MANAGE_GUILD | Permissions::VIEW_CHANNEL);
    let revoke = update(Permissions::VIEW_CHANNEL);
    let allowed = || {
        servers
            .read_server(0, GUILD, |s| {
                s.permissions_in(GUILD, TEXT, ALICE, |_| false)
                    .unwrap()
                    .contains(Permissions::MANAGE_GUILD)
            })
            .unwrap()
    };
    servers.apply(0, &grant);
    assert!(allowed());
    servers.apply(0, &revoke);
    assert!(!allowed());
    servers.apply(1, &grant);
    assert!(!allowed(), "older role event restored revoked MANAGE_GUILD");
}

#[test]
fn audit_the_second_account_catching_up_heals_it() {
    let servers = two_accounts();
    let update = |p: Permissions| {
        event(
            "GUILD_ROLE_UPDATE",
            json!({
                "guild_id": GUILD.to_string(), "role": {
                    "id": GUILD.to_string(), "guild_id": GUILD.to_string(),
                    "name": "@everyone", "color": 0, "colors": {"primary_color": 0},
                    "hoist": false, "managed": false, "mentionable": false,
                    "position": 0, "permissions": p.bits().to_string()
                }
            }),
        )
    };
    let grant = update(Permissions::MANAGE_GUILD | Permissions::VIEW_CHANNEL);
    let revoke = update(Permissions::VIEW_CHANNEL);
    for (account, e) in [(0, &grant), (0, &revoke), (1, &grant), (1, &revoke)] {
        servers.apply(account, e);
    }
    assert!(
        !servers
            .read_server(0, GUILD, |s| s
                .permissions_in(GUILD, TEXT, ALICE, |_| false)
                .unwrap()
                .contains(Permissions::MANAGE_GUILD))
            .unwrap()
    );
}

#[test]
fn the_audience_counts_each_person_with_an_account_once() {
    const ELSEWHERE: u64 = 2 << 22;
    let servers = Servers::new(2);
    assert_eq!(servers.audience(), 0);
    let bot = 3_001;
    let who = vec![member(ALICE, false), member(BOB, false), member(bot, true)];
    let alone = vec![
        voice(ALICE, Some(VOICE), None),
        voice(bot, Some(VOICE), None),
    ];
    let with = |account: u64, others: &[u64]| {
        let all = std::iter::once(&account).chain(others);
        let states = all.map(|user| voice(*user, Some(VOICE), None));
        states.collect::<Vec<_>>()
    };
    for (account, user) in [(0, FIRST), (1, SECOND)] {
        servers.apply(account, &ready(user, &[GUILD, ELSEWHERE], [0, 1]));
        // Nobody listens where no account is.
        servers.apply(account, &create(GUILD, alone.clone(), who.clone()));
    }
    assert_eq!(servers.audience(), 0);

    servers.apply(0, &create(GUILD, with(FIRST, &[ALICE, bot]), who.clone()));
    assert_eq!(servers.audience(), 1);
    // The second account says the same of the same people, and adds Bob.
    servers.apply(1, &create(GUILD, with(SECOND, &[ALICE, bot]), who.clone()));
    servers.apply(1, &create(ELSEWHERE, with(SECOND, &[BOB]), who));
    assert_eq!(servers.audience(), 2);
}
