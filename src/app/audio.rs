//! Per-user filter profiles and output quality.

use crate::tr;
use serenya_dsp::{Category, Effect, MAX_VOLUME, Profile, ProfileError, TEMPO_RANGE};
use serenya_store::Quality;

use super::{App, Caller, Failed, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::ui::events::Event;
use crate::ui::reply::{Button, ButtonStyle, Reply, Row, Tone};

pub(super) fn category(name: &str) -> Option<Category> {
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

fn toggle(profile: &mut Profile, effect: Effect) -> Result<(), ProfileError> {
    if !profile.off(effect) {
        profile.on(effect)?;
    }
    Ok(())
}

fn describe(profile: &Profile) -> String {
    let names = labels(profile);
    if names.is_empty() {
        tr!("filters.none")
    } else {
        tr!("filters.active", names = names.join(", "))
    }
}

/// The playback speed, when it is not the normal one.
pub(super) fn speed(profile: &Profile) -> Option<String> {
    profile.tempo().map(|speed| format!("{speed:.2}"))
}

/// Active effects as people read them.
pub(super) fn labels(profile: &Profile) -> Vec<String> {
    profile
        .effects()
        .map(|effect| match (effect, profile.tempo()) {
            (Effect::Tempo, Some(tempo)) => format!("tempo {tempo}x"),
            _ => effect.key().to_owned(),
        })
        .collect()
}

/// A typed tempo in hundredths, if it is a speed the bot offers.
pub(super) fn tempo(text: &str) -> Option<u16> {
    let text = text.strip_suffix('x').unwrap_or(text).replace(',', ".");
    let hundredths = (text.parse::<f64>().ok()? * 100.0).round();
    let range = f64::from(*TEMPO_RANGE.start())..=f64::from(*TEMPO_RANGE.end());
    // The range excludes NaN and the infinities.
    range.contains(&hundredths).then_some(hundredths as u16)
}

/// `target` is what the button replaces with: an effect, or `tempo=125`.
fn conflict(target: &str, effect: Effect, others: &[&str]) -> Reply {
    Reply::warn(tr!(
        "filters.conflict",
        effect = effect.key(),
        others = others.join(", ")
    ))
    .row(Row::Buttons(vec![Button::new(
        format!("replace:{target}"),
        tr!("filters.replace"),
        ButtonStyle::Primary,
    )]))
    .private()
}

impl App {
    pub(super) fn effect(&self, key: &str) -> Result<Effect, Failed> {
        let config = self.config();
        if !config.features.dsp {
            return refuse(tr!("filters.off"));
        }
        let Some(effect) = Effect::from_key(key) else {
            return refuse(tr!("filters.unknown_effect", effect = key.escape_default()));
        };
        if !config.features.effect_allowed(effect.key()) {
            return refuse(tr!("filters.effect_off", effect = effect.key()));
        }
        Ok(effect)
    }

    pub(super) async fn stored_profile(&self, user: u64) -> Result<Profile, Failed> {
        let settings = self.services.store.user_settings(user).await?;
        Ok(crate::player::stored_profile(
            settings.filter_profile.as_deref(),
        ))
    }

    /// Persists the profile and applies it if the caller owns what plays.
    pub(super) async fn save_profile(
        &self,
        caller: Caller,
        profile: Profile,
    ) -> Result<(), Failed> {
        // Refuse what the host could not process rather than downgrade later.
        let capacity = self.services.budget.capacity();
        if profile.cost_units() > capacity {
            return refuse(tr!("filters.too_heavy"));
        }
        let json = serde_json::to_string(&profile)?;
        let stored = (!profile.is_empty()).then_some(json);
        self.services
            .store
            .set_filter_profile(caller.user, stored)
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
            return refuse(tr!(
                "filters.wrong_group",
                effect = effect.key(),
                group = group
            ));
        }
        if effect == Effect::Tempo {
            return self.set_tempo(caller, invocation.text("mode")).await;
        }
        let mut profile = self.stored_profile(caller.user).await?;
        let changed = match invocation.text("mode") {
            Some("on") => profile.on(effect).map(|_| ()),
            Some("off") => {
                profile.off(effect);
                Ok(())
            }
            None | Some("toggle") => toggle(&mut profile, effect),
            Some(_) => return refuse(tr!("filters.bad_mode")),
        };
        match changed {
            Ok(()) => {
                self.save_profile(caller, profile).await?;
                Ok(Reply::ok(describe(&profile)).private())
            }
            Err(ProfileError::Conflict { replaces, .. }) => {
                let others: Vec<&str> = replaces.iter().map(|e| e.key()).collect();
                Ok(conflict(effect.key(), effect, &others))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// `tempo` is a speed rather than a switch: without one it is normal.
    async fn set_tempo(&self, caller: Caller, asked: Option<&str>) -> Outcome {
        let hundredths = match asked {
            None | Some("off") => 100,
            Some(text) => match tempo(text) {
                Some(hundredths) => hundredths,
                None => return refuse(tr!("filters.bad_tempo")),
            },
        };
        let mut profile = self.stored_profile(caller.user).await?;
        match profile.set_tempo(hundredths) {
            Ok(()) => {
                self.save_profile(caller, profile).await?;
                Ok(Reply::ok(describe(&profile)).private())
            }
            Err(ProfileError::Conflict { replaces, .. }) => {
                let others: Vec<&str> = replaces.iter().map(|e| e.key()).collect();
                let target = format!("tempo={hundredths}");
                Ok(conflict(&target, Effect::Tempo, &others))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// The confirmation button of a conflict. It only changes the clicker's
    /// own profile.
    pub(super) async fn replace_filter(&self, caller: Caller, key: &str) -> Outcome {
        let (name, value) = match key.split_once('=') {
            Some((name, value)) => (name, value.parse::<u16>().ok()),
            None => (key, None),
        };
        let effect = self.effect(name)?;
        let mut profile = self.stored_profile(caller.user).await?;
        profile.replace(effect);
        if effect == Effect::Tempo
            && let Some(hundredths) = value
        {
            profile.set_tempo(hundredths)?;
        }
        self.save_profile(caller, profile).await?;
        Ok(Reply::ok(describe(&profile)).private().spending())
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

    /// The volume of everything the bot plays in the server.
    pub(super) async fn volume(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let asked = match invocation.integer("percent") {
            None => None,
            Some(percent) => match u16::try_from(percent) {
                Ok(percent) if percent <= MAX_VOLUME => Some(percent),
                _ => return refuse(tr!("volume.out_of_range", most = MAX_VOLUME)),
            },
        };
        let percent = self
            .control(caller, move |state, actor, _| {
                if let Some(percent) = asked {
                    state.set_volume(actor, percent)?;
                }
                Ok(state.volume())
            })
            .await?;
        let mut body = tr!("body.volume", percent = percent);
        if percent > 100 {
            body.push_str(&tr!("volume.loud"));
        }
        Ok(Event::Filters.card(body).toned(Tone::Success))
    }

    pub(super) async fn quality(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let Some(preset) = invocation.text("preset") else {
            let user = self.services.store.user_settings(caller.user).await?;
            let guild = self.services.store.guild_settings(caller.guild).await?;
            let quality = user
                .quality
                .or(guild.default_quality)
                .unwrap_or(self.services.default_quality);
            return Ok(Reply::info(tr!(
                "quality.current",
                preset = quality.key(),
                kbps = quality.bitrate_kbps()
            ))
            .private());
        };
        let quality: Quality = preset.parse()?;
        self.services
            .store
            .update_user_settings(caller.user, move |s| s.quality = Some(quality))
            .await?;
        if let Some(session) = self.session(caller.guild).await {
            session
                .run(move |state, _| state.choice_changed(caller.user))
                .await?;
        }
        Ok(Reply::ok(tr!(
            "quality.set",
            preset = quality.key(),
            kbps = quality.bitrate_kbps()
        ))
        .private())
    }
}
