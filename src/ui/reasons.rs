//! Failures of the resolver and of the audio engine in the words of the
//! language in use. What they say themselves is English and for the log.

use std::fmt::Write;

use resonare::{MatchMode, TrackInfo};
use serenya_audio::AudioError;

use super::reply::{Button, ButtonStyle, Choice, Row, truncate};
use super::views::linked_line;
use crate::tr;

/// Why a track cannot be played, and what its listener can do about it.
#[derive(Debug, Clone, Default)]
pub struct Why {
    pub text: String,
    pub rows: Vec<Row>,
}

impl<T: Into<String>> From<T> for Why {
    fn from(text: T) -> Self {
        Self {
            text: text.into(),
            rows: Vec::new(),
        }
    }
}

/// Discord's limit for the value of a choice and the action of a button.
const LONGEST_ACTION: usize = 100;

/// `asked` is the track nothing was found for, and how strictly it was to be
/// matched. Which song it is stands in the controls themselves, as nothing
/// else outlives the entry in the queue.
pub fn unplayable(error: &resonare::Error, asked: Option<(&TrackInfo, MatchMode)>) -> Why {
    let item = |track: &TrackInfo| format!("{}:{}", track.provider.key(), track.id);
    match (error, asked) {
        (resonare::Error::OnlySimilar { candidates, .. }, _) => {
            let mut text = resolver(error);
            let mut choices = Vec::new();
            for (n, track) in (1..).zip(candidates) {
                let (line, source) = (linked_line(track), track.provider.display_name());
                let _ = write!(text, "\n`{n}.` {line} · {source}");
                choices.push(Choice {
                    value: item(track),
                    label: truncate(&format!("{n}. {}", track.title), 100),
                    selected: false,
                    emoji: None,
                });
            }
            choices.retain(|choice| choice.value.len() <= LONGEST_ACTION);
            let menu = (!choices.is_empty()).then(|| Row::Select {
                action: "exact:similar".into(),
                placeholder: tr!("playback.pick_one"),
                choices,
            });
            let rows = menu.into_iter().collect();
            Why { text, rows }
        }
        // Its own source only describes it, and the mode allows no other.
        (resonare::Error::Unsupported(_), Some((track, MatchMode::Strict))) => {
            let action = format!("exact:{}", item(track));
            let button = Button::new(action, tr!("playback.other_sources"), ButtonStyle::Success);
            Why {
                text: tr!("reason.strict"),
                rows: vec![Row::Buttons(vec![button])],
            }
        }
        _ => resolver(error).into(),
    }
}

pub fn resolver(error: &resonare::Error) -> String {
    use resonare::Error;
    match error {
        Error::Unsupported(_) => tr!("reason.unsupported"),
        Error::NotPlayable { .. } => tr!("reason.not_playable"),
        Error::NotFound(_) => tr!("reason.not_found"),
        Error::Auth { provider, .. } => {
            tr!("reason.sign_in", provider = provider.display_name())
        }
        Error::RateLimited { provider, .. } => {
            tr!("reason.rate_limited", provider = provider.display_name())
        }
        Error::AccessDenied { provider, .. } => {
            tr!("reason.denied", provider = provider.display_name())
        }
        Error::Unavailable { provider, .. } | Error::Parse { provider, .. } => {
            tr!("reason.unavailable", provider = provider.display_name())
        }
        Error::Network(_) => tr!("reason.network"),
        Error::Blocked(_) => tr!("reason.blocked"),
        Error::LimitExceeded(_) => tr!("reason.too_large"),
        Error::Timeout => tr!("reason.timeout"),
        Error::NoVerifiedMatch => tr!("reason.no_match"),
        Error::OnlySimilar { .. } => tr!("reason.only_similar"),
        Error::Disabled(provider) => {
            tr!("reason.disabled", provider = provider.display_name())
        }
        _ => tr!("reason.other"),
    }
}

pub fn audio(error: &AudioError) -> String {
    match error {
        AudioError::Blocked(_) => tr!("reason.blocked"),
        AudioError::Network(_) | AudioError::Truncated { .. } => tr!("reason.network"),
        error if error.is_delivery() => tr!("reason.refused"),
        AudioError::Unsupported(_) => tr!("reason.not_playable"),
        AudioError::Decode(_) => tr!("reason.damaged"),
        AudioError::NotSeekable => tr!("error.cannot_seek"),
        _ => tr!("reason.other"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use resonare::{Error, ProviderId};

    /// The details can be long, English and full of terms, and stay in the log.
    #[test]
    fn no_detail_reaches_the_user() {
        let detail = || "detail of 0x1F".to_owned();
        let provider = ProviderId::GoogleDrive;
        let refused = [
            Error::Unsupported(detail()),
            Error::NotPlayable {
                provider,
                found: detail(),
            },
            Error::NotFound(detail()),
            Error::auth(provider, detail()),
            Error::denied(provider, detail()),
            Error::unavailable(provider, detail()),
            Error::parse(provider, detail()),
            Error::Network(detail()),
            Error::Blocked(detail()),
            Error::LimitExceeded(detail()),
        ];
        let broken = [
            AudioError::Network(detail()),
            AudioError::Blocked(detail()),
            AudioError::Unsupported(detail()),
            AudioError::Decode(detail()),
            AudioError::Internal(detail()),
        ];
        let shown = refused.iter().map(resolver);
        for text in shown.chain(broken.iter().map(audio)) {
            assert!(!text.contains("0x1F"), "{text}");
            assert!(!text.starts_with("reason."), "{text}");
        }
    }
}
