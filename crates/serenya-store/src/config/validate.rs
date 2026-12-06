//! Turns the parsed file into a [`Config`], collecting every problem.

use resonare::config::CacheConfig;
use resonare::{ProviderId, ResonareConfig};
use url::Url;

use super::{
    Config, ConfigError, Credentials, EFFECT_KEYS, Features, RawCache, RawConfig, RawResolver,
    ResolverConfig, Secret,
};

const MAX_PREFIX_CHARS: usize = 16;
const WEEK_SECONDS: u64 = 7 * 24 * 3600;
const MAX_TIMEOUT_MS: u64 = 600_000;

/// The rule for both the host default and guild prefixes.
pub fn validate_prefix(prefix: &str) -> Result<(), &'static str> {
    if prefix.is_empty()
        || prefix.chars().count() > MAX_PREFIX_CHARS
        || prefix.chars().any(|c| c.is_whitespace() || c.is_control())
        || prefix.starts_with('/')
    {
        Err("prefix must be 1..=16 characters without spaces and must not start with `/`")
    } else {
        Ok(())
    }
}

#[derive(Default)]
struct Problems(Vec<String>);

impl Problems {
    fn check(&mut self, ok: bool, message: impl Into<String>) {
        if !ok {
            self.0.push(message.into());
        }
    }

    fn range<T: PartialOrd + std::fmt::Display>(&mut self, name: &str, value: T, min: T, max: T) {
        if value < min || value > max {
            self.0
                .push(format!("{name} must be within {min}..={max}, got {value}"));
        }
    }
}

/// Empty strings in the file mean "not set".
fn unset_if_blank(value: &mut Option<String>) {
    if value.as_ref().is_some_and(|v| v.trim().is_empty()) {
        *value = None;
    }
}

fn unset_if_empty(value: &mut Option<Secret>) {
    if value.as_ref().is_some_and(|v| v.expose().trim().is_empty()) {
        *value = None;
    }
}

fn is_web_url(value: &str, https_only: bool) -> bool {
    Url::parse(value).is_ok_and(|url| {
        url.host_str().is_some()
            && (url.scheme() == "https" || (!https_only && url.scheme() == "http"))
    })
}

fn provider_list(name: &str, values: &[String], problems: &mut Problems) -> Vec<ProviderId> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        match value.parse::<ProviderId>() {
            Ok(id) if out.contains(&id) => {
                problems.check(false, format!("{name} lists `{}` twice", id.key()));
            }
            Ok(id) => out.push(id),
            Err(()) => problems.check(false, format!("{name}: unknown provider `{value}`")),
        }
    }
    out
}

fn credentials(mut c: Credentials, problems: &mut Problems) -> Credentials {
    for value in [
        &mut c.spotify_sp_dc,
        &mut c.spotify_client_id,
        &mut c.spotify_client_secret,
        &mut c.jamendo_client_id,
        &mut c.audius_app_name,
        &mut c.youtube_cookie,
        &mut c.netease_cookie,
        &mut c.qqmusic_cookie,
        &mut c.bilibili_cookie,
        &mut c.soundcloud_client_id,
    ] {
        unset_if_empty(value);
    }
    problems.check(
        c.spotify_client_id.is_some() == c.spotify_client_secret.is_some(),
        "providers.credentials: spotify_client_id and spotify_client_secret must be set together",
    );
    c
}

