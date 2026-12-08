//! What the command line and the environment change for one run. Nothing here
//! is ever written back to the file.

use std::sync::OnceLock;

use resonare::ProviderId;
use serde_json::Value;

use super::{Config, ConfigError, Credentials, LogLevel, Secret};

/// Credential keys under `providers.credentials`.
pub const CREDENTIAL_KEYS: [&str; 10] = [
    "spotify-sp-dc",
    "spotify-client-id",
    "spotify-client-secret",
    "jamendo-client-id",
    "audius-app-name",
    "youtube-cookie",
    "netease-cookie",
    "qqmusic-cookie",
    "bilibili-cookie",
    "soundcloud-client-id",
];

/// The environment variable that overrides a credential key.
pub fn credential_env(key: &str) -> String {
    format!("SERENYA_{}", key.replace('-', "_").to_ascii_uppercase())
}

impl Credentials {
    /// In the order of [`CREDENTIAL_KEYS`].
    fn slots(&mut self) -> [&mut Option<Secret>; CREDENTIAL_KEYS.len()] {
        [
            &mut self.spotify_sp_dc,
            &mut self.spotify_client_id,
            &mut self.spotify_client_secret,
            &mut self.jamendo_client_id,
            &mut self.audius_app_name,
            &mut self.youtube_cookie,
            &mut self.netease_cookie,
            &mut self.qqmusic_cookie,
            &mut self.bilibili_cookie,
            &mut self.soundcloud_client_id,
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

pub(super) fn active() -> Option<&'static Overrides> {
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

const SHOWN_AS_SET: &str = "<set>";

fn hide(slot: Option<&mut Value>) {
    if let Some(value) = slot
        && !value.is_null()
        && value.as_str() != Some("")
    {
        *value = Value::String(SHOWN_AS_SET.into());
    }
}

/// The file as JSON (which is also YAML) with every secret replaced. `text`
/// must already have passed [`Config::load`].
pub fn redacted_document(text: &str) -> Result<Value, ConfigError> {
    let mut document = super::parse(text)?;
    if let Some(bot) = document.get_mut("bot").and_then(Value::as_object_mut) {
        for (key, value) in bot.iter_mut() {
            if key == "bot-token" || key.starts_with("instance-") {
                hide(Some(value));
            }
        }
    }
    let credentials = document
        .pointer_mut("/providers/credentials")
        .and_then(Value::as_object_mut);
    for (_, value) in credentials.into_iter().flatten() {
        hide(Some(value));
    }
    hide(document.pointer_mut("/logging/webhook-url"));
    Ok(document)
}
