//! The host configuration file (TOML).
//!
//! Unknown keys are rejected, every section is validated, and secrets are held
//! in [`Secret`] so that `Debug` output and error messages never contain them.

mod secret;
mod validate;

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use resonare::config::{CacheConfig, CacheSettings};
use resonare::{ProviderId, ResonareConfig};
use serde::Deserialize;

pub use secret::Secret;
pub use validate::validate_prefix;

/// Environment variable that overrides `bot.token`.
pub const TOKEN_ENV: &str = "SERENYA_TOKEN";

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Effect keys of `/filter`, as listed in the command specification.
pub const EFFECT_KEYS: [&str; 48] = [
    "3d",
    "8d",
    "surround",
    "autopan",
    "bassboost",
    "trebleboost",
    "vocalboost",
    "clarity",
    "lofi",
    "small",
    "medium",
    "large",
    "bathroom",
    "chamber",
    "concert",
    "church",
    "cathedral",
    "arena",
    "cave",
    "plate",
    "spring",
    "gated",
    "reverse",
    "shimmer",
    "ambient",
    "modulated",
    "infinite",
    "vocal",
    "widener",
    "narrower",
    "enhancer",
    "swap",
    "mono",
    "left",
    "right",
    "nightcore",
    "daycore",
    "slowed",
    "super-slowed",
    "sped-up",
    "tempo",
    "pitch",
    "slowed-reverb",
    "fade-in",
    "fade-out",
    "smooth",
    "crossfade",
    "smart-mix",
];

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// Never includes the offending source text.
    #[error("configuration syntax error at line {line}, column {column}: {message}")]
    Parse {
        line: usize,
        column: usize,
        message: String,
    },
    #[error("invalid configuration:\n  - {}", .0.join("\n  - "))]
    Invalid(Vec<String>),
}

