//! What the bot can do besides playing, told now and then under the
//! announcement of a song. It is said nowhere else, so only those who use the
//! bot read it, and where they use it.

use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use serenya_store::config::Config;

use super::{Profile, Services, transition::transition_of};
use crate::tr;

/// The announcement of a session that carries its first hint, and how many
/// follow until the next one.
const FIRST: u64 = 3;
const EVERY: u64 = 10;

/// What the hints need to know of the configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Told {
    /// `None` when only slash commands work.
    pub prefix: Option<String>,
    pub autoplay: bool,
}

impl Told {
    pub fn from_config(config: &Config) -> Self {
        let bot = &config.bot;
        Self {
            prefix: bot.prefix_enabled.then(|| bot.prefix.clone()),
            autoplay: config.features.autoplay,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hint {
    SmartMix,
    Filters,
    Autoplay,
    Lyrics,
    History,
    Sleep,
}

const HINTS: [Hint; 6] = [
    Hint::SmartMix,
    Hint::Autoplay,
    Hint::Filters,
    Hint::History,
    Hint::Lyrics,
    Hint::Sleep,
];

impl Hint {
    /// The command and its options by name.
    fn command(self) -> (&'static str, &'static [(&'static str, &'static str)]) {
        match self {
            Self::SmartMix => ("filter transition", &[("effect", "smart-mix")]),
            Self::Filters => ("filter panel", &[]),
            Self::Autoplay => ("autoplay", &[("mode", "on")]),
            Self::Lyrics => ("lyrics", &[]),
            Self::History => ("history show", &[]),
            Self::Sleep => ("sleep set", &[("amount", "30"), ("unit", "minute")]),
        }
    }

    /// The command as it is typed.
    fn typed(self, prefix: Option<&str>) -> String {
        let (path, options) = self.command();
        let mut typed = format!("{}{path}", prefix.unwrap_or("/"));
        for (name, value) in options {
            typed.push(' ');
            if prefix.is_none() {
                typed.push_str(name);
                typed.push(':');
            }
            typed.push_str(value);
        }
        typed
    }

    fn text(self, prefix: Option<&str>) -> String {
        let command = self.typed(prefix);
        match self {
            Self::SmartMix => tr!("hint.smart_mix", command = command),
            Self::Filters => tr!("hint.filters", command = command),
            Self::Autoplay => tr!("hint.autoplay", command = command),
            Self::Lyrics => tr!("hint.lyrics", command = command),
            Self::History => tr!("hint.history", command = command),
            Self::Sleep => tr!("hint.sleep", command = command),
        }
    }
}

/// Whether the `count`th announcement of a session carries a hint.
pub(super) fn is_due(count: u64) -> bool {
    count >= FIRST && (count - FIRST).is_multiple_of(EVERY)
}

impl Services {
    /// The next hint. `own` is the prefix of the server, `autoplay` whether it
    /// is on, and `profile` what the requester has on.
    pub(super) fn hint(
        &self,
        own: Option<&str>,
        autoplay: bool,
        profile: &Profile,
    ) -> Option<String> {
        let told = self.told.read().unwrap_or_else(PoisonError::into_inner);
        let prefix = told.prefix.as_deref().map(|host| own.unwrap_or(host));
        // Nobody is told of what is off, or of what they use already.
        let fits = |hint: &Hint| match hint {
            Hint::SmartMix => self.dsp && transition_of(profile).is_none(),
            Hint::Filters => self.dsp && profile.is_empty(),
            Hint::Autoplay => told.autoplay && !autoplay,
            Hint::Lyrics => self.lyrics.is_some(),
            Hint::History => self.history,
            Hint::Sleep => true,
        };
        // All servers take turns, so that each hears of something else.
        let turn = self.hinted.fetch_add(1, Ordering::Relaxed) % HINTS.len();
        let hint = HINTS
            .iter()
            .cycle()
            .skip(turn)
            .take(HINTS.len())
            .find(|h| fits(h))?;
        Some(format!("💡 {}", hint.text(prefix)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{invocation, registry};

    #[test]
    fn hints_are_rare() {
        let due: Vec<u64> = (0..=30).filter(|n| is_due(*n)).collect();
        assert_eq!(due, [3, 13, 23]);
    }

    #[test]
    fn every_hint_names_a_command_that_works() {
        let words = registry::prefix_words().unwrap();
        for hint in HINTS {
            let (path, options) = hint.command();
            let typed = hint.typed(Some("s."));
            let text = typed.strip_prefix("s.").unwrap();
            let read = invocation::parse_prefix(&words, text, None)
                .unwrap()
                .unwrap();
            read.validate().unwrap();
            assert_eq!(read.command.path, path, "{typed}");
            for (name, value) in options {
                let option = read.command.option(name).unwrap();
                assert!(
                    option.choices.is_empty()
                        || option.choices.contains(value)
                        || path.starts_with("filter")
                );
                let said = read.text(name).map(str::to_owned);
                let said = said.or_else(|| read.integer(name).map(|n| n.to_string()));
                assert_eq!(said.as_deref(), Some(*value), "{typed}");
            }
        }
        assert_eq!(
            Hint::SmartMix.typed(Some("s.")),
            "s.filter transition smart-mix"
        );
        assert_eq!(
            Hint::SmartMix.typed(None),
            "/filter transition effect:smart-mix"
        );
    }

    #[tokio::test]
    async fn nobody_is_told_of_what_is_off_or_in_use() {
        let mut services = crate::player::tests::services().await;
        let services = std::sync::Arc::get_mut(&mut services).unwrap();
        services.told = Told {
            prefix: Some("s.".into()),
            autoplay: true,
        }
        .into();
        let mut mixing = Profile::new();
        mixing.on(serenya_dsp::Effect::SmartMix).unwrap();
        let round = |services: &Services, autoplay, profile: &Profile| -> String {
            (0..HINTS.len())
                .map(|_| services.hint(Some("!"), autoplay, profile).unwrap())
                .collect()
        };
        let all = round(services, false, &Profile::new());
        assert!(all.contains("`!filter transition smart-mix`"), "{all}");
        assert!(all.contains("`!autoplay on`"), "{all}");
        // The lyrics are off here.
        assert!(!all.contains("lyrics"), "{all}");
        let fewer = round(services, true, &mixing);
        assert!(
            !fewer.contains("smart-mix") && !fewer.contains("autoplay"),
            "{fewer}"
        );
        assert!(fewer.contains("`!history show`"), "{fewer}");
    }
}
