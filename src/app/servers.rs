//! `server list`: where the bot is, for its owner.

use futures_util::future::join_all;

use super::{App, Caller, Outcome, refuse, warn};
use crate::tr;
use crate::ui::events::Event;
use crate::ui::reply::{Button, ButtonStyle, Reply, Row, SEPARATOR, counted, escape};

/// One button for each fits in a row.
const PAGE: usize = 5;

/// A server with at least one of the accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    pub id: u64,
    pub name: String,
    /// Bots included; about right, as Discord counts it.
    pub members: Option<u64>,
    /// Application ID and name of each account that is in it.
    pub accounts: Vec<(u64, String)>,
    /// The first account that may see its invites.
    pub reader: Option<usize>,
    /// The first account that may make one.
    pub inviter: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct Memberships {
    pub servers: Vec<Joined>,
    /// Names of the accounts that could not be asked.
    pub unknown: Vec<String>,
}

fn link(code: &str) -> String {
    format!("<https://discord.gg/{code}>")
}

impl App {
    pub(super) async fn server_list(&self, caller: Caller, page: usize) -> Outcome {
        self.require_owner(caller)?;
        let all = self.platform.joined().await;
        let pages = all.servers.len().div_ceil(PAGE).max(1);
        let page = page.clamp(1, pages);
        let first = (page - 1) * PAGE;
        let shown: Vec<_> = (first + 1..)
            .zip(all.servers.iter().skip(first).take(PAGE))
            .collect();
        let invites = join_all(shown.iter().map(|(_, server)| async {
            match server.reader {
                Some(account) => self.platform.invite(account, server.id).await.map(Some),
                None => Ok(None),
            }
        }))
        .await;

        let mut body = counted(all.servers.len() as u64, "server");
        if !all.unknown.is_empty() {
            let names: Vec<_> = all.unknown.iter().map(|name| escape(name)).collect();
            body.push('\n');
            body.push_str(&tr!("servers.unknown", names = names.join(", ")));
        }
        let mut buttons = Vec::new();
        for ((at, server), invite) in shown.into_iter().zip(invites) {
            body.push(SEPARATOR);
            body.push_str(&format!("`{at:02}.` **{}**", escape(&server.name)));
            let playing = &self.services.playing_from;
            let accounts: Vec<_> = server
                .accounts
                .iter()
                .map(|(application, name)| {
                    let name = escape(name);
                    if playing.playing(*application, server.id) {
                        tr!("servers.playing", name = name)
                    } else {
                        name
                    }
                })
                .collect();
            if let Some(members) = server.members {
                body.push_str(&format!(" · {}", counted(members, "member")));
            }
            body.push_str(&format!("\n{}\n", accounts.join(", ")));
            let known = matches!(invite, Ok(Some(Some(_))));
            body.push_str(&match invite {
                Ok(Some(Some(code))) => link(&code),
                Ok(Some(None)) => tr!("servers.no_invite"),
                Ok(None) => tr!("servers.cannot_read"),
                Err(error) => {
                    tracing::warn!(%error, guild_id = server.id, "cannot read the invites");
                    tr!("servers.read_failed")
                }
            });
            if known {
                continue;
            }
            if let Some(account) = server.inviter {
                buttons.push(Button::new(
                    format!("servers:{account}:{}", server.id),
                    tr!("servers.make", at = at),
                    ButtonStyle::Primary,
                ));
            } else {
                body.push_str(&format!(" · {}", tr!("servers.cannot_make")));
            }
        }

        let mut reply = Event::Diagnostics
            .card(body)
            .title(tr!("servers.title"))
            .footer(tr!("page", page = page, pages = pages))
            .private();
        if !buttons.is_empty() {
            reply = reply.row(Row::Buttons(buttons));
        }
        let turn = |to: &str, label: String, disabled| {
            let mut button = Button::new(format!("servers:{to}"), label, ButtonStyle::Secondary);
            button.disabled = disabled;
            button
        };
        // Two buttons of one message must not have the same id.
        Ok(reply.row(Row::Buttons(vec![
            turn(
                &format!("prev:{}", page.saturating_sub(1)),
                tr!("queue.button.prev"),
                page == 1,
            ),
            turn(&format!("same:{page}"), tr!("servers.refresh"), false),
            turn(
                &format!("next:{}", page + 1),
                tr!("queue.button.next"),
                page == pages,
            ),
        ])))
    }

    /// A page to turn to, or an invite to make.
    pub(super) async fn server_action(&self, caller: Caller, rest: &str) -> Outcome {
        self.require_owner(caller)?;
        let Some((what, number)) = rest.split_once(':') else {
            return warn(Event::Expired, tr!("body.expired"));
        };
        if matches!(what, "prev" | "same" | "next") {
            let page = number.parse().unwrap_or(1);
            return self.server_list(caller, page).await.map(Reply::in_place);
        }
        let (Ok(account), Ok(guild)) = (what.parse(), number.parse()) else {
            return warn(Event::Expired, tr!("body.expired"));
        };
        match self.platform.new_invite(account, guild).await {
            Ok(Some(code)) => Ok(Reply::ok(link(&code)).title(tr!("servers.made")).private()),
            Ok(None) => refuse(tr!("servers.no_channel")),
            Err(error) => {
                tracing::warn!(%error, guild_id = guild, "cannot make an invite");
                refuse(tr!("servers.make_failed"))
            }
        }
    }
}
