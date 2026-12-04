//! A user's set of active effects.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Category, Effect};

/// Set of active effects. Serialises as a sequence of command keys.
///
/// Invariants: every member is validated and no two members conflict.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Profile {
    bits: u64,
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
        if !effect.validated() {
            return Err(ProfileError::Unvalidated(effect));
        }
        if self.is_active(effect) {
            return Ok(false);
        }
        let replaces = self.conflicts(effect);
        if !replaces.is_empty() {
            return Err(ProfileError::Conflict { effect, replaces });
        }
        self.bits |= bit(effect);
        Ok(true)
    }

    /// Disables an effect. Returns `true` if it was active.
    pub fn off(&mut self, effect: Effect) -> bool {
        let was = self.is_active(effect);
        self.bits &= !bit(effect);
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
        if !effect.validated() {
            return Err(ProfileError::Unvalidated(effect));
        }
        let removed = self.conflicts(effect);
        for &e in &removed {
            self.off(e);
        }
        self.bits |= bit(effect);
        Ok(removed)
    }

    pub fn reset(&mut self) {
        self.bits = 0;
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
        serializer.collect_seq(self.effects().map(Effect::key))
    }
}

impl<'de> Deserialize<'de> for Profile {
    /// Unknown and unavailable keys are ignored. If stored data contains
    /// conflicting effects, the earlier entry wins and later ones are skipped.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let keys = Vec::<String>::deserialize(deserializer)?;
        let mut profile = Profile::new();
        for effect in keys.iter().filter_map(|k| Effect::from_key(k)) {
            // Rejected entries are intentionally left out; see the doc comment.
            let _ = profile.on(effect);
        }
        Ok(profile)
    }
}
