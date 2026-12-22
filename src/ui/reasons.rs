//! Failures of the resolver and of the audio engine in the words of the
//! language in use. What they say themselves is English and for the log.

use serenya_audio::AudioError;

use crate::tr;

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
