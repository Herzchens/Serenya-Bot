//! The panel of `/filter panel`: one message that shows what is on and changes
//! it. It only ever touches the profile of whoever uses it.

use serenya_dsp::{Category, Effect, Profile, ProfileError};

use super::audio::{category, speed, tempo};
use super::{App, Caller, Failed, Outcome, refuse, warn};
use crate::commands::registry::FILTERS;
use crate::tr;
use crate::ui::events::Event;
use crate::ui::reply::{Button, ButtonStyle, Choice, Modal, Reply, Row, SEPARATOR, Tone};

fn category_name(category: Category) -> String {
    match category {
        Category::Spatial => tr!("filters.category_spatial"),
        Category::Enhanced => tr!("filters.category_enhanced"),
        Category::Reverb => tr!("filters.category_reverb"),
        Category::Stereo => tr!("filters.category_stereo"),
        Category::Speed => tr!("filters.category_speed"),
        Category::Transition => tr!("filters.category_transition"),
    }
}

fn effect_name(profile: &Profile, effect: Effect) -> String {
    match speed(profile) {
        Some(speed) if effect == Effect::Tempo => format!("{} {speed}x", effect.display_name()),
        _ => effect.display_name().to_owned(),
    }
}

fn active(profile: &Profile, category: Category) -> Vec<Effect> {
    profile
        .effects()
        .filter(|e| e.category() == category)
        .collect()
}

/// How many of `left` can be on at once, together with `chosen`.
fn together(chosen: &[Effect], left: &[Effect]) -> usize {
    let Some((next, left)) = left.split_first() else {
        return chosen.len();
    };
    let without = together(chosen, left);
    if chosen.iter().any(|e| e.conflicts_with(*next)) {
        return without;
    }
    without.max(together(&[chosen, &[*next]].concat(), left))
}

/// Within one category a new choice takes the place of what it excludes.
fn make_room(profile: &mut Profile, effect: Effect) {
    for other in profile.conflicts(effect) {
        if other.category() == effect.category() {
            profile.off(other);
        }
    }
}

fn ask_tempo() -> Reply {
    let mut ask = Reply::info("").private();
    ask.modal = Some(Modal {
        id: "modal:tempo".into(),
        title: tr!("filters.tempo_title"),
        label: tr!("filters.tempo_label"),
    });
    ask
}

fn cancel(category: Category) -> Button {
    let back = format!("filters:view:{}", category.key());
    Button::new(back, tr!("cancel"), ButtonStyle::Secondary)
}

impl App {
    pub(super) async fn filter_panel(&self, caller: Caller) -> Outcome {
        if !self.config().features.dsp {
            return refuse(tr!("filters.off"));
        }
        let profile = self.stored_profile(caller.user).await?;
        let shown = profile.effects().next().map(Effect::category);
        self.panel_of(&profile, shown.unwrap_or(Category::Spatial))
    }

    /// The effects of one category that this bot offers.
    fn offered(&self, category: Category) -> Vec<Effect> {
        let keys = FILTERS.iter().find(|(name, _)| *name == category.key());
        let keys = keys.map_or(&[][..], |(_, effects)| effects);
        keys.iter().filter_map(|k| self.effect(k).ok()).collect()
    }

    fn panel_of(&self, profile: &Profile, shown: Category) -> Outcome {
        let lines: Vec<String> = Category::ALL
            .into_iter()
            .filter_map(|category| {
                let names: Vec<String> = active(profile, category)
                    .into_iter()
                    .map(|e| effect_name(profile, e))
                    .collect();
                (!names.is_empty())
                    .then(|| format!("{} · {}", category_name(category), names.join(", ")))
            })
            .collect();
        let count = profile.effects().count();
        let summary = if count == 0 {
            tr!("filters.original")
        } else {
            let heading = tr!("filters.active_count", count = count);
            format!("**{heading}**\n{}", lines.join("\n"))
        };
        let categories = Category::ALL
            .into_iter()
            .filter(|c| *c == shown || !self.offered(*c).is_empty())
            .map(|category| {
                let name = category_name(category);
                let on = active(profile, category).len();
                Choice {
                    value: category.key().into(),
                    label: if on == 0 {
                        name
                    } else {
                        tr!("filters.category_active", name = name, count = on)
                    },
                    selected: category == shown,
                    emoji: None,
                }
            })
            .collect();
        let mut reply = Event::Filters
            .card(format!("{}{SEPARATOR}{summary}", tr!("filters.intro")))
            .footer(tr!("filters.scope"))
            .private()
            .row(Row::Select {
                action: "filters:show".into(),
                placeholder: tr!("filters.pick_category"),
                choices: categories,
            });

        let offered = self.offered(shown);
        if !offered.is_empty() {
            let choices = offered.iter().map(|effect| Choice {
                value: effect.key().into(),
                label: effect_name(profile, *effect),
                selected: profile.is_active(*effect),
                emoji: None,
            });
            reply = reply.row(Row::Toggles {
                action: format!("filters:set:{}", shown.key()),
                placeholder: tr!("filters.pick_effect", name = category_name(shown)),
                choices: choices.collect(),
                most: together(&[], &offered),
            });
        }

        let mut buttons = Vec::new();
        if offered.contains(&Effect::Tempo) {
            let label = tr!("filters.set_speed");
            buttons.push(Button::new("filters:speed", label, ButtonStyle::Secondary));
        }
        if !active(profile, shown).is_empty() {
            buttons.push(Button::new(
                format!("filters:reset:{}", shown.key()),
                tr!("filters.reset_category", name = category_name(shown)),
                ButtonStyle::Secondary,
            ));
        }
        if count > 0 {
            buttons.push(Button::new(
                format!("filters:ask:{}", shown.key()),
                tr!("filters.reset_all"),
                ButtonStyle::Danger,
            ));
        }
        if !buttons.is_empty() {
            reply = reply.row(Row::Buttons(buttons));
        }
        Ok(reply)
    }

