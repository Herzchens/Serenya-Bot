//! A user's set of active effects.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Category, Effect};

/// Slowest and fastest tempo, in hundredths of the normal speed.
pub const TEMPO_RANGE: std::ops::RangeInclusive<u16> = 10..=300;

/// Set of active effects. Serialises as a sequence of command keys, where
/// `tempo` carries its speed as `tempo=125`.
///
/// Invariants: every member is validated and no two members conflict.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Profile {
    bits: u64,
    /// Hundredths of the normal speed; zero unless `Tempo` is active.
    tempo: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileError {
    /// The effect is not available.
    Unvalidated(Effect),
    /// Enabling `effect` would require disabling `replaces`. Nothing changed;
    /// call [`Profile::replace`] after the user confirms.
    Conflict {
        effect: Effect,
        replaces: Vec<Effect>,
    },
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProfileError::Unvalidated(e) => write!(f, "effect `{}` is not available", e.key()),
            ProfileError::Conflict { effect, replaces } => {
                write!(f, "effect `{}` conflicts with", effect.key())?;
                for e in replaces {
                    write!(f, " `{}`", e.key())?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ProfileError {}

/// Result of [`Profile::toggle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Enabled,
    Disabled,
}

const fn bit(e: Effect) -> u64 {
    1 << (e as u32)
}

fn admitted(effect: Effect, experimental: bool) -> bool {
    effect.validated() || (experimental && effect.experimental())
}

impl Profile {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self, effect: Effect) -> bool {
        self.bits & bit(effect) != 0
    }

    pub fn is_empty(&self) -> bool {
        self.bits == 0
    }

    /// Active effects in canonical order.
    pub fn effects(&self) -> impl Iterator<Item = Effect> + '_ {
        Effect::ALL.into_iter().filter(|&e| self.is_active(e))
    }

    /// The speed factor of `Tempo`, if it is active.
    pub fn tempo(&self) -> Option<f64> {
        (self.tempo != 0).then(|| f64::from(self.tempo) / 100.0)
    }

    /// Sets `Tempo` to a speed in [`TEMPO_RANGE`]; 100 turns it off. Fails
    /// like [`on`](Self::on), also for a speed outside the range.
    pub fn set_tempo(&mut self, hundredths: u16) -> Result<(), ProfileError> {
        if !TEMPO_RANGE.contains(&hundredths) {
            return Err(ProfileError::Unvalidated(Effect::Tempo));
        }
        if hundredths == 100 {
            self.off(Effect::Tempo);
        } else {
            self.on(Effect::Tempo)?;
            self.tempo = hundredths;
        }
        Ok(())
    }

    /// The stored form of each active effect.
    pub fn keys(&self) -> impl Iterator<Item = String> + '_ {
        self.effects().map(|e| match e {
            Effect::Tempo => format!("{}={}", e.key(), self.tempo),
            _ => e.key().to_owned(),
        })
    }

    /// Active effects that `effect` would replace.
    pub fn conflicts(&self, effect: Effect) -> Vec<Effect> {
        self.effects()
            .filter(|&a| a.conflicts_with(effect))
            .collect()
    }

    /// Sum of the cost units of the active effects.
    pub fn cost_units(&self) -> u32 {
        self.effects().map(Effect::cost_units).sum()
    }

    /// Enables an effect. Returns `false` if it was already active. Fails
    /// without changing anything on conflicts.
    pub fn on(&mut self, effect: Effect) -> Result<bool, ProfileError> {
        self.enable(effect, false)
    }

    /// Like [`on`](Self::on); with `experimental` the host also admits effects
    /// that are [experimental](Effect::experimental).
    pub fn enable(&mut self, effect: Effect, experimental: bool) -> Result<bool, ProfileError> {
        if !admitted(effect, experimental) {
            return Err(ProfileError::Unvalidated(effect));
        }
        if self.is_active(effect) {
            return Ok(false);
        }
        let replaces = self.conflicts(effect);
        if !replaces.is_empty() {
            return Err(ProfileError::Conflict { effect, replaces });
        }
        self.insert(effect);
        Ok(true)
    }

    /// Disables an effect. Returns `true` if it was active.
    pub fn off(&mut self, effect: Effect) -> bool {
        let was = self.is_active(effect);
        self.bits &= !bit(effect);
        if effect == Effect::Tempo {
            self.tempo = 0;
        }
        was
    }

    pub fn toggle(&mut self, effect: Effect) -> Result<Toggle, ProfileError> {
        if self.off(effect) {
            Ok(Toggle::Disabled)
        } else {
            self.on(effect)?;
            Ok(Toggle::Enabled)
        }
    }

    /// Enables an effect, removing the effects it conflicts with, and returns
    /// them. Use only after explicit user confirmation.
    pub fn replace(&mut self, effect: Effect) -> Result<Vec<Effect>, ProfileError> {
        self.replace_with(effect, false)
    }

    /// [`replace`](Self::replace) with the choice of [`enable`](Self::enable).
    pub fn replace_with(
        &mut self,
        effect: Effect,
        experimental: bool,
    ) -> Result<Vec<Effect>, ProfileError> {
        if !admitted(effect, experimental) {
            return Err(ProfileError::Unvalidated(effect));
        }
        let removed = self.conflicts(effect);
        for &e in &removed {
            self.off(e);
        }
        if !self.is_active(effect) {
            self.insert(effect);
        }
        Ok(removed)
    }

    fn insert(&mut self, effect: Effect) {
        self.bits |= bit(effect);
        if effect == Effect::Tempo {
            self.tempo = (crate::calibration::speed::TEMPO * 100.0).round() as u16;
        }
    }

    /// Reads stored keys. Unknown and unavailable ones are ignored; of two
    /// conflicting effects the earlier one wins.
    pub fn from_keys<S: AsRef<str>>(keys: &[S], experimental: bool) -> Profile {
        let mut profile = Profile::new();
        for key in keys.iter().map(AsRef::as_ref) {
            let (name, value) = match key.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (key, None),
            };
            let Some(effect) = Effect::from_key(name) else {
                continue;
            };
            // Rejected entries are intentionally left out; see above.
            match value {
                None => {
                    let _ = profile.enable(effect, experimental);
                }
                Some(value) => {
                    if effect == Effect::Tempo
                        && let Ok(hundredths) = value.parse()
                        && !profile.is_active(effect)
                    {
                        let _ = profile.set_tempo(hundredths);
                    }
                }
            }
        }
        profile
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Removes the effects listed under one category.
    pub fn reset_category(&mut self, category: Category) {
        for e in Effect::ALL {
            if e.category() == category {
                self.off(e);
            }
        }
    }
}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set()
            .entries(self.effects().map(Effect::key))
            .finish()
    }
}

impl Serialize for Profile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.keys())
    }
}

impl<'de> Deserialize<'de> for Profile {
    /// Unknown and unavailable keys are ignored. If stored data contains
    /// conflicting effects, the earlier entry wins and later ones are skipped.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let keys = Vec::<String>::deserialize(deserializer)?;
        Ok(Profile::from_keys(&keys, false))
    }
}