fn resolver(
    raw: RawResolver,
    cache: RawCache,
    creds: Credentials,
    problems: &mut Problems,
) -> ResolverConfig {
    let defaults = ResonareConfig::default();
    let credentials = credentials(creds, problems);
    let spotify = credentials.spotify_sp_dc.is_some()
        || (credentials.spotify_client_id.is_some() && credentials.spotify_client_secret.is_some());
    let jamendo = credentials.jamendo_client_id.is_some();
    // Providers that cannot work without credentials. Spotify can: its links
    // are read from public pages, only searching it needs credentials.
    let usable = |id: ProviderId| match id {
        ProviderId::Jamendo => jamendo,
        _ => true,
    };

    // A listed provider without its credentials is left out and reported at
    // startup, so that one list can name everything.
    let mut skipped = Vec::new();
    let providers = match &raw.providers {
        Some(list) => {
            let mut list = provider_list("resolver.providers", list, problems);
            skipped.extend(list.iter().copied().filter(|id| !usable(*id)));
            list.retain(|id| usable(*id));
            problems.check(
                !list.is_empty(),
                "resolver.providers must name at least one provider that can run",
            );
            list
        }
        None => {
            let mut list = defaults.providers.clone();
            // Where the example file lists it.
            if !list.contains(&ProviderId::Spotify) {
                let after = list.iter().position(|p| *p == ProviderId::YouTubeMusic);
                list.insert(after.map_or(0, |i| i + 1), ProviderId::Spotify);
            }
            if jamendo && !list.contains(&ProviderId::Jamendo) {
                list.push(ProviderId::Jamendo);
            }
            list.retain(|id| usable(*id));
            list
        }
    };

    // Default orders are narrowed to what is enabled; written ones must match.
    let mut order = |name: &str, written: Option<Vec<String>>, default: &[ProviderId]| match written
    {
        Some(list) => {
            let mut list = provider_list(name, &list, problems);
            list.retain(|id| !skipped.contains(id));
            for id in list.iter().filter(|id| !providers.contains(id)) {
                problems.check(false, format!("{name}: `{}` is not enabled", id.key()));
            }
            list
        }
        None => default
            .iter()
            .copied()
            .filter(|id| providers.contains(id))
            .collect(),
    };
    let mut search_order = order(
        "resolver.search_order",
        raw.search_order,
        &defaults.search_order,
    );
    search_order.retain(|id| spotify || *id != ProviderId::Spotify);
    let audio_order = order(
        "resolver.audio_order",
        raw.audio_order,
        &defaults.audio_order,
    );

    let base = CacheConfig::default();
    let cache = CacheConfig {
        search: cache.search.over(base.search),
        metadata: cache.metadata.over(base.metadata),
        stream: cache.stream.over(base.stream),
        negative: cache.negative.over(base.negative),
        stream_expiry_margin_seconds: cache
            .stream_expiry_margin_seconds
            .unwrap_or(base.stream_expiry_margin_seconds),
    };
    for (name, settings) in [
        ("search", cache.search),
        ("metadata", cache.metadata),
        ("stream", cache.stream),
        ("negative", cache.negative),
    ] {
        problems.check(
            settings.capacity == 0 || settings.ttl_seconds > 0,
            format!("cache.{name}.ttl_seconds must be positive (set capacity = 0 to disable)"),
        );
        problems.range(
            &format!("cache.{name}.capacity"),
            settings.capacity,
            0,
            1_000_000,
        );
        problems.range(
            &format!("cache.{name}.ttl_seconds"),
            settings.ttl_seconds,
            0,
            30 * 24 * 3600,
        );
        problems.range(
            &format!("cache.{name}.idle_seconds"),
            settings.idle_seconds,
            0,
            30 * 24 * 3600,
        );
    }

    let markets = raw.markets.unwrap_or(defaults.markets);
    problems.check(
        (1..=16).contains(&markets.len()),
        "resolver.markets must list 1..=16 countries",
    );
    for (index, market) in markets.iter().enumerate() {
        problems.check(
            market.len() == 2 && market.bytes().all(|b| b.is_ascii_uppercase()),
            format!("resolver.markets: `{market}` is not a two-letter upper-case country code"),
        );
        problems.check(
            !markets[..index].contains(market),
            format!("resolver.markets: `{market}` is listed twice"),
        );
    }
    let resolver = ResolverConfig {
        providers,
        search_order,
        audio_order,
        markets,
        skipped,
        request_timeout_ms: raw
            .request_timeout_ms
            .unwrap_or(defaults.request_timeout_ms),
        search_timeout_ms: raw.search_timeout_ms.unwrap_or(defaults.search_timeout_ms),
        max_concurrent_requests: raw
            .max_concurrent_requests
            .unwrap_or(defaults.max_concurrent_requests),
        max_response_bytes: raw
            .max_response_bytes
            .unwrap_or(defaults.max_response_bytes),
        credentials,
        cache,
    };
    problems.range(
        "resolver.request_timeout_ms",
        resolver.request_timeout_ms,
        100,
        MAX_TIMEOUT_MS,
    );
    problems.range(
        "resolver.search_timeout_ms",
        resolver.search_timeout_ms,
        100,
        MAX_TIMEOUT_MS,
    );
    problems.range(
        "resolver.max_concurrent_requests",
        resolver.max_concurrent_requests,
        1,
        256,
    );
    problems.range(
        "resolver.max_response_bytes",
        resolver.max_response_bytes,
        64 * 1024,
        64 * 1024 * 1024,
    );
    resolver
}

/// Ten accounts in all.
const MAX_EXTRA_TOKENS: usize = 9;

