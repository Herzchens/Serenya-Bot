//! The host configuration file (YAML, kebab-case keys).
//!
//! Unknown keys are rejected, every section is validated, and secrets are held
//! in [`Secret`] so that `Debug` output and error messages never contain them.

mod edit;
mod effective;
mod overrides;
mod secret;
mod validate;

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use resonare::config::{CacheConfig, CacheSettings};
use resonare::{ProviderId, RequestRates, ResonareConfig};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use edit::{credential_names, set_application_emojis, set_credentials};
pub use overrides::{
    CREDENTIAL_KEYS, Overrides, active as active_overrides, credential_env, set_overrides,
};
pub use secret::Secret;
pub use validate::validate_prefix;

/// Environment variable that overrides `bot.bot-token`.
pub const TOKEN_ENV: &str = "SERENYA_TOKEN";
/// Emojis the bot can show besides one per provider.
pub const UI_EMOJIS: [&str; 45] = [
    "q_first",
    "q_prev",
    "q_next",
    "q_last",
    "q_move",
    "q_clear",
    "btn_steer",
    "btn_remove",
    "stay",
    "autoplay",
    "bar_start_full",
    "bar_mid_full",
    "bar_mid_empty",
    "bar_end_empty",
    "bar_cursor",
    "btn_previous",
    "btn_rewind",
    "btn_pause",
    "btn_resume",
    "btn_forward",
    "btn_skip",
    "btn_shuffle",
    "btn_loop",
    "btn_sleep",
    "btn_stop",
    "btn_favorite",
    "btn_queue",
    "btn_filters",
    "btn_lyrics",
    "btn_songinfo",
    "btn_loop_on",
    "btn_loop_one",
    "btn_autoplay_on",
    "btn_muted",
    "btn_sound",
    "btn_quieter",
    "btn_volume",
    "btn_louder",
    "adv_seek",
    "adv_quality",
    "adv_save",
    "adv_history",
    "adv_reconnect",
    "adv_refresh",
    "adv_leave",
];

/// Emojis of earlier versions: a config file may still name them.
const RETIRED_EMOJIS: [&str; 2] = ["bar_start_empty", "bar_end_full"];

/// Most listening history kept per user; a host may keep less.
pub const HISTORY_CAP: usize = 100;

/// Auxiliary accounts a host can add to the primary one.
pub const INSTANCE_SLOTS: u8 = 9;

/// Environment variable that overrides `bot.instance-<slot>`.
pub fn instance_env(slot: u8) -> String {
    format!("{TOKEN_ENV}_{slot}")
}

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Effect keys of `/filter`, as listed in the command specification.
pub const EFFECT_KEYS: [&str; 50] = [
    "3d",
    "8d",
    "16d",
    "surround",
    "autopan",
    "bassboost",
    "trebleboost",
    "vocalboost",
    "clarity",
    "denoise",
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
    /// Application ID to the emojis that application uploaded; written by
    /// `serenya sync-emojis`.
    pub application_emojis: BTreeMap<u64, BTreeMap<String, String>>,
}

