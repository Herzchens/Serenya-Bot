//! A user's set of active effects.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Category, Effect};

/// Slowest and fastest tempo, in hundredths of the normal speed.
pub const TEMPO_RANGE: std::ops::RangeInclusive<u16> = 10..=300;

/// Loudest volume, in percent of what the source has.
pub const MAX_VOLUME: u16 = 1000;

/// Set of active effects. Serialises as a sequence of command keys, where
/// `tempo` carries its speed as `tempo=125`.
///
/// The volume belongs to whoever plays rather than to a user: it is neither an
/// effect nor stored.
///
/// Invariant: no two members conflict.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    bits: u64,
    /// Hundredths of the normal speed; zero unless `Tempo` is active.
    tempo: u16,
    /// Percent.
    volume: u16,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            bits: 0,
            tempo: 0,
            volume: 100,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileError {
    /// A speed outside [`TEMPO_RANGE`].
    Tempo(u16),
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
            ProfileError::Tempo(hundredths) => write!(f, "tempo {hundredths} % is out of range"),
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

    /// Whether it leaves the sound as it is.
    pub fn is_empty(&self) -> bool {
        self.bits == 0 && self.volume == 100
    }

    /// The same effects at `percent` of the volume, at most [`MAX_VOLUME`].
    pub fn at_volume(self, percent: u16) -> Self {
        Self {
            volume: percent.min(MAX_VOLUME),
            ..self
        }
    }

    /// The volume in percent.
    pub fn volume(&self) -> u16 {
        self.volume
    }

    /// Active effects in canonical order.
    pub fn effects(&self) -> impl Iterator<Item = Effect> + '_ {
        Effect::ALL.into_iter().filter(|&e| self.is_active(e))
    }

    /// Whether nobody hears that everything starts anew within a track where
    /// this changes to `next`. What only one of them has changes anyway.
    pub fn restarts_unheard(&self, next: &Profile) -> bool {
        !self
            .effects()
            .any(|effect| effect.remembers() && next.is_active(effect))
    }

    /// The speed factor of `Tempo`, if it is active.
    pub fn tempo(&self) -> Option<f64> {
        (self.tempo != 0).then(|| f64::from(self.tempo) / 100.0)
    }

    /// How fast the track plays: source frames per output frame.
    pub fn speed(&self) -> f64 {
        use crate::calibration::speed as cal;
        let ratio = |(num, den): (u32, u32)| f64::from(num) / f64::from(den);
        let preset = self.effects().find_map(|e| match e {
            Effect::Nightcore => Some(ratio(cal::NIGHTCORE)),
            Effect::Daycore => Some(ratio(cal::DAYCORE)),
            Effect::Slowed | Effect::SlowedReverb => Some(cal::SLOWED),
            Effect::SuperSlowed => Some(cal::SUPER_SLOWED),
            Effect::SpedUp => Some(cal::SPED_UP),
            _ => None,
        });
        self.tempo().or(preset).unwrap_or(1.0)
    }

    /// Sets `Tempo` to a speed in [`TEMPO_RANGE`]; 100 turns it off. Fails
    /// like [`on`](Self::on), also for a speed outside the range.
    pub fn set_tempo(&mut self, hundredths: u16) -> Result<(), ProfileError> {
        if !TEMPO_RANGE.contains(&hundredths) {
            return Err(ProfileError::Tempo(hundredths));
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
    pub fn replace(&mut self, effect: Effect) -> Vec<Effect> {
        let removed = self.conflicts(effect);
        for &e in &removed {
            self.off(e);
        }
        if !self.is_active(effect) {
            self.insert(effect);
        }
        removed
    }

    fn insert(&mut self, effect: Effect) {
        self.bits |= bit(effect);
        if effect == Effect::Tempo {
            self.tempo = (crate::calibration::speed::TEMPO * 100.0).round() as u16;
        }
    }

    /// Reads stored keys. Unknown ones are ignored; of two
    /// conflicting effects the earlier one wins.
    pub fn from_keys<S: AsRef<str>>(keys: &[S]) -> Profile {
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
                    let _ = profile.on(effect);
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
        Ok(Profile::from_keys(&keys))
    }
}
