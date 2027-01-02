//! Personal and server preferences.

use crate::tr;
use resonare::MatchMode;
use serenya_store::{GuildSettings, LyricsFormat, Quality, UserSettings};

use super::playback::match_mode;
use super::{App, Caller, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::commands::registry::{AUTO, LANGUAGES};
use crate::domain::perms::Denied;
use crate::language;
use crate::ui::reply::Reply;
use crate::ui::views;

fn on(flag: bool) -> String {
    if flag { tr!("on") } else { tr!("off") }
}

fn panel_form(compact: bool) -> String {
    if compact {
        tr!("settings.panel_compact")
    } else {
        tr!("settings.panel_detailed")
    }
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
        .title(tr!("settings.your"))
        .field(
            tr!("settings.vocal_language"),
            (settings.vocal_language.clone()).unwrap_or_else(|| tr!("settings.automatic")),
        )
        .field(
            tr!("settings.provider"),
            settings.provider.map_or_else(
                || tr!("settings.automatic"),
                |p| p.display_name().to_owned(),
            ),
        )
        .field(
            tr!("settings.matching"),
            views::match_mode(match settings.match_mode {
                MatchMode::Strict => "strict",
                MatchMode::Exact => "exact",
                MatchMode::Best => "best",
            })
            .unwrap_or_default(),
        )
        .field(tr!("settings.history"), on(settings.history_enabled))
        .field(tr!("settings.lyrics"), lyrics_key(settings.lyrics_format))
        .field(
            tr!("settings.autoplay"),
            settings
                .autoplay
                .map_or_else(|| tr!("settings.server_default"), on),
        )
        .field(
            tr!("settings.quality"),
            settings
                .quality
                .map_or_else(|| tr!("settings.server_default"), |q| q.key().to_owned()),
        )
        .field(
            tr!("settings.panel"),
            settings
                .compact_panel
                .map_or_else(|| tr!("settings.server_default"), panel_form),
        )
        .field(
            tr!("settings.display"),
            match settings.display_language.as_deref() {
                Some(code) => (LANGUAGES.iter().find(|(known, _)| *known == code))
                    .map_or_else(|| code.to_owned(), |(_, name)| (*name).to_owned()),
                None => tr!("settings.automatic"),
            },
        )
        .private()
}

fn guild_reply(settings: &GuildSettings, prefix: &str) -> Reply {
    let channels = if settings.allowed_text_channels.is_empty() {
        tr!("settings.all")
    } else {
        settings
            .allowed_text_channels
            .iter()
            .map(|c| format!("<#{c}>"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let or_default = |value: Option<String>| value.unwrap_or_else(|| tr!("settings.default"));
    Reply::info("")
        .title(tr!("settings.server"))
        .field(
            tr!("settings.prefix"),
            settings.prefix.clone().unwrap_or(prefix.into()),
        )
        .field(tr!("settings.announce"), on(settings.announce))
        .field(
            tr!("settings.vote_percent"),
            or_default(settings.vote_ratio_percent.map(|v| v.to_string())),
        )
        .field(tr!("settings.channels"), channels)
        .field(
            tr!("settings.queue_limit"),
            or_default(settings.queue_limit.map(|v| v.to_string())),
        )
        .field(
            tr!("settings.idle_timeout"),
            or_default(settings.idle_timeout_seconds.map(|v| format!("{v} s"))),
        )
        .field(
            tr!("settings.quality"),
            or_default(settings.default_quality.map(|q| q.key().into())),
        )
        .field(tr!("settings.autoplay"), on(settings.default_autoplay))
        .field(tr!("settings.music_only"), on(settings.skip_segments))
        .field(tr!("settings.hints"), on(settings.hints))
        .field(tr!("settings.panel"), panel_form(settings.compact_panel))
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
        // `None` leaves a preference as it is, `Some(None)` takes it back.
        let chosen = |name| invocation.text(name).map(|v| (v != AUTO).then_some(v));
        let display = chosen("display").map(|code| code.map(str::to_owned));
        let language = chosen("language").map(|code| code.map(str::to_owned));
        let provider = match chosen("provider") {
            Some(Some(name)) => Some(Some(super::provider_id(name)?)),
            left => left.map(|_| None),
        };
        let mode = invocation.text("mode").and_then(match_mode);
        let history = invocation.boolean("history");
        let autoplay = chosen("autoplay").map(|state| state.map(|s| s == "on"));
        let lyrics = invocation.text("lyrics").map(|f| match f {
            "synced" => LyricsFormat::Synced,
            "plain" => LyricsFormat::Plain,
            _ => LyricsFormat::Auto,
        });
        let quality = match chosen("quality") {
            Some(Some(preset)) => Some(Some(preset.parse::<Quality>()?)),
            left => left.map(|_| None),
        };
        let panel = chosen("panel").map(|form| form.map(|f| f == "compact"));
        let updated = store
            .update_user_settings(caller.user, move |s| {
                s.display_language = display.unwrap_or_else(|| s.display_language.take());
                s.vocal_language = language.unwrap_or_else(|| s.vocal_language.take());
                s.provider = provider.unwrap_or(s.provider);
                s.match_mode = mode.unwrap_or(s.match_mode);
                s.history_enabled = history.unwrap_or(s.history_enabled);
                s.autoplay = autoplay.unwrap_or(s.autoplay);
                s.lyrics_format = lyrics.unwrap_or(s.lyrics_format);
                s.quality = quality.unwrap_or(s.quality);
                s.compact_panel = panel.unwrap_or(s.compact_panel);
            })
            .await?;
        self.show_choices(caller).await;
        // Said in the language just chosen.
        let catalog = updated.display_language.as_deref().map(language::named);
        Ok(language::spoken_in(catalog, || user_reply(&updated)))
    }

    /// The panel of a song that plays for the caller follows what they prefer.
    async fn show_choices(&self, caller: Caller) {
        if let Some(session) = self.session(caller.guild).await {
            // A closed session has no panel.
            let _ = session
                .run(move |state, _| state.choice_changed(caller.user))
                .await;
        }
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
                _ => return refuse(tr!("settings.vote_range")),
            },
            None => None,
        };
        let allowed = match invocation.text("allowed_channels") {
            Some(text) => match channels(text) {
                Some(ids) => Some(ids),
                None => return refuse(tr!("settings.channels_usage")),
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
        let music_only = invocation.boolean("music_only");
        let hints = invocation.boolean("hints");
        let compact = invocation.text("panel").map(|form| form == "compact");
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
                s.skip_segments = music_only.unwrap_or(s.skip_segments);
                s.hints = hints.unwrap_or(s.hints);
                s.compact_panel = compact.unwrap_or(s.compact_panel);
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
            self.switch_stay(caller, false).await?;
            return Ok(Reply::ok(tr!("settings.server_reset")));
        }
        self.services.store.reset_user_settings(caller.user).await?;
        self.show_choices(caller).await;
        Ok(Reply::ok(tr!("settings.your_reset")).private())
    }
}
