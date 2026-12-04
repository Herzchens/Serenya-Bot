//! Personal and server preferences.

use serenya_store::{GuildSettings, LyricsFormat, Quality, UserSettings};

use super::playback::match_mode;
use super::{App, Caller, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::domain::perms::Denied;
use crate::ui::reply::Reply;

fn on(flag: bool) -> &'static str {
    if flag { "on" } else { "off" }
}

fn lyrics_key(format: LyricsFormat) -> &'static str {
    match format {
        LyricsFormat::Auto => "auto",
        LyricsFormat::Synced => "synced",
        LyricsFormat::Plain => "plain",
    }
}

fn user_reply(settings: &UserSettings) -> Reply {
    Reply::info("")
        .title("Your settings")
        .field(
            "Vocal language",
            settings.vocal_language.clone().unwrap_or_default(),
        )
        .field(
            "Provider",
            settings.provider.map_or("automatic", |p| p.display_name()),
        )
        .field(
            "Matching",
            format!("{:?}", settings.match_mode).to_lowercase(),
        )
        .field("History", on(settings.history_enabled))
        .field("Lyrics", lyrics_key(settings.lyrics_format))
        .field("Autoplay", settings.autoplay.map_or("server default", on))
        .field(
            "Quality",
            settings.quality.map_or("server default", Quality::key),
        )
        .private()
}

fn guild_reply(settings: &GuildSettings, prefix: &str) -> Reply {
    let channels = if settings.allowed_text_channels.is_empty() {
        "all".to_owned()
    } else {
        settings
            .allowed_text_channels
            .iter()
            .map(|c| format!("<#{c}>"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let or_default = |value: Option<String>| value.unwrap_or_else(|| "default".into());
    Reply::info("")
        .title("Server settings")
        .field("Prefix", settings.prefix.clone().unwrap_or(prefix.into()))
        .field("Announce", on(settings.announce))
        .field(
            "Vote percent",
            or_default(settings.vote_ratio_percent.map(|v| v.to_string())),
        )
        .field("Channels", channels)
        .field(
            "Queue limit",
            or_default(settings.queue_limit.map(|v| v.to_string())),
        )
        .field(
            "Idle timeout",
            or_default(settings.idle_timeout_seconds.map(|v| format!("{v} s"))),
        )
        .field(
            "Quality",
            or_default(settings.default_quality.map(|q| q.key().into())),
        )
        .field("Autoplay", on(settings.default_autoplay))
}

/// `all`, or IDs and mentions separated by spaces or commas.
fn channels(text: &str) -> Option<Vec<u64>> {
    if text.trim().eq_ignore_ascii_case("all") {
        return Some(Vec::new());
    }
    text.split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.trim_start_matches("<#")
                .trim_end_matches('>')
                .parse()
                .ok()
                .filter(|id| *id != 0)
        })
        .collect::<Option<Vec<_>>>()
        .filter(|ids| !ids.is_empty())
}

impl App {
    pub(super) async fn user_settings(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let store = &self.services.store;
        if invocation.is_empty() {
            return Ok(user_reply(&store.user_settings(caller.user).await?));
        }
        let language = invocation.text("language").map(str::to_owned);
        let provider = match invocation.text("provider") {
            Some(name) => Some(super::provider_id(name)?),
            None => None,
        };
        let mode = invocation.text("mode").and_then(match_mode);
        let history = invocation.boolean("history");
        let autoplay = invocation.boolean("autoplay");
        let lyrics = invocation.text("lyrics").map(|f| match f {
            "synced" => LyricsFormat::Synced,
            "plain" => LyricsFormat::Plain,
            _ => LyricsFormat::Auto,
        });
        let quality = match invocation.text("quality") {
            Some(preset) => Some(preset.parse::<Quality>()?),
            None => None,
        };
        let updated = store
            .update_user_settings(caller.user, move |s| {
                s.vocal_language = language.or(s.vocal_language.take());
                s.provider = provider.or(s.provider);
                s.match_mode = mode.unwrap_or(s.match_mode);
                s.history_enabled = history.unwrap_or(s.history_enabled);
                s.autoplay = autoplay.or(s.autoplay);
                s.lyrics_format = lyrics.unwrap_or(s.lyrics_format);
                s.quality = quality.or(s.quality);
            })
            .await?;
        Ok(user_reply(&updated))
    }

    fn require_admin(&self, caller: Caller) -> Result<(), super::Failed> {
        if caller.guild_admin || self.is_owner(caller.user) {
            Ok(())
        } else {
            refuse(Denied::AdminOnly.to_string())
        }
    }

    pub(super) async fn guild_settings(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        self.require_admin(caller)?;
        let store = &self.services.store;
        let prefix = self.config().bot.prefix.clone();
        if invocation.is_empty() {
            let current = store.guild_settings(caller.guild).await?;
            return Ok(guild_reply(&current, &prefix));
        }
        let new_prefix = invocation.text("prefix").map(str::to_owned);
        let announce = invocation.boolean("announce");
        let vote = match invocation.integer("vote_percent") {
            Some(v) => match u8::try_from(v) {
                Ok(v @ 1..=100) => Some(v),
                _ => return refuse("Vote percent must be 1-100."),
            },
            None => None,
        };
        let allowed = match invocation.text("allowed_channels") {
            Some(text) => match channels(text) {
                Some(ids) => Some(ids),
                None => return refuse("Give channel IDs or mentions, or `all`."),
            },
            None => None,
        };
        let queue_limit = invocation
            .integer("queue_limit")
            .map(|v| u32::try_from(v).unwrap_or(u32::MAX));
        let timeout = invocation.integer("voice_timeout").map(|v| v as u64);
        let quality = match invocation.text("quality") {
            Some(preset) => Some(preset.parse::<Quality>()?),
            None => None,
        };
        let autoplay = invocation.boolean("autoplay");
        let updated = store
            .update_guild_settings(caller.guild, move |s| {
                s.prefix = new_prefix.or(s.prefix.take());
                s.announce = announce.unwrap_or(s.announce);
                s.vote_ratio_percent = vote.or(s.vote_ratio_percent);
                if let Some(ids) = allowed {
                    s.allowed_text_channels = ids;
                }
                s.queue_limit = queue_limit.or(s.queue_limit);
                s.idle_timeout_seconds = timeout.or(s.idle_timeout_seconds);
                s.default_quality = quality.or(s.default_quality);
                s.default_autoplay = autoplay.unwrap_or(s.default_autoplay);
            })
            .await?;
        self.apply_settings(caller.guild, &updated).await?;
        Ok(guild_reply(&updated, &prefix))
    }

    /// Brings a running session up to date with changed server settings.
    async fn apply_settings(
        &self,
        guild: u64,
        settings: &GuildSettings,
    ) -> Result<(), super::Failed> {
        let Some(session) = self.session(guild).await else {
            return Ok(());
        };
        let updated = self.session_settings(settings);
        session
            .run(move |state, _| state.settings = updated)
            .await?;
        Ok(())
    }

    pub(super) async fn reset_settings(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        if invocation.text("scope") == Some("guild") {
            self.require_admin(caller)?;
            self.services
                .store
                .reset_guild_settings(caller.guild)
                .await?;
            let current = self.services.store.guild_settings(caller.guild).await?;
            self.apply_settings(caller.guild, &current).await?;
            return Ok(Reply::ok("Server settings reset."));
        }
        self.services.store.reset_user_settings(caller.user).await?;
        Ok(Reply::ok("Your settings are reset.").private())
    }
}