/// A validated configuration.
#[derive(Debug, Clone)]
pub struct Config {
    pub bot: BotConfig,
    pub logging: LoggingConfig,
    pub features: Features,
    pub resolver: ResolverConfig,
    pub voice: VoiceConfig,
    pub limits: LimitsConfig,
    pub startup: StartupConfig,
    pub storage: StorageConfig,
    /// Provider key (or `default`) to emoji.
    pub emojis: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BotConfig {
    pub token: Secret,
    /// Further bot accounts run by the same process, each able to play in
    /// another voice channel of a server.
    pub extra_tokens: Vec<Secret>,
    pub owner_id: u64,
    /// Default command prefix; guilds may override it.
    pub prefix: String,
    pub prefix_enabled: bool,
    pub instance_id: String,
    pub display_name: String,
    pub invite_url: Option<String>,
    pub support_url: Option<String>,
    /// Message language: the code of a file in `language_dir` (`en` is built in).
    pub language: String,
    /// Folder with message catalogs, `<code>.toml`.
    pub language_dir: String,
}

impl Default for BotConfig {
    fn default() -> Self {
        Self {
            token: Secret::default(),
            extra_tokens: Vec::new(),
            owner_id: 0,
            prefix: "s.".into(),
            prefix_enabled: true,
            instance_id: "serenya".into(),
            display_name: "Serenya".into(),
            invite_url: None,
            support_url: None,
            language: "en".into(),
            language_dir: "language".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Trace,
    Debug,
    #[default]
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingConfig {
    pub level: LogLevel,
    pub webhook_enabled: bool,
    pub webhook_url: Option<Secret>,
    pub webhook_min_level: LogLevel,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: LogLevel::Info,
            webhook_enabled: false,
            webhook_url: None,
            webhook_min_level: LogLevel::Warn,
        }
    }
}

/// Disabled features must not be initialised by the host.
#[derive(Debug, Clone)]
pub struct Features {
    pub lyrics: bool,
    pub autoplay: bool,
    pub dsp: bool,
    /// Empty means every effect the DSP layer has validated.
    pub dsp_effects: Vec<String>,
    /// Admits `smart-mix`, which is built but not validated.
    pub smart_mix_experimental: bool,
    pub history: bool,
    pub playlists: bool,
    /// Requires `playlists`.
    pub import: bool,
}

impl Features {
    /// Whether the configuration permits an effect. The host still has to
    /// check that the effect is validated.
    pub fn effect_allowed(&self, key: &str) -> bool {
        self.dsp && (self.dsp_effects.is_empty() || self.dsp_effects.iter().any(|e| e == key))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Credentials {
    pub spotify_sp_dc: Option<Secret>,
    pub spotify_client_id: Option<Secret>,
    pub spotify_client_secret: Option<Secret>,
    pub jamendo_client_id: Option<Secret>,
    pub audius_app_name: Option<Secret>,
    pub youtube_cookie: Option<Secret>,
    pub netease_cookie: Option<Secret>,
    pub qqmusic_cookie: Option<Secret>,
    pub bilibili_cookie: Option<Secret>,
    pub soundcloud_client_id: Option<Secret>,
}

/// Media resolution settings; see [`Config::resonare_config`].
#[derive(Debug, Clone)]
pub struct ResolverConfig {
    pub providers: Vec<ProviderId>,
    pub search_order: Vec<ProviderId>,
    pub audio_order: Vec<ProviderId>,
    /// Catalog markets in preference order.
    pub markets: Vec<String>,
    /// Listed providers left out because their credentials are missing.
    pub skipped: Vec<ProviderId>,
    pub request_timeout_ms: u64,
    pub search_timeout_ms: u64,
    pub max_concurrent_requests: usize,
    pub max_response_bytes: usize,
    pub credentials: Credentials,
    pub cache: CacheConfig,
}

impl ResolverConfig {
    pub fn is_enabled(&self, provider: ProviderId) -> bool {
        self.providers.contains(&provider)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceConfig {
    pub empty_channel_hold_seconds: u64,
    pub idle_timeout_seconds: u64,
    pub reconnect_cooldown_seconds: u64,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            empty_channel_hold_seconds: 10_800,
            idle_timeout_seconds: 300,
            reconnect_cooldown_seconds: 10,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsConfig {
    pub max_queue_size: u32,
    pub max_collection_import: usize,
    pub max_playlists_per_user: usize,
    pub max_playlist_entries: usize,
    pub playlist_name_max: usize,
    pub history_per_user: usize,
    pub max_active_streams: usize,
    pub dsp_budget_units: u32,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_queue_size: 1000,
            max_collection_import: 500,
            max_playlists_per_user: 50,
            max_playlist_entries: 5000,
            playlist_name_max: 100,
            history_per_user: 500,
            max_active_streams: 50,
            dsp_budget_units: 100,
        }
    }
}

/// Startup preflight timing. Preflight itself cannot be skipped.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StartupConfig {
    pub check_timeout_ms: u64,
    pub total_timeout_ms: u64,
}

impl Default for StartupConfig {
    fn default() -> Self {
        Self {
            check_timeout_ms: 20_000,
            total_timeout_ms: 120_000,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    /// SQLite database file.
    pub path: PathBuf,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            path: "serenya.db".into(),
        }
    }
}

// The file layout. Sections that need post-processing keep "was it written"
// information in `Option`s.

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawConfig {
    bot: BotConfig,
    logging: LoggingConfig,
    features: RawFeatures,
    resolver: RawResolver,
    providers: RawProviders,
    cache: RawCache,
    voice: VoiceConfig,
    limits: LimitsConfig,
    startup: StartupConfig,
    storage: StorageConfig,
    emojis: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawFeatures {
    lyrics: bool,
    autoplay: bool,
    dsp: bool,
    dsp_effects: Vec<String>,
    smart_mix_experimental: bool,
    history: bool,
    playlists: bool,
    import: Option<bool>,
}

impl Default for RawFeatures {
    fn default() -> Self {
        Self {
            lyrics: true,
            autoplay: true,
            dsp: true,
            dsp_effects: Vec::new(),
            smart_mix_experimental: false,
            history: true,
            playlists: true,
            import: None,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawResolver {
    providers: Option<Vec<String>>,
    search_order: Option<Vec<String>>,
    audio_order: Option<Vec<String>>,
    markets: Option<Vec<String>>,
    request_timeout_ms: Option<u64>,
    search_timeout_ms: Option<u64>,
    max_concurrent_requests: Option<usize>,
    max_response_bytes: Option<usize>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawProviders {
    credentials: Credentials,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawCacheSettings {
    ttl_seconds: Option<u64>,
    idle_seconds: Option<u64>,
    capacity: Option<u64>,
    memory_budget_bytes: Option<u64>,
}

impl RawCacheSettings {
    fn over(self, mut base: CacheSettings) -> CacheSettings {
        base.ttl_seconds = self.ttl_seconds.unwrap_or(base.ttl_seconds);
        base.idle_seconds = self.idle_seconds.unwrap_or(base.idle_seconds);
        base.capacity = self.capacity.unwrap_or(base.capacity);
        base.memory_budget_bytes = self.memory_budget_bytes.unwrap_or(base.memory_budget_bytes);
        base
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawCache {
    search: RawCacheSettings,
    metadata: RawCacheSettings,
    stream: RawCacheSettings,
    negative: RawCacheSettings,
    stream_expiry_margin_seconds: Option<u64>,
}

impl Config {
    /// Reads and validates a configuration file, applying [`TOKEN_ENV`].
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let io = |source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        };
        let mut text = String::new();
        std::fs::File::open(path)
            .map_err(io)?
            .take(MAX_CONFIG_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(io)?;
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(ConfigError::Invalid(vec![
                "configuration file is larger than 1 MiB".into(),
            ]));
        }
        let token = std::env::var(TOKEN_ENV).ok();
        Self::from_toml(&text, token.as_deref())
    }

    /// Parses and validates `text`. A non-empty `token_override` replaces
    /// `bot.token`.
    pub fn from_toml(text: &str, token_override: Option<&str>) -> Result<Self, ConfigError> {
        let mut raw: RawConfig = toml::from_str(text).map_err(|e| parse_error(text, &e))?;
        if let Some(token) = token_override.filter(|t| !t.trim().is_empty()) {
            raw.bot.token = Secret::new(token.trim());
        }
        validate::build(raw)
    }

    /// The settings handed to the resolver. The result contains credentials in
    /// plain strings: never log it.
    pub fn resonare_config(&self) -> ResonareConfig {
        let r = &self.resolver;
        let c = &r.credentials;
        let reveal = |s: &Option<Secret>| s.as_ref().map(|s| s.expose().to_owned());
        let mut config = ResonareConfig::default();
        config.providers.clone_from(&r.providers);
        config.search_order.clone_from(&r.search_order);
        config.audio_order.clone_from(&r.audio_order);
        config.markets.clone_from(&r.markets);
        config.request_timeout_ms = r.request_timeout_ms;
        config.search_timeout_ms = r.search_timeout_ms;
        config.max_concurrent_requests = r.max_concurrent_requests;
        config.max_response_bytes = r.max_response_bytes;
        config.max_collection_tracks = self.limits.max_collection_import;
        config.cache = r.cache;
        let out = &mut config.credentials;
        out.spotify_sp_dc = reveal(&c.spotify_sp_dc);
        out.spotify_client_id = reveal(&c.spotify_client_id);
        out.spotify_client_secret = reveal(&c.spotify_client_secret);
        out.jamendo_client_id = reveal(&c.jamendo_client_id);
        out.audius_app_name = reveal(&c.audius_app_name);
        out.youtube_cookie = reveal(&c.youtube_cookie);
        out.netease_cookie = reveal(&c.netease_cookie);
        out.qqmusic_cookie = reveal(&c.qqmusic_cookie);
        out.bilibili_cookie = reveal(&c.bilibili_cookie);
        out.soundcloud_client_id = reveal(&c.soundcloud_client_id);
        config
    }
}

/// toml's `Display` quotes the source line, which may hold a secret, and serde
/// messages can quote a value, so both are removed.
fn parse_error(text: &str, error: &toml::de::Error) -> ConfigError {
    let start = error.span().map_or(0, |span| span.start);
    let before = text.get(..start).unwrap_or_default();
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    let mut message = error.message().to_owned();
    if let (Some(first), Some(last)) = (message.find('"'), message.rfind('"')) {
        let end = if last > first {
            last + 1
        } else {
            message.len()
        };
        message.replace_range(first..end, "<value>");
    }
    ConfigError::Parse {
        line,
        column,
        message,
    }
}

#[cfg(test)]
mod tests;
