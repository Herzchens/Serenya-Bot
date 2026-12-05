//! Per-user filter profiles and output quality.

use serenya_dsp::{Category, Effect, Profile, ProfileError};
use serenya_store::Quality;

use super::{App, Caller, Failed, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::commands::registry::FILTERS;
use crate::ui::reply::{Button, ButtonStyle, Choice, Reply, Row};

fn category(name: &str) -> Option<Category> {
    Some(match name {
        "spatial" => Category::Spatial,
        "enhanced" => Category::Enhanced,
        "reverb" => Category::Reverb,
        "stereo" => Category::Stereo,
        "speed" => Category::Speed,
        "transition" => Category::Transition,
        _ => return None,
    })
}

fn toggle(profile: &mut Profile, effect: Effect, experimental: bool) -> Result<(), ProfileError> {
    if !profile.off(effect) {
        profile.enable(effect, experimental)?;
    }
    Ok(())
}

fn describe(profile: &Profile) -> String {
    let names: Vec<&str> = profile.effects().map(Effect::key).collect();
    if names.is_empty() {
        "No filters active.".to_owned()
    } else {
        format!("Active: {}.", names.join(", "))
    }
}

fn conflict(effect: Effect, others: &[&str]) -> Reply {
    Reply::warn(format!(
        "`{}` cannot be combined with {}. Replace?",
        effect.key(),
        others.join(", ")
    ))
    .row(Row::Buttons(vec![Button::new(
        format!("replace:{}", effect.key()),
        "Replace",
        ButtonStyle::Primary,
    )]))
    .private()
}

impl App {
    fn effect(&self, key: &str) -> Result<Effect, Failed> {
        let config = self.config();
        if !config.features.dsp {
            return refuse("Filters are disabled on this bot.");
        }
        let Some(effect) = Effect::from_key(key) else {
            return refuse(format!("Unknown effect `{}`.", key.escape_default()));
        };
        let experimental = config.features.smart_mix_experimental && effect.experimental();
        if !effect.validated() && !experimental {
            return refuse(format!("`{}` is not available yet.", effect.key()));
        }
        if !config.features.effect_allowed(effect.key()) {
            return refuse(format!("`{}` is disabled on this bot.", effect.key()));
        }
        Ok(effect)
    }

    async fn stored_profile(&self, user: u64) -> Result<Profile, Failed> {
        let settings = self.services.store.user_settings(user).await?;
        Ok(crate::player::stored_profile(
            settings.filter_profile.as_deref(),
            self.services.smart_mix,
        ))
    }

    /// Persists the profile and applies it if the caller owns what plays.
    async fn save_profile(&self, caller: Caller, profile: Profile) -> Result<(), Failed> {
        // Refuse what the host could not process rather than downgrade later.
        let capacity = self.services.budget.capacity();
        if profile.cost_units() > capacity {
            return refuse("That combination is more than this host can process.");
        }
        let json = serde_json::to_string(&profile)?;
        let stored = (!profile.is_empty()).then_some(json);
        self.services
            .store
            .update_user_settings(caller.user, move |s| s.filter_profile = stored)
            .await?;
        if let Some(session) = self.session(caller.guild).await {
            session
                .run(move |state, _| state.filters_changed(caller.user))
                .await?;
        }
        Ok(())
    }

    pub(super) async fn filter(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let group = invocation.command.sub().unwrap_or_default();
        let effect = self.effect(invocation.text("effect").unwrap_or_default())?;
        if category(group) != Some(effect.category()) {
            return refuse(format!("`{}` is not a {group} effect.", effect.key()));
        }
        let mut profile = self.stored_profile(caller.user).await?;
        let experimental = self.services.smart_mix;
        let changed = match invocation.text("mode") {
            Some("on") => profile.enable(effect, experimental).map(|_| ()),
            Some("off") => {
                profile.off(effect);
                Ok(())
            }
            _ => toggle(&mut profile, effect, experimental),
        };
        match changed {
            Ok(()) => {
                self.save_profile(caller, profile).await?;
                Ok(Reply::ok(describe(&profile)).private())
            }
            Err(ProfileError::Conflict { replaces, .. }) => {
                let others: Vec<&str> = replaces.iter().map(|e| e.key()).collect();
                Ok(conflict(effect, &others))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// One button per effect category.
    pub(super) async fn filter_panel(&self, caller: Caller) -> Outcome {
        if !self.config().features.dsp {
            return refuse("Filters are disabled on this bot.");
        }
        let profile = self.stored_profile(caller.user).await?;
        let buttons: Vec<Button> = FILTERS
            .iter()
            .map(|(name, _)| Button::new(format!("panel:{name}"), *name, ButtonStyle::Secondary))
            .collect();
        let mut reply = Reply::info(describe(&profile)).title("Filters").private();
        for row in buttons.chunks(3) {
            reply = reply.row(Row::Buttons(row.to_vec()));
        }
        Ok(reply.row(Row::Buttons(vec![Button::new(
            "panel:reset",
            "Reset all",
            ButtonStyle::Danger,
        )])))
    }

    /// The panel's button; it only changes the clicker's own profile.
    pub(super) async fn reset_all_filters(&self, caller: Caller) -> Outcome {
        let mut profile = self.stored_profile(caller.user).await?;
        profile.reset();
        self.save_profile(caller, profile).await?;
        Ok(Reply::ok(describe(&profile)).private())
    }

    /// The effects of one category that this bot offers.
    pub(super) async fn filter_menu(&self, caller: Caller, name: &str) -> Outcome {
        let Some((_, effects)) = FILTERS.iter().find(|(category, _)| *category == name) else {
            return refuse("Unknown filter category.");
        };
        let profile = self.stored_profile(caller.user).await?;
        let choices: Vec<Choice> = effects
            .iter()
            .filter_map(|key| self.effect(key).ok())
            .map(|effect| Choice {
                value: effect.key().into(),
                label: effect.key().into(),
                selected: profile.effects().any(|active| active == effect),
            })
            .collect();
        if choices.is_empty() {
            return Ok(Reply::warn("No filters of this kind are available.").private());
        }
        Ok(Reply::info(describe(&profile))
            .title(format!("Filters: {name}"))
            .row(Row::Select {
                action: format!("toggle:{name}"),
                placeholder: "Turn an effect on or off".into(),
                choices,
            })
            .private())
    }

    /// A pick from [`Self::filter_menu`]; it changes the clicker's own profile.
    pub(super) async fn toggle_selected(&self, caller: Caller, values: &[String]) -> Outcome {
        let effect = self.effect(values.first().map_or("", String::as_str))?;
        let mut profile = self.stored_profile(caller.user).await?;
        match toggle(&mut profile, effect, self.services.smart_mix) {
            Ok(()) => {
                self.save_profile(caller, profile).await?;
                Ok(Reply::ok(describe(&profile)).private())
            }
            Err(ProfileError::Conflict { replaces, .. }) => {
                let others: Vec<&str> = replaces.iter().map(|e| e.key()).collect();
                Ok(conflict(effect, &others))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// The confirmation button of a conflict. It only changes the clicker's
    /// own profile.
    pub(super) async fn replace_filter(&self, caller: Caller, key: &str) -> Outcome {
        let effect = self.effect(key)?;
        let mut profile = self.stored_profile(caller.user).await?;
        profile.replace_with(effect, self.services.smart_mix)?;
        self.save_profile(caller, profile).await?;
        Ok(Reply::ok(describe(&profile)).private())
    }

    pub(super) async fn reset_filters(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let mut profile = self.stored_profile(caller.user).await?;
        match invocation.text("category").and_then(category) {
            Some(only) => profile.reset_category(only),
            None => profile.reset(),
        }
        self.save_profile(caller, profile).await?;
        Ok(Reply::ok(describe(&profile)).private())
    }

    pub(super) async fn quality(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let Some(preset) = invocation.text("preset") else {
            let user = self.services.store.user_settings(caller.user).await?;
            let guild = self.services.store.guild_settings(caller.guild).await?;
            let quality = user
                .quality
                .or(guild.default_quality)
                .unwrap_or(self.services.default_quality);
            return Ok(Reply::info(format!(
                "Quality: {} ({} kbps).",
                quality.key(),
                quality.bitrate_kbps()
            ))
            .private());
        };
        let quality: Quality = preset.parse()?;
        self.services
            .store
            .update_user_settings(caller.user, move |s| s.quality = Some(quality))
            .await?;
        Ok(Reply::ok(format!(
            "Quality set to {} ({} kbps). It applies from the next track you own.",
            quality.key(),
            quality.bitrate_kbps()
        ))
        .private())
    }
}
