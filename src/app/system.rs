//! Help, links and provider information.

use super::{App, Caller, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::tr;
use crate::ui::reply::Reply;
use crate::ui::reply::escape;
use crate::ui::views;

impl App {
    pub(super) async fn about(&self, caller: Caller, invocation: &Invocation) -> Reply {
        let config = self.config();
        let bot = &config.bot;
        let link = |url: &Option<String>, what: &str| match url {
            Some(url) => Reply::info(format!("<{url}>")),
            None => Reply::warn(tr!("system.no_link", what = what)),
        };
        match invocation.command.path {
            "invite" => link(&bot.invite_url, &tr!("system.invite")),
            "support" => link(&bot.support_url, &tr!("system.support")),
            "about" => Reply::info(tr!(
                "system.about",
                name = escape(&self.platform.account_name()),
                version = env!("CARGO_PKG_VERSION")
            ))
            .footer("AGPL-3.0"),
            _ => {
                let prefix = self
                    .services
                    .store
                    .guild_settings(caller.guild)
                    .await
                    .ok()
                    .and_then(|g| g.prefix)
                    .unwrap_or_else(|| bot.prefix.clone());
                views::help(invocation.text("command"), &prefix)
            }
        }
    }

    pub(super) fn provider(&self, invocation: &Invocation) -> Outcome {
        let wanted = match invocation.text("provider") {
            Some(name) => Some(super::provider_id(name)?),
            None => None,
        };
        let statuses: Vec<_> = self
            .services
            .resolver
            .status()
            .into_iter()
            .filter(|s| wanted.is_none_or(|id| s.id == id))
            .collect();
        if statuses.is_empty() {
            return refuse(tr!("system.provider_off"));
        }
        let lines: Vec<String> = statuses
            .iter()
            .map(|status| {
                let name = self.source_label(status.id);
                match invocation.command.path {
                    "provider list" => name.to_owned(),
                    "provider info" => tr!(
                        "system.provider_info",
                        name = name,
                        search = yes(status.capabilities.search),
                        audio = yes(status.capabilities.audio),
                        related = yes(status.capabilities.related)
                    ),
                    _ => tr!(
                        "system.provider_status",
                        name = name,
                        state = if status.health.is_available() {
                            tr!("system.available")
                        } else {
                            tr!("system.paused")
                        },
                        ok = status.health.successes,
                        failed = status.health.failures
                    ),
                }
            })
            .collect();
        Ok(Reply::info(lines.join("\n")).title(tr!("system.providers")))
    }
}

fn yes(flag: bool) -> String {
    if flag { tr!("yes") } else { tr!("no") }
}