pub(super) fn build(raw: RawConfig) -> Result<Config, ConfigError> {
    let mut problems = Problems::default();
    let p = &mut problems;
    let RawConfig {
        mut bot,
        mut logging,
        features,
        resolver: raw_resolver,
        providers,
        cache,
        voice,
        limits,
        startup,
        storage,
        emojis,
    } = raw;

    let token = bot.token.expose();
    p.check(
        !token.is_empty(),
        "bot.token is required (or set the SERENYA_TOKEN environment variable)",
    );
    p.check(
        !token.chars().any(char::is_whitespace),
        "bot.token must not contain spaces",
    );
    p.check(
        bot.extra_tokens.len() <= MAX_EXTRA_TOKENS,
        format!("bot.extra_tokens takes at most {MAX_EXTRA_TOKENS} tokens"),
    );
    let mut seen = std::collections::BTreeSet::from([token]);
    let usable = bot.extra_tokens.iter().all(|extra| {
        let extra = extra.expose();
        !extra.is_empty() && !extra.chars().any(char::is_whitespace) && seen.insert(extra)
    });
    // The values are secrets: say which rule, never which token.
    p.check(
        usable,
        "bot.extra_tokens must be non-empty, without spaces, and differ from each other and from bot.token",
    );
    // A file name inside language_dir, never a path.
    p.check(
        (1..=32).contains(&bot.language.len())
            && bot
                .language
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "bot.language takes 1 to 32 letters, digits, '-' or '_'",
    );
    p.check(
        !bot.language_dir.trim().is_empty(),
        "bot.language_dir must not be empty",
    );
    if let Err(message) = validate_prefix(&bot.prefix) {
        p.check(false, format!("bot.prefix: {message}"));
    }
    p.check(
        (1..=64).contains(&bot.instance_id.len())
            && bot
                .instance_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "bot.instance_id must be 1..=64 letters, digits, `-` or `_`",
    );
    p.check(
        !bot.display_name.trim().is_empty() && bot.display_name.chars().count() <= 100,
        "bot.display_name must be 1..=100 characters",
    );
    for (name, value) in [
        ("bot.invite_url", &mut bot.invite_url),
        ("bot.support_url", &mut bot.support_url),
    ] {
        unset_if_blank(value);
        p.check(
            value.as_deref().is_none_or(|v| is_web_url(v, false)),
            format!("{name} must be an http or https URL"),
        );
    }

    unset_if_empty(&mut logging.webhook_url);
    if logging.webhook_enabled {
        p.check(
            logging.webhook_url.is_some(),
            "logging.webhook_url is required when the webhook is enabled",
        );
    }
    p.check(
        logging
            .webhook_url
            .as_ref()
            .is_none_or(|u| is_web_url(u.expose(), true)),
        "logging.webhook_url must be an https URL",
    );

    let mut seen = Vec::new();
    for effect in &features.dsp_effects {
        p.check(
            EFFECT_KEYS.contains(&effect.as_str()),
            format!("features.dsp_effects: unknown effect `{effect}`"),
        );
        p.check(
            !seen.contains(&effect),
            format!("features.dsp_effects lists `{effect}` twice"),
        );
        seen.push(effect);
    }
    p.check(
        features.import != Some(true) || features.playlists,
        "features.import requires features.playlists",
    );
    let features = Features {
        lyrics: features.lyrics,
        autoplay: features.autoplay,
        dsp: features.dsp,
        history: features.history,
        playlists: features.playlists,
        import: features.import.unwrap_or(features.playlists),
        dsp_effects: features.dsp_effects,
        smart_mix_experimental: features.smart_mix_experimental,
    };

    let resolver = resolver(raw_resolver, cache, providers.credentials, p);

    p.range(
        "voice.empty_channel_hold_seconds",
        voice.empty_channel_hold_seconds,
        1,
        WEEK_SECONDS,
    );
    p.range(
        "voice.idle_timeout_seconds",
        voice.idle_timeout_seconds,
        1,
        WEEK_SECONDS,
    );
    p.range(
        "voice.reconnect_cooldown_seconds",
        voice.reconnect_cooldown_seconds,
        1,
        3600,
    );

    p.range("limits.max_queue_size", limits.max_queue_size, 1, 100_000);
    p.range(
        "limits.max_collection_import",
        limits.max_collection_import,
        1,
        10_000,
    );
    p.range(
        "limits.max_playlists_per_user",
        limits.max_playlists_per_user,
        1,
        1000,
    );
    p.range(
        "limits.max_playlist_entries",
        limits.max_playlist_entries,
        1,
        20_000,
    );
    // Discord limits choice names to 100 characters.
    p.range("limits.playlist_name_max", limits.playlist_name_max, 8, 100);
    p.range(
        "limits.history_per_user",
        limits.history_per_user,
        1,
        10_000,
    );
    p.range(
        "limits.max_active_streams",
        limits.max_active_streams,
        1,
        10_000,
    );
    p.range(
        "limits.dsp_budget_units",
        limits.dsp_budget_units,
        1,
        1_000_000,
    );

    p.range(
        "startup.check_timeout_ms",
        startup.check_timeout_ms,
        1000,
        MAX_TIMEOUT_MS,
    );
    p.range(
        "startup.total_timeout_ms",
        startup.total_timeout_ms,
        1000,
        MAX_TIMEOUT_MS,
    );
    p.check(
        startup.total_timeout_ms >= startup.check_timeout_ms,
        "startup.total_timeout_ms must not be shorter than startup.check_timeout_ms",
    );

    p.check(
        !storage.path.as_os_str().is_empty(),
        "storage.path must not be empty",
    );

    // An empty value means "use the default".
    let mut emojis = emojis;
    for (key, emoji) in &emojis {
        p.check(
            key == "default" || ProviderId::ALL.iter().any(|id| id.key() == key),
            format!("emojis: unknown key `{key}`"),
        );
        p.check(
            emoji.chars().count() <= 100,
            format!("emojis.{key} must be at most 100 characters"),
        );
    }
    emojis.retain(|_, emoji| !emoji.trim().is_empty());

    if !problems.0.is_empty() {
        return Err(ConfigError::Invalid(problems.0));
    }
    Ok(Config {
        bot,
        logging,
        features,
        resolver,
        voice,
        limits,
        startup,
        storage,
        emojis,
    })
}
