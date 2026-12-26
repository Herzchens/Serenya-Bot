//! Help, links and provider information.

use super::{App, Caller, Failed, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::tr;
use crate::ui::reply::{Button, ButtonStyle, Reply, Row, escape, truncate};
use crate::ui::views;
use serenya_store::PublicInstance;

/// Every provider being offline at once must still fit in one message.
const REASON_LENGTH: usize = 80;
/// What Discord allows.
const BUTTONS_PER_ROW: usize = 5;

const AUTHOR: &str = "Herzchens";
const PROFILE: &str = "https://github.com/Herzchens";
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const BENCHMARKS: &str = "https://herzchens.github.io/Serenya-Bot/";
/// What the bot is built on.
const PARTS: [(&str, &str); 6] = [
    ("Resonare", "https://github.com/Herzchens/resonare"),
    ("Serenity", "https://github.com/serenity-rs/serenity"),
    ("Songbird", "https://github.com/serenity-rs/songbird"),
    ("Symphonia", "https://github.com/pdeljanov/Symphonia"),
    ("libopus", "https://opus-codec.org"),
    ("SponsorBlock", "https://sponsor.ajay.app"),
];

/// The commit of a build, linking to it if it is one that was published as is.
fn commit_link(commit: &str) -> String {
    if commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("[`{commit}`](<{REPOSITORY}/commit/{commit}>)")
    } else {
        format!("`{commit}`")
    }
}

impl App {
    pub(super) async fn about(&self, caller: Caller, invocation: &Invocation) -> Reply {
        let config = self.config();
        let bot = &config.bot;
        let link = |url: &Option<String>, what: &str| match url {
            Some(url) => Reply::info(format!("<{url}>")),
            None => Reply::warn(tr!("system.no_link", what = what)),
        };
        match invocation.command.path {
            "invite" if !bot.public_instances.is_empty() => {
                let reply = Reply::info(tr!("system.invite_pick"));
                self.invites(|_| true).into_iter().fold(reply, Reply::row)
            }
            "invite" => link(&bot.invite_url, &tr!("system.invite")),
            "support" => link(&bot.support_url, &tr!("system.support")),
            "about" => {
                let name = truncate(&self.platform.account_name(), 80);
                let to = |label: String, url: &str| Button::new(url, label, ButtonStyle::Link);
                let reply = Reply::info(tr!(
                    "about.text",
                    author = format!("[{AUTHOR}](<{PROFILE}>)"),
                    version = crate::build::VERSION,
                    commit = commit_link(crate::build::COMMIT),
                    parts = PARTS
                        .map(|(name, url)| format!("[{name}](<{url}>)"))
                        .join(" · ")
                ))
                .title(format!("🎵 {}", escape(&name)))
                .thumbnail(self.platform.account_picture())
                .footer("AGPL-3.0")
                .row(Row::Buttons(vec![
                    to(format!("👤 {AUTHOR}"), PROFILE),
                    to(format!("📦 {}", tr!("about.source")), REPOSITORY),
                    to(format!("📊 {}", tr!("about.benchmarks")), BENCHMARKS),
                ]));
                self.invites(|_| true).into_iter().fold(reply, Reply::row)
            }
            _ => {
                let prefix = self
                    .services
                    .store
                    .guild_settings(caller.guild)
                    .await
                    .ok()
                    .and_then(|g| g.prefix)
                    .unwrap_or_else(|| bot.prefix.clone());
                let command = invocation.text("command");
                let reply = views::help(command, &prefix);
                let offered = command.is_none();
                let rows = self.invites(|_| offered);
                rows.into_iter().fold(reply, Reply::row)
            }
        }
    }

    /// Buttons that open the invites of the public instances that are `wanted`.
    fn invites(&self, wanted: impl Fn(&PublicInstance) -> bool) -> Vec<Row> {
        let buttons: Vec<Button> = self
            .config()
            .bot
            .public_instances
            .iter()
            .filter(|instance| wanted(instance))
            .map(|i| Button::new(&i.invite_url, &i.name, ButtonStyle::Link))
            .collect();
        let rows = buttons.chunks(BUTTONS_PER_ROW);
        rows.map(|row| Row::Buttons(row.to_vec())).collect()
    }

    /// Adds the public instances that this server could still invite to the
    /// refusal of somebody whose voice channel no bot can come to.
    pub(super) fn offer_another(&self, caller: Caller, mut failed: Failed) -> Failed {
        let rows = self.invites(|instance| {
            let id = instance.application_id();
            !id.is_some_and(|id| self.platform.has_application(caller.guild, id))
        });
        if !rows.is_empty() {
            failed.0.push_str("\n\n");
            failed.0.push_str(&tr!("system.invite_another"));
            failed.2 = rows;
        }
        failed
    }

    /// What is known of a provider that is out of service.
    pub(super) fn offline(&self, status: &resonare::ProviderStatus) -> Option<String> {
        let offline = status.offline.as_ref()?;
        let name = self.source_label(status.id);
        let mut line = tr!(
            "system.provider_offline",
            name = name,
            since = relative(offline.since.into()),
            reason = escape(&truncate(&offline.reason, REASON_LENGTH))
        );
        if let Some(attempts) = self.services.recovery.attempts(status.id) {
            line.push_str(&tr!(
                "system.provider_recheck",
                last = relative(attempts.last),
                count = attempts.count,
                next = relative(attempts.next)
            ));
        }
        Some(line)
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
                    _ => self.offline(status).unwrap_or_else(|| {
                        tr!(
                            "system.provider_status",
                            name = name,
                            state = if status.health.is_available() {
                                tr!("system.available")
                            } else {
                                tr!("system.paused")
                            },
                            ok = status.health.successes,
                            failed = status.health.failures
                        )
                    }),
                }
            })
            .collect();
        Ok(Reply::info(lines.join("\n")).title(tr!("system.providers")))
    }
}

/// `at` as Discord shows it to each reader, such as "in 3 minutes".
fn relative(at: tokio::time::Instant) -> String {
    let now = tokio::time::Instant::now();
    let clock = std::time::SystemTime::now();
    let at = match at.checked_duration_since(now) {
        Some(ahead) => clock + ahead,
        None => clock - (now - at),
    };
    let seconds = at.duration_since(std::time::UNIX_EPOCH);
    format!("<t:{}:R>", seconds.unwrap_or_default().as_secs())
}

fn yes(flag: bool) -> String {
    if flag { tr!("yes") } else { tr!("no") }
}
