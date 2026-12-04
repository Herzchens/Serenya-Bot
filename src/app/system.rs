//! Help, links and provider information.

use super::{App, Caller, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::ui::reply::Reply;
use crate::ui::views;

impl App {
    pub(super) async fn about(&self, caller: Caller, invocation: &Invocation) -> Reply {
        let config = self.config();
        let bot = &config.bot;
        let link = |url: &Option<String>, what: &str| match url {
            Some(url) => Reply::info(format!("<{url}>")),
            None => Reply::warn(format!("No {what} link is configured.")),
        };
        match invocation.command.path {
            "invite" => link(&bot.invite_url, "invite"),
            "support" => link(&bot.support_url, "support"),
            "about" => Reply::info(format!(
                "{} {} · a self-hosted music bot by Herzchens.\nBuilt on Resonare, \
                 Serenity, Songbird, Symphonia and libopus.",
                bot.display_name,
                env!("CARGO_PKG_VERSION")
            ))
            .footer("GPL-3.0"),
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
            return refuse("That provider is not enabled.");
        }
        let lines: Vec<String> = statuses
            .iter()
            .map(|status| {
                let name = self.source_label(status.id);
                match invocation.command.path {
                    "provider list" => name.to_owned(),
                    "provider info" => format!(
                        "{name}: search {}, audio {}, related {}",
                        yes(status.capabilities.search),
                        yes(status.capabilities.audio),
                        yes(status.capabilities.related)
                    ),
                    _ => format!(
                        "{name}: {} ({} ok, {} failed)",
                        if status.health.is_available() {
                            "available"
                        } else {
                            "paused after errors"
                        },
                        status.health.successes,
                        status.health.failures
                    ),
                }
            })
            .collect();
        Ok(Reply::info(lines.join("\n")).title("Providers"))
    }
}

fn yes(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}
