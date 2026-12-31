//! What the command line and the environment change for one run. Nothing here
//! is ever written back to the file.

use std::sync::OnceLock;

use resonare::ProviderId;

use super::{Config, ConfigError, Credentials, LogLevel, Secret};

/// Credential keys under `providers.credentials`.
pub const CREDENTIAL_KEYS: [&str; 13] = [
    "spotify-sp-dc",
    "spotify-client-id",
    "spotify-client-secret",
    "jamendo-client-id",
    "audiomack-consumer-key",
    "audiomack-consumer-secret",
    "audius-app-name",
    "youtube-cookie",
    "netease-cookie",
    "qqmusic-cookie",
    "bilibili-cookie",
    "soundcloud-client-id",
    "twitch-auth-token",
];

/// The environment variable that overrides a credential key.
pub fn credential_env(key: &str) -> String {
    format!("SERENYA_{}", key.replace('-', "_").to_ascii_uppercase())
}

impl Credentials {
    /// All of them, in the order of [`CREDENTIAL_KEYS`].
    pub fn values(&self) -> [&Option<Secret>; CREDENTIAL_KEYS.len()] {
        [
            &self.spotify_sp_dc,
            &self.spotify_client_id,
            &self.spotify_client_secret,
            &self.jamendo_client_id,
            &self.audiomack_consumer_key,
            &self.audiomack_consumer_secret,
            &self.audius_app_name,
            &self.youtube_cookie,
            &self.netease_cookie,
            &self.qqmusic_cookie,
            &self.bilibili_cookie,
            &self.soundcloud_client_id,
            &self.twitch_auth_token,
        ]
    }

    /// In the order of [`CREDENTIAL_KEYS`].
    fn slots(&mut self) -> [&mut Option<Secret>; CREDENTIAL_KEYS.len()] {
        [
            &mut self.spotify_sp_dc,
            &mut self.spotify_client_id,
            &mut self.spotify_client_secret,
            &mut self.jamendo_client_id,
            &mut self.audiomack_consumer_key,
            &mut self.audiomack_consumer_secret,
            &mut self.audius_app_name,
            &mut self.youtube_cookie,
            &mut self.netease_cookie,
            &mut self.qqmusic_cookie,
            &mut self.bilibili_cookie,
            &mut self.soundcloud_client_id,
            &mut self.twitch_auth_token,
        ]
    }

    pub(super) fn override_from(&mut self, value: impl Fn(&str) -> Option<String>) {
        for (key, slot) in CREDENTIAL_KEYS.iter().zip(self.slots()) {
            if let Some(found) = value(&credential_env(key)) {
                *slot = Some(Secret::new(found));
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    pub log_level: Option<LogLevel>,
    /// Account keys (`bot-token`, `instance-3`) to run; empty runs all.
    pub instances: Vec<String>,
    pub only_providers: Vec<ProviderId>,
    pub exclude_providers: Vec<ProviderId>,
    pub no_webhook: bool,
}

static ACTIVE: OnceLock<Overrides> = OnceLock::new();

/// Applies `overrides` to every later [`Config::load`] of this process, so that
/// reloading the file keeps them. Only the first call counts.
pub fn set_overrides(overrides: Overrides) {
    let _ = ACTIVE.set(overrides);
}

/// What [`set_overrides`] recorded for this process.
pub fn active() -> Option<&'static Overrides> {
    ACTIVE.get()
}

impl Config {
    pub fn apply(&mut self, overrides: &Overrides) -> Result<(), ConfigError> {
        let invalid = |why: String| ConfigError::Invalid(vec![why]);
        if let Some(level) = overrides.log_level {
            self.logging.level = level;
        }
        if overrides.no_webhook {
            self.logging.webhook_enabled = false;
            self.logging.request_webhook_url = None;
            for hooks in self.logging.instances.values_mut() {
                hooks.request_webhook_url = None;
            }
        }
        for wanted in &overrides.instances {
            if !self.bot.accounts().iter().any(|(key, _)| key == wanted) {
                return Err(invalid(format!(
                    "--instance: bot.{wanted} is not configured"
                )));
            }
        }
        self.bot.selected.clone_from(&overrides.instances);

        let resolver = &mut self.resolver;
        for provider in &overrides.only_providers {
            if !resolver.providers.contains(provider) {
                return Err(invalid(format!(
                    "--only-provider: {} is not enabled",
                    provider.key()
                )));
            }
        }
        let keeps = |id: &ProviderId| {
            (overrides.only_providers.is_empty() || overrides.only_providers.contains(id))
                && !overrides.exclude_providers.contains(id)
        };
        resolver.providers.retain(keeps);
        resolver.search_order.retain(keeps);
        resolver.audio_order.retain(keeps);
        resolver.skipped.retain(keeps);
        if resolver.providers.is_empty() {
            return Err(invalid("no provider is left enabled".into()));
        }
        Ok(())
    }
}
