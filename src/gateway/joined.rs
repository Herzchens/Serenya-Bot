//! The servers the accounts are members of, as Discord tells it when asked.
//! Names, sizes and invites are not kept: only the owner asks, and rarely.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;
use serenity::all::{
    ChannelType, GuildChannel, GuildId, Http, LightMethod, Permissions, Request, RichInvite, Route,
    UserId,
};
use serenity::futures::future::join_all;

use super::Fleet;
use crate::app::{Joined, Memberships};

/// As many as Discord sends at a time.
const PAGE: usize = 200;

#[derive(Deserialize)]
struct Membership {
    id: GuildId,
    name: String,
    permissions: Permissions,
    approximate_member_count: Option<u64>,
}

async fn memberships(http: &Http) -> serenity::Result<Vec<Membership>> {
    let mut all: Vec<Membership> = Vec::new();
    loop {
        let mut asked = vec![("limit", PAGE.to_string()), ("with_counts", "true".into())];
        if let Some(last) = all.last() {
            asked.push(("after", last.id.to_string()));
        }
        let request = Request::new(Route::UserMeGuilds, LightMethod::Get).params(Some(asked));
        let page: Vec<Membership> = http.fire(request).await?;
        let more = page.len() == PAGE;
        all.extend(page);
        if !more {
            return Ok(all);
        }
    }
}

/// Each server once, whoever of the accounts is in it; the largest first.
fn merge(accounts: impl IntoIterator<Item = (usize, u64, String, Vec<Membership>)>) -> Vec<Joined> {
    let mut servers = BTreeMap::new();
    for (index, application, account, joined) in accounts {
        for membership in joined {
            let may = |right| {
                let held = membership.permissions;
                held.contains(Permissions::ADMINISTRATOR) || held.contains(right)
            };
            let id = membership.id.get();
            let server = servers.entry(id).or_insert_with(|| Joined {
                id,
                name: membership.name.clone(),
                members: None,
                accounts: Vec::new(),
                reader: None,
                inviter: None,
            });
            server.members = server.members.max(membership.approximate_member_count);
            server.accounts.push((application, account.clone()));
            if may(Permissions::MANAGE_GUILD) {
                server.reader.get_or_insert(index);
            }
            if may(Permissions::CREATE_INSTANT_INVITE) {
                server.inviter.get_or_insert(index);
            }
        }
    }
    let mut servers: Vec<Joined> = servers.into_values().collect();
    servers.sort_by_key(|s| (std::cmp::Reverse(s.members), s.id));
    servers
}

/// The invite that anyone can use at any time, the most used one if there are
/// several.
fn lasting(invites: Vec<RichInvite>) -> Option<String> {
    invites
        .into_iter()
        .filter(|i| i.max_age == 0 && i.max_uses == 0 && !i.temporary)
        .max_by_key(|i| i.uses)
        .map(|i| i.code)
}

/// Channels an invite can lead to, the best first: one that everyone sees, to
/// read before one to talk, in the order the server shows them.
fn entrances(
    mut channels: Vec<GuildChannel>,
    permissions: impl Fn(u64) -> Option<Permissions>,
    seen_by_all: impl Fn(u64) -> bool,
) -> Vec<GuildChannel> {
    let needed = Permissions::VIEW_CHANNEL | Permissions::CREATE_INSTANT_INVITE;
    channels.retain(|c| {
        matches!(
            c.kind,
            ChannelType::Text | ChannelType::News | ChannelType::Voice
        ) && permissions(c.id.get()).is_some_and(|held| held.contains(needed))
    });
    channels.sort_by_key(|c| {
        let hidden = !seen_by_all(c.id.get());
        (hidden, c.kind == ChannelType::Voice, c.position, c.id)
    });
    channels
}

impl Fleet {
    pub(super) async fn joined(&self) -> Memberships {
        let asked = self
            .clients()
            .into_iter()
            .map(|(index, client)| async move {
                let name = client.cache.current_user().name.clone();
                let application = client.http.application_id().map_or(0, |id| id.get());
                (index, application, name, memberships(&client.http).await)
            });
        let (mut known, mut unknown) = (Vec::new(), Vec::new());
        for (index, application, name, answer) in join_all(asked).await {
            match answer {
                Ok(joined) => known.push((index, application, name, joined)),
                Err(error) => {
                    tracing::warn!(
                        error = crate::logging::causes(&error),
                        account = index,
                        "cannot list the servers"
                    );
                    unknown.push(name);
                }
            }
        }
        Memberships {
            servers: merge(known),
            unknown,
        }
    }

    fn http(&self, account: usize) -> Result<Arc<Http>, String> {
        let mut clients = self.clients().into_iter();
        let client = clients.find(|(index, _)| *index == account);
        client
            .map(|(_, client)| client.http)
            .ok_or_else(|| "not connected".into())
    }

    pub(super) async fn invite(
        &self,
        account: usize,
        guild: u64,
    ) -> Result<Option<String>, String> {
        let http = self.http(account)?;
        let invites = http.get_guild_invites(GuildId::new(guild)).await;
        invites.map(lasting).map_err(|e| e.to_string())
    }