#[derive(Debug, Clone)]
pub struct BotConfig {
    pub token: Secret,
    /// Further bot accounts run by the same process, each able to play in
    /// another voice channel of a server: the filled slots, in slot order.
    pub instances: Vec<Instance>,
    pub owner_id: u64,
    /// Default command prefix; guilds may override it.
    pub prefix: String,
    pub prefix_enabled: bool,
    pub invite_url: Option<String>,
    /// Bots that people may invite, in the order they are shown. They need not
    /// run in this process, and accounts that do are not shown unless listed.
    pub public_instances: Vec<PublicInstance>,
    pub support_url: Option<String>,
    /// Account keys this run is limited to; empty means every account.
    pub selected: Vec<String>,
    /// Message language: the code of a file in `language_dir` (`en` is built in).
    pub language: String,
    /// Folder with message catalogs, `<code>.toml`.
    pub language_dir: String,
    /// Whether the status shows how many people listen.
    pub status_enabled: bool,
    pub status_minutes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PublicInstance {
    pub name: String,
    pub invite_url: String,
}

impl PublicInstance {
    /// The Discord application the link invites, when it names one.
    pub fn application_id(&self) -> Option<u64> {
        let url = url::Url::parse(&self.invite_url).ok()?;
        let (_, id) = url.query_pairs().find(|(key, _)| key == "client_id")?;
        id.parse().ok()
    }
}

#[derive(Debug, Clone)]
pub struct Instance {
    pub slot: u8,
    pub token: Secret,
}

impl BotConfig {
    /// Every configured account as (configuration key, token), primary first.
    pub fn accounts(&self) -> Vec<(String, &Secret)> {
        std::iter::once(("bot-token".to_owned(), &self.token))
            .chain(
                self.instances
                    .iter()
                    .map(|i| (format!("instance-{}", i.slot), &i.token)),
            )
            .filter(|(key, _)| self.selected.is_empty() || self.selected.contains(key))
            .collect()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct RawBot {
    bot_token: Secret,
    #[serde(rename = "instance-1")]
    instance_1: Secret,
    #[serde(rename = "instance-2")]
    instance_2: Secret,
    #[serde(rename = "instance-3")]
    instance_3: Secret,
    #[serde(rename = "instance-4")]
    instance_4: Secret,
    #[serde(rename = "instance-5")]
    instance_5: Secret,
    #[serde(rename = "instance-6")]
    instance_6: Secret,
    #[serde(rename = "instance-7")]
    instance_7: Secret,
    #[serde(rename = "instance-8")]
    instance_8: Secret,
    #[serde(rename = "instance-9")]
    instance_9: Secret,
    owner_id: u64,
    prefix: String,
    prefix_enabled: bool,
    invite_url: Option<String>,
    public_instances: Vec<PublicInstance>,
    support_url: Option<String>,
    language: String,
    language_dir: String,
    status_enabled: bool,
    status_minutes: u64,
}

impl RawBot {
    fn slots(&mut self) -> [&mut Secret; INSTANCE_SLOTS as usize] {
        [
            &mut self.instance_1,
            &mut self.instance_2,
            &mut self.instance_3,
            &mut self.instance_4,
            &mut self.instance_5,
            &mut self.instance_6,
            &mut self.instance_7,
            &mut self.instance_8,
            &mut self.instance_9,
        ]
    }
}

impl Default for RawBot {
    fn default() -> Self {
        Self {
            bot_token: Secret::default(),
            instance_1: Secret::default(),
            instance_2: Secret::default(),
            instance_3: Secret::default(),
            instance_4: Secret::default(),
            instance_5: Secret::default(),
            instance_6: Secret::default(),
            instance_7: Secret::default(),
            instance_8: Secret::default(),
            instance_9: Secret::default(),
            owner_id: 0,
            prefix: "s.".into(),
            prefix_enabled: true,
            invite_url: None,
            public_instances: Vec::new(),
            support_url: None,
            language: "en".into(),
            language_dir: "language".into(),
            status_enabled: true,
            status_minutes: 5,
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
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct LoggingConfig {
    pub level: LogLevel,
    pub webhook_enabled: bool,
    pub webhook_url: Option<Secret>,
    pub webhook_min_level: LogLevel,
    /// Where requested songs are listed; empty turns that off.
    pub request_webhook_url: Option<Secret>,
    /// Account key to webhooks of its own, used instead of the ones above.
    pub instances: BTreeMap<String, AccountWebhooks>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct AccountWebhooks {
    pub webhook_url: Option<Secret>,
    pub request_webhook_url: Option<Secret>,
}

impl LoggingConfig {
    /// The request webhook of an account: its own, else the common one.
    pub fn request_webhook(&self, account: &str) -> Option<&Secret> {
        self.instances
            .get(account)
            .and_then(|hooks| hooks.request_webhook_url.as_ref())
            .or(self.request_webhook_url.as_ref())
    }

    /// Every webhook URL written, for redaction.
    pub fn webhooks(&self) -> impl Iterator<Item = &Secret> {
        let own = self
            .instances
            .values()
            .flat_map(|h| [&h.webhook_url, &h.request_webhook_url]);
        [&self.webhook_url, &self.request_webhook_url]
            .into_iter()
            .chain(own)
            .flatten()
    }
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: LogLevel::Info,
            webhook_enabled: false,
            webhook_url: None,
            webhook_min_level: LogLevel::Warn,
            request_webhook_url: None,
            instances: BTreeMap::new(),
        }
    }
}

/// Disabled features must not be initialised by the host.
#[derive(Debug, Clone)]
pub struct Features {
    pub lyrics: bool,
    pub autoplay: bool,
    pub dsp: bool,
    /// Empty means every effect.
    pub dsp_effects: Vec<String>,
    pub history: bool,
    pub playlists: bool,
    /// Requires `playlists`.
    pub import: bool,
    /// Leaving out what is not music in YouTube videos.
    pub skip_segments: bool,
    /// The SponsorBlock server that knows where that is.
    pub segments_server: String,
}

impl Features {
    /// Whether the configuration permits an effect. The host still has to
    /// check that the effect is validated.
    pub fn effect_allowed(&self, key: &str) -> bool {
        self.dsp && (self.dsp_effects.is_empty() || self.dsp_effects.iter().any(|e| e == key))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Credentials {
    pub spotify_sp_dc: Option<Secret>,
    pub spotify_client_id: Option<Secret>,
    pub spotify_client_secret: Option<Secret>,
    pub jamendo_client_id: Option<Secret>,
    pub audiomack_consumer_key: Option<Secret>,
    pub audiomack_consumer_secret: Option<Secret>,
    pub audius_app_name: Option<Secret>,
    pub youtube_cookie: Option<Secret>,
    pub netease_cookie: Option<Secret>,
    pub qqmusic_cookie: Option<Secret>,
    pub bilibili_cookie: Option<Secret>,
    pub soundcloud_client_id: Option<Secret>,
    pub twitch_auth_token: Option<Secret>,
}

/// What a search does when nobody says it: show its results or take the best.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchSelect {
    #[default]
    Ask,
    Auto,
}

impl SearchSelect {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
        }
    }
}

/// Media resolution settings; see [`Config::resonare_config`].
#[derive(Debug, Clone)]
pub struct ResolverConfig {
    pub providers: Vec<ProviderId>,
    pub search_order: Vec<ProviderId>,
    pub search_select: SearchSelect,
    pub audio_order: Vec<ProviderId>,
    /// Catalog markets in preference order.
    pub markets: Vec<String>,
    /// Listed providers left out because their credentials are missing.
    pub skipped: Vec<ProviderId>,
    pub request_timeout_ms: u64,
    pub search_timeout_ms: u64,
    pub max_concurrent_requests: usize,
    pub request_rates: RequestRates,
    pub max_response_bytes: usize,
    pub credentials: Credentials,
    pub cache: CacheConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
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
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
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
            history_per_user: HISTORY_CAP,
            max_active_streams: 50,
            dsp_budget_units: 100,
        }
    }
}

/// Startup preflight timing. Preflight itself cannot be skipped.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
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
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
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
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct RawConfig {
    bot: RawBot,
    logging: LoggingConfig,
    features: RawFeatures,
    resolver: RawResolver,
    providers: RawProviders,
    cache: RawCache,
    voice: VoiceConfig,
    limits: LimitsConfig,
    startup: StartupConfig,
    storage: StorageConfig,
    application_emojis: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct RawFeatures {
    lyrics: bool,
    autoplay: bool,
    dsp: bool,
    dsp_effects: Vec<String>,
    /// Not needed any more, but still in configurations from before.
    #[serde(rename = "smart-mix-experimental")]
    _smart_mix_experimental: serde::de::IgnoredAny,
    history: bool,
    playlists: bool,
    import: Option<bool>,
    skip_segments: bool,
    segments_server: String,
}

impl Default for RawFeatures {
    fn default() -> Self {
        Self {
            lyrics: true,
            autoplay: true,
            dsp: true,
            dsp_effects: Vec::new(),
            _smart_mix_experimental: serde::de::IgnoredAny,
            history: true,
            playlists: true,
            import: None,
            skip_segments: true,
            segments_server: "https://sponsor.ajay.app".into(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct RawResolver {
    providers: Option<Vec<String>>,
    search_order: Option<Vec<String>>,
    search_select: SearchSelect,
    audio_order: Option<Vec<String>>,
    markets: Option<Vec<String>>,
    request_timeout_ms: Option<u64>,
    search_timeout_ms: Option<u64>,
    max_concurrent_requests: Option<usize>,
    requests_per_second: BTreeMap<String, u32>,
    max_requests_per_second: Option<u32>,
    max_response_bytes: Option<usize>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct RawProviders {
    credentials: Credentials,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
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
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct RawCache {
    search: RawCacheSettings,
    metadata: RawCacheSettings,
    stream: RawCacheSettings,
    negative: RawCacheSettings,
    stream_expiry_margin_seconds: Option<u64>,
}

impl Config {
    /// Reads and validates a configuration file, applying the token variables.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let io = |source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        };
        let file = std::fs::File::open(path).map_err(io)?;
        let mut text = String::new();
        file.take(MAX_CONFIG_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(io)?;
        let mut config = Self::from_yaml_with(&text, |name| std::env::var(name).ok())?;
        if let Some(overrides) = overrides::active() {
            config.apply(overrides)?;
        }
        Ok(config)
    }

    /// Parses and validates `text`. A non-empty `token_override` replaces
    /// `bot.bot-token`.
    pub fn from_yaml(text: &str, token_override: Option<&str>) -> Result<Self, ConfigError> {
        Self::from_yaml_with(text, |name| {
            (name == TOKEN_ENV)
                .then(|| token_override.map(str::to_owned))
                .flatten()
        })
    }

    /// Parses and validates `text`. A token variable that `env` has a non-empty
    /// value for replaces its key, and can fill an empty slot.
    pub fn from_yaml_with(
        text: &str,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(ConfigError::Invalid(vec![
                "configuration file is larger than 1 MiB".into(),
            ]));
        }
        let mut raw = typed(text)?;
        let value = |name: &str| {
            env(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        if let Some(token) = value(TOKEN_ENV) {
            raw.bot.bot_token = Secret::new(token);
        }
        for (slot, secret) in (1..).zip(raw.bot.slots()) {
            if let Some(token) = value(&instance_env(slot)) {
                *secret = Secret::new(token);
            }
        }
        raw.providers.credentials.override_from(value);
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
        config.request_rates = r.request_rates.clone();
        config.max_response_bytes = r.max_response_bytes;
        config.max_collection_tracks = self.limits.max_collection_import;
        config.cache = r.cache;
        let out = &mut config.credentials;
        out.spotify_sp_dc = reveal(&c.spotify_sp_dc);
        out.spotify_client_id = reveal(&c.spotify_client_id);
        out.spotify_client_secret = reveal(&c.spotify_client_secret);
        out.jamendo_client_id = reveal(&c.jamendo_client_id);
        out.audiomack_consumer_key = reveal(&c.audiomack_consumer_key);
        out.audiomack_consumer_secret = reveal(&c.audiomack_consumer_secret);
        out.audius_app_name = reveal(&c.audius_app_name);
        out.youtube_cookie = reveal(&c.youtube_cookie);
        out.netease_cookie = reveal(&c.netease_cookie);
        out.qqmusic_cookie = reveal(&c.qqmusic_cookie);
        out.bilibili_cookie = reveal(&c.bilibili_cookie);
        out.soundcloud_client_id = reveal(&c.soundcloud_client_id);
        out.twitch_auth_token = reveal(&c.twitch_auth_token);
        config
    }
}

/// One document, unique keys, and no anchors, aliases or merge keys: a
/// configuration needs none, and they are how small files become huge ones.
fn parse(text: &str) -> Result<Value, ConfigError> {
    let options = serde_saphyr::options! {
        duplicate_keys: serde_saphyr::DuplicateKeyPolicy::Error,
        merge_keys: serde_saphyr::MergeKeyPolicy::Error,
        strict_booleans: true,
        budget: serde_saphyr::budget! {
            max_aliases: 0,
            max_anchors: 0,
            max_documents: 1,
        },
    };
    serde_saphyr::from_str_with_options(text, options).map_err(|error| parse_error(&error))
}

/// A key with no value is the same as an absent one.
fn drop_nulls(value: &mut Value) {
    if let Value::Object(map) = value {
        map.retain(|_, v| !v.is_null());
        map.values_mut().for_each(drop_nulls);
    }
}

/// Types are taken as written, so `"5"` is not a number.
fn typed(text: &str) -> Result<RawConfig, ConfigError> {
    let mut document = parse(text)?;
    if document.is_null() {
        document = Value::Object(Map::new());
    }
    drop_nulls(&mut document);
    RawConfig::deserialize(&document).map_err(|error| type_error(text, &document, &error))
}

/// The key path of the first setting that does not fit the schema.
fn offending(document: &Value, path: &mut Vec<String>) -> Option<String> {
    for (key, value) in document.as_object()? {
        path.push(key.clone());
        let alone = path.iter().rev().fold(value.clone(), |inner, key| {
            Value::Object(Map::from_iter([(key.clone(), inner)]))
        });
        if RawConfig::deserialize(&alone).is_err() {
            let deeper = offending(value, &mut path.clone());
            return deeper.or_else(|| Some(path.join(".")));
        }
        path.pop();
    }
    None
}

/// serde quotes the value it was given, which may be a secret, so only names
/// and the expected type are passed on.
fn type_error(text: &str, document: &Value, error: &serde_json::Error) -> ConfigError {
    let message = error.to_string();
    if let Some(name) = message
        .strip_prefix("unknown field `")
        .and_then(|rest| rest.split('`').next())
    {
        let found = text.lines().enumerate().find_map(|(index, line)| {
            let key = line.trim_start();
            let rest = key.trim_start_matches(['"', '\'']).strip_prefix(name)?;
            rest.trim_start_matches(['"', '\''])
                .starts_with(':')
                .then(|| (index + 1, line.len() - key.len() + 1))
        });
        let (line, column) = found.unwrap_or((0, 0));
        return ConfigError::Parse {
            line,
            column,
            message: format!("unknown field `{name}`"),
        };
    }
    let key = offending(document, &mut Vec::new()).unwrap_or_else(|| "a setting".into());
    let expected = message
        .rsplit_once(", expected ")
        .map_or("another type", |(_, expected)| expected);
    ConfigError::Invalid(vec![format!(
        "{key} has the wrong type: expected {expected}"
    )])
}

/// The parser quotes the source, which may hold a secret, so only its kind of
/// complaint, key names and the position are passed on.
fn parse_error(error: &serde_saphyr::Error) -> ConfigError {
    let text = error.without_snippet().to_string();
    let first = text.lines().next().unwrap_or_default();
    let message = match first
        .find("unknown field")
        .or_else(|| first.find("duplicate"))
    {
        Some(at) => first[at..].to_owned(),
        None if first.contains("invalid") || first.contains("expected") => {
            "a value has the wrong type or form".to_owned()
        }
        None => "not valid YAML".to_owned(),
    };
    let location = error.location();
    ConfigError::Parse {
        line: location.map_or(0, |l| l.line() as usize),
        column: location.map_or(0, |l| l.column() as usize),
        message,
    }
}

#[cfg(test)]
mod tests;