    /// A menu or button of the panel, which then shows the outcome itself.
    pub(super) async fn filter_action(
        &self,
        caller: Caller,
        action: &str,
        values: &[String],
    ) -> Outcome {
        let mut words = action.splitn(3, ':');
        let what = words.next().unwrap_or_default();
        let named = words.next().or(values.first().map(String::as_str));
        if what == "speed" {
            self.effect(Effect::Tempo.key())?;
            return Ok(ask_tempo());
        }
        let Some(shown) = named.and_then(category) else {
            return warn(Event::Expired, tr!("body.expired"));
        };
        if !self.config().features.dsp {
            return refuse(tr!("filters.off"));
        }
        let mut profile = self.stored_profile(caller.user).await?;
        match (what, words.next()) {
            ("show" | "view", _) => {}
            ("set", _) => {
                let mut wanted = Vec::new();
                for key in values {
                    let effect = self.effect(key)?;
                    if effect.category() == shown {
                        wanted.push(effect);
                    }
                }
                for effect in active(&profile, shown) {
                    if !wanted.contains(&effect) {
                        profile.off(effect);
                    }
                }
                wanted.retain(|e| !profile.is_active(*e));
                // A menu cannot take a number, so that is asked for at the end.
                let tempo = wanted.contains(&Effect::Tempo);
                wanted.retain(|e| *e != Effect::Tempo);
                for effect in wanted {
                    make_room(&mut profile, effect);
                    if let Err(error) = profile.on(effect) {
                        return clash(effect.key(), effect, shown, error);
                    }
                }
                self.save_profile(caller, profile).await?;
                if tempo {
                    return Ok(ask_tempo());
                }
            }
            ("replace", Some(target)) => {
                let (key, speed) = match target.split_once('=') {
                    Some((key, speed)) => (key, Some(speed.parse::<u16>()?)),
                    None => (target, None),
                };
                profile.replace(self.effect(key)?);
                if let Some(speed) = speed {
                    profile.set_tempo(speed)?;
                }
                self.save_profile(caller, profile).await?;
            }
            ("reset", _) => {
                profile.reset_category(shown);
                self.save_profile(caller, profile).await?;
            }
            ("ask", _) => {
                let count = profile.effects().count();
                return Ok(Event::FilterReset
                    .card(tr!("filters.reset_ask", count = count))
                    .toned(Tone::Warning)
                    .private()
                    .row(Row::Buttons(vec![
                        Button::new(
                            format!("filters:clear:{}", shown.key()),
                            tr!("filters.reset_all"),
                            ButtonStyle::Danger,
                        ),
                        cancel(shown),
                    ]))
                    .in_place());
            }
            ("clear", _) => {
                profile.reset();
                self.save_profile(caller, profile).await?;
            }
            _ => return warn(Event::Expired, tr!("body.expired")),
        }
        Ok(self.panel_of(&profile, shown)?.in_place())
    }

    /// The speed typed into the form of the panel.
    pub(super) async fn tempo_typed(&self, caller: Caller, values: &[String]) -> Outcome {
        self.effect(Effect::Tempo.key())?;
        let Some(speed) = values.first().and_then(|v| tempo(v.trim())) else {
            // Drawn again as well: Discord keeps the tempo picked, and says
            // nothing when it is picked a second time.
            let profile = self.stored_profile(caller.user).await?;
            let said = Failed(tr!("filters.bad_speed"), Event::BadInput, Vec::new());
            let panel = self.panel_of(&profile, Category::Speed)?.in_place();
            return Ok(panel.aside(Self::dress("filters", said.reply()).private()));
        };
        let mut profile = self.stored_profile(caller.user).await?;
        make_room(&mut profile, Effect::Tempo);
        if let Err(error) = profile.set_tempo(speed) {
            let target = format!("{}={speed}", Effect::Tempo.key());
            return clash(&target, Effect::Tempo, Category::Speed, error);
        }
        self.save_profile(caller, profile).await?;
        Ok(self.panel_of(&profile, Category::Speed)?.in_place())
    }
}

/// Asks before an effect replaces some of another category. `target` is the
/// effect, or `tempo=125`.
fn clash(target: &str, effect: Effect, shown: Category, error: ProfileError) -> Outcome {
    let ProfileError::Conflict { replaces, .. } = error else {
        return Err(error.into());
    };
    let others: Vec<&str> = replaces.iter().map(|e| e.display_name()).collect();
    Ok(Event::Filters
        .card(tr!(
            "filters.clash",
            effect = effect.display_name(),
            others = others.join(", ")
        ))
        .title(tr!("filters.clash_title"))
        .toned(Tone::Warning)
        .private()
        .row(Row::Buttons(vec![
            Button::new(
                format!("filters:replace:{}:{target}", shown.key()),
                tr!("filters.replace"),
                ButtonStyle::Primary,
            ),
            cancel(shown),
        ]))
        .in_place())
}