    /// `None` if there is no channel to which the account may invite.
    pub(super) async fn new_invite(
        &self,
        account: usize,
        guild: u64,
    ) -> Result<Option<String>, String> {
        let http = self.http(account)?;
        let id = GuildId::new(guild);
        let own = self.servers.user(account);
        let asked = async {
            tokio::try_join!(
                http.get_channels(id),
                http.get_member(id, UserId::new(own.max(1)))
            )
        };
        let (channels, member) = asked.await.map_err(|e| e.to_string())?;
        let held = |channel| {
            let has = |role| member.roles.iter().any(|r| r.get() == role);
            self.servers
                .read_server(account, guild, |s| {
                    s.permissions_in(guild, channel, own, has)
                })
                .flatten()
        };
        let everyone = |channel| {
            let held = self.servers.read_server(account, guild, |s| {
                s.permissions_in(guild, channel, 0, |_| false)
            });
            held.flatten()
                .is_some_and(|held| held.contains(Permissions::VIEW_CHANNEL))
        };
        let Some(channel) = entrances(channels, held, everyone).into_iter().next() else {
            return Ok(None);
        };
        // Not unique: Discord then gives the one it made before, if any.
        let wanted = json!({"max_age": 0, "max_uses": 0, "temporary": false, "unique": false});
        let reason = Some("Asked for by the owner of the bot");
        let made = http.create_invite(channel.id, &wanted, reason).await;
        made.map(|invite| Some(invite.code))
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};

    use super::*;

    fn membership(id: u64, members: u64, permissions: Permissions) -> Membership {
        Membership {
            id: GuildId::new(id),
            name: format!("Server {id}"),
            permissions,
            approximate_member_count: Some(members),
        }
    }

    #[test]
    fn a_server_with_several_accounts_is_listed_once() {
        let none = Permissions::empty();
        let first = vec![
            membership(1, 10, Permissions::CREATE_INSTANT_INVITE),
            membership(2, 500, none),
        ];
        let second = vec![
            membership(1, 11, Permissions::ADMINISTRATOR),
            membership(3, 500, none),
        ];
        let servers = merge([(0, 70, "A".into(), first), (1, 71, "B".into(), second)]);
        let ids: Vec<u64> = servers.iter().map(|s| s.id).collect();
        assert_eq!(ids, [2, 3, 1]);
        let shared = &servers[2];
        assert_eq!(shared.members, Some(11));
        assert_eq!(shared.accounts, [(70, "A".into()), (71, "B".into())]);
        assert_eq!((shared.reader, shared.inviter), (Some(1), Some(0)));
        assert_eq!((servers[0].reader, servers[0].inviter), (None, None));
    }

    #[test]
    fn only_an_invite_that_does_not_run_out_is_shown() {
        let invite = |code: &str, max_age: u32, max_uses: u8, temporary: bool, uses: u64| {
            serde_json::from_value::<RichInvite>(json!({
                "code": code, "max_age": max_age, "max_uses": max_uses, "temporary": temporary,
                "uses": uses, "created_at": "2026-12-15T00:00:00Z",
                "channel": {"id": "5", "name": "chat", "type": 0},
            }))
            .unwrap()
        };
        let ending = || {
            vec![
                invite("aged", 60, 0, false, 9),
                invite("counted", 0, 5, false, 9),
                invite("guest", 0, 0, true, 9),
            ]
        };
        assert_eq!(lasting(ending()), None);
        let mut all = ending();
        all.push(invite("quiet", 0, 0, false, 1));
        all.push(invite("used", 0, 0, false, 2));
        assert_eq!(lasting(all).as_deref(), Some("used"));
    }

    #[test]
    fn an_invite_leads_to_a_channel_everyone_sees_if_there_is_one() {
        let channel = |id: u64, kind: u8, position: u16| {
            serde_json::from_value::<GuildChannel>(json!({
                "id": id.to_string(), "guild_id": "1", "type": kind, "name": "c",
                "position": position, "permission_overwrites": [],
            }))
            .unwrap()
        };
        let all = || {
            vec![
                channel(10, 4, 0),
                channel(11, 0, 1),
                channel(12, 2, 0),
                channel(13, 0, 5),
                channel(14, 0, 2),
                channel(15, 0, 0),
            ]
        };
        let needed = Permissions::VIEW_CHANNEL | Permissions::CREATE_INSTANT_INVITE;
        // Nothing may be made in 15, and 11 is hidden from most.
        let held = |id| (id != 15).then_some(needed);
        let order: Vec<u64> = entrances(all(), held, |id| id != 11)
            .iter()
            .map(|c| c.id.get())
            .collect();
        assert_eq!(order, [14, 13, 12, 11]);
        let view_only = |_| Some(Permissions::VIEW_CHANNEL);
        assert!(entrances(all(), view_only, |_| true).is_empty());
    }

    #[tokio::test]
    async fn all_pages_of_servers_are_read() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let (sent, seen) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for (page, socket) in listener.incoming().flatten().enumerate() {
                let mut reader = BufReader::new(socket);
                let mut head = String::new();
                while reader.read_line(&mut head).unwrap() > 2 {}
                let _ = sent.send(head.lines().next().unwrap().to_owned());
                let first = page * PAGE + 1;
                let last = if page == 0 { PAGE } else { PAGE + 3 };
                let servers: Vec<_> = (first..=last)
                    .map(|id| {
                        json!({
                            "id": id.to_string(), "name": "s", "permissions": "33",
                            "approximate_member_count": id,
                        })
                    })
                    .collect();
                let answer = serde_json::to_string(&servers).unwrap();
                let _ = write!(
                    reader.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        resonare::net::ensure_crypto_provider();
        let http = serenity::all::HttpBuilder::new("t")
            .proxy(proxy)
            .ratelimiter_disabled(true)
            .build();
        let all = memberships(&http).await.unwrap();
        assert_eq!(all.len(), PAGE + 3);
        assert_eq!(all[PAGE + 2].approximate_member_count, Some(203));
        assert!(all[0].permissions.contains(Permissions::MANAGE_GUILD));
        let asked: Vec<String> = seen.try_iter().collect();
        assert_eq!(asked.len(), 2);
        assert!(
            asked.iter().all(|a| a.contains("with_counts=true")),
            "{asked:?}"
        );
        assert!(asked[1].contains("after=200"), "{asked:?}");
    }
}
