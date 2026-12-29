//! Turns the parsed file into a [`Config`], collecting every problem.

use std::collections::BTreeMap;

use resonare::config::CacheConfig;
use resonare::{ProviderId, RequestRates, ResonareConfig};
use url::Url;

use super::{
    BotConfig, Config, ConfigError, Credentials, EFFECT_KEYS, Features, INSTANCE_SLOTS, Instance,
    RawCache, RawConfig, RawResolver, ResolverConfig, Secret,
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
/// Four rows of five buttons, which leaves one row of a message free.
const MAX_PUBLIC_INSTANCES: usize = 20;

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

/// Rates given replace the default of their provider only.
fn request_rates(
    given: &BTreeMap<String, u32>,
    together: Option<u32>,
    defaults: RequestRates,
    problems: &mut Problems,
) -> RequestRates {
    const MAX_RATE: u32 = 10_000;
    let names: Vec<String> = given.keys().cloned().collect();
    provider_list("resolver.requests-per-second", &names, problems);
    let mut rates = defaults;
    for (name, rate) in given {
        problems.range(
            &format!("resolver.requests-per-second.{name}"),
            *rate,
            0,
            MAX_RATE,
        );
        if let Ok(id) = name.parse() {
            rates.providers.insert(id, *rate);
        }
    }
    rates.together = together.unwrap_or(rates.together);
    problems.range(
        "resolver.max-requests-per-second",
        rates.together,
        0,
        MAX_RATE,
    );
    rates
}

fn credentials(mut c: Credentials, problems: &mut Problems) -> Credentials {
    for value in [
        &mut c.spotify_sp_dc,
        &mut c.spotify_client_id,
        &mut c.spotify_client_secret,
        &mut c.jamendo_client_id,
        &mut c.audiomack_consumer_key,
        &mut c.audiomack_consumer_secret,
        &mut c.audius_app_name,
        &mut c.youtube_cookie,
        &mut c.netease_cookie,
        &mut c.qqmusic_cookie,
        &mut c.bilibili_cookie,
        &mut c.soundcloud_client_id,
        &mut c.twitch_auth_token,
    ] {
        unset_if_empty(value);
    }
    problems.check(
        c.spotify_client_id.is_some() == c.spotify_client_secret.is_some(),
        "providers.credentials: spotify-client-id and spotify-client-secret must be set together",
    );
    problems.check(
        c.audiomack_consumer_key.is_some() == c.audiomack_consumer_secret.is_some(),
        "providers.credentials: audiomack-consumer-key and audiomack-consumer-secret must be set together",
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
    let audiomack = credentials.audiomack_consumer_key.is_some()
        && credentials.audiomack_consumer_secret.is_some();
    // Providers that cannot work without credentials. Spotify can: its links
    // are read from public pages, only searching it needs credentials.
    let usable = |id: ProviderId| match id {
        ProviderId::Jamendo => jamendo,
        ProviderId::Audiomack => audiomack,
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
            for id in [ProviderId::Jamendo, ProviderId::Audiomack] {
                if !list.contains(&id) {
                    list.push(id);
                }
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
        "resolver.search-order",
        raw.search_order,
        &defaults.search_order,
    );
    search_order.retain(|id| spotify || *id != ProviderId::Spotify);
    let audio_order = order(
        "resolver.audio-order",
        raw.audio_order,
        &defaults.audio_order,
    );

    let mut limits = CacheConfig::default();
    limits.search = cache.search.over(limits.search);
    limits.metadata = cache.metadata.over(limits.metadata);
    limits.stream = cache.stream.over(limits.stream);
    limits.negative = cache.negative.over(limits.negative);
    if let Some(margin) = cache.stream_expiry_margin_seconds {
        problems.range("cache.stream-expiry-margin-seconds", margin, 0, 24 * 3600);
        limits.stream_expiry_margin_seconds = margin;
    }
    let cache = limits;
    for (name, settings) in [
        ("search", cache.search),
        ("metadata", cache.metadata),
        ("stream", cache.stream),
        ("negative", cache.negative),
    ] {
        problems.check(
            settings.capacity == 0 || settings.ttl_seconds > 0,
            format!("cache.{name}.ttl-seconds must be positive (set capacity: 0 to disable)"),
        );
        problems.range(
            &format!("cache.{name}.capacity"),
            settings.capacity,
            0,
            1_000_000,
        );
        problems.range(
            &format!("cache.{name}.memory-budget-bytes"),
            settings.memory_budget_bytes,
            0,
            1 << 30,
        );
        problems.range(
            &format!("cache.{name}.ttl-seconds"),
            settings.ttl_seconds,
            0,
            30 * 24 * 3600,
        );
        problems.range(
            &format!("cache.{name}.idle-seconds"),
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
    let request_rates = request_rates(
        &raw.requests_per_second,
        raw.max_requests_per_second,
        defaults.request_rates,
        problems,
    );
    let resolver = ResolverConfig {
        providers,
        search_order,
        search_select: raw.search_select,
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
        request_rates,
        max_response_bytes: raw
            .max_response_bytes
            .unwrap_or(defaults.max_response_bytes),
        credentials,
        cache,
    };
    problems.range(
        "resolver.request-timeout-ms",
        resolver.request_timeout_ms,
        100,
        MAX_TIMEOUT_MS,
    );
    problems.range(
        "resolver.search-timeout-ms",
        resolver.search_timeout_ms,
        100,
        MAX_TIMEOUT_MS,
    );
    problems.range(
        "resolver.max-concurrent-requests",
        resolver.max_concurrent_requests,
        1,
        256,
    );
    problems.range(
        "resolver.max-response-bytes",
        resolver.max_response_bytes,
        64 * 1024,
        64 * 1024 * 1024,
    );
    resolver
}

pub(super) fn build(raw: RawConfig) -> Result<Config, ConfigError> {
    let mut problems = Problems::default();
    let p = &mut problems;
    let RawConfig {
        bot: mut raw_bot,
        mut logging,
        features,
        resolver: raw_resolver,
        providers,
        cache,
        voice,
        limits,
        startup,
        storage,
        application_emojis,
    } = raw;

    // The values are secrets: name the key, never the token.
    let mut seen = std::collections::BTreeMap::<String, String>::new();
    let mut check_token = |p: &mut Problems, key: String, token: &str| {
        p.check(
            token.bytes().all(|b| b.is_ascii_graphic()),
            format!("bot.{key} must not contain spaces or other characters a token cannot have"),
        );
        if let Some(other) = seen.insert(token.to_owned(), key.clone()) {
            p.check(false, format!("bot.{key} repeats the token of bot.{other}"));
        }
    };
    let token = raw_bot.bot_token.clone();
    p.check(
        !token.expose().is_empty(),
        "bot.bot-token is required (or set the SERENYA_TOKEN environment variable)",
    );
    if !token.expose().is_empty() {
        check_token(p, "bot-token".into(), token.expose());
    }
    let mut instances = Vec::new();
    for (slot, secret) in (1..).zip(raw_bot.slots()) {
        if !secret.expose().is_empty() {
            check_token(p, format!("instance-{slot}"), secret.expose());
            instances.push(Instance {
                slot,
                token: secret.clone(),
            });
        }
    }
    let mut bot = BotConfig {
        token,
        instances,
        owner_id: raw_bot.owner_id,
        prefix: raw_bot.prefix,
        prefix_enabled: raw_bot.prefix_enabled,
        invite_url: raw_bot.invite_url,
        public_instances: raw_bot.public_instances,
        support_url: raw_bot.support_url,
        language: raw_bot.language,
        selected: Vec::new(),
        language_dir: raw_bot.language_dir,
        status_enabled: raw_bot.status_enabled,
        status_minutes: raw_bot.status_minutes,
    };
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
        "bot.language-dir must not be empty",
    );
    p.check(
        (1..=1440).contains(&bot.status_minutes),
        "bot.status-minutes must be 1 to 1440",
    );
    if let Err(message) = validate_prefix(&bot.prefix) {
        p.check(false, format!("bot.prefix: {message}"));
    }
    for (name, value) in [
        ("bot.invite-url", &mut bot.invite_url),
        ("bot.support-url", &mut bot.support_url),
    ] {
        unset_if_blank(value);
        p.check(
            value.as_deref().is_none_or(|v| is_web_url(v, false)),
            format!("{name} must be an http or https URL"),
        );
    }

    p.check(
        bot.public_instances.len() <= MAX_PUBLIC_INSTANCES,
        format!("bot.public-instances takes at most {MAX_PUBLIC_INSTANCES} entries"),
    );
    let mut names = std::collections::BTreeSet::new();
    for (index, instance) in bot.public_instances.iter_mut().enumerate() {
        let key = format!("bot.public-instances[{index}]");
        instance.name = instance.name.trim().to_owned();
        p.check(
            (1..=80).contains(&instance.name.chars().count()),
            format!("{key}.name takes 1 to 80 characters"),
        );
        p.check(
            names.insert(instance.name.to_lowercase()),
            format!("{key}.name is used twice"),
        );
        // Discord refuses a button with a longer address.
        p.check(
            is_web_url(&instance.invite_url, false) && instance.invite_url.len() <= 512,
            format!("{key}.invite-url must be an http or https URL of at most 512 characters"),
        );
    }

    unset_if_empty(&mut logging.webhook_url);
    unset_if_empty(&mut logging.request_webhook_url);
    for (account, hooks) in &mut logging.instances {
        unset_if_empty(&mut hooks.webhook_url);
        unset_if_empty(&mut hooks.request_webhook_url);
        let slot = account
            .strip_prefix("instance-")
            .and_then(|n| n.parse::<u8>().ok());
        p.check(
            account == "bot-token" || slot.is_some_and(|n| (1..=INSTANCE_SLOTS).contains(&n)),
            "logging.instances keys are bot-token or instance-1 to instance-9",
        );
    }
    if logging.webhook_enabled {
        p.check(
            logging.webhook_url.is_some()
                || logging.instances.values().any(|h| h.webhook_url.is_some()),
            "logging.webhook-url is required when the webhook is enabled",
        );
    }
    p.check(
        logging.webhooks().all(|u| is_web_url(u.expose(), true)),
        "logging webhook URLs must be https URLs",
    );

    let mut seen = Vec::new();
    for effect in &features.dsp_effects {
        p.check(
            EFFECT_KEYS.contains(&effect.as_str()),
            format!("features.dsp-effects: unknown effect `{effect}`"),
        );
        p.check(
            !seen.contains(&effect),
            format!("features.dsp-effects lists `{effect}` twice"),
        );
        seen.push(effect);
    }
    p.check(
        features.import != Some(true) || features.playlists,
        "features.import requires features.playlists",
    );
    p.check(
        is_web_url(&features.segments_server, false),
        "features.segments-server must be an http or https URL",
    );
    let features = Features {
        lyrics: features.lyrics,
        autoplay: features.autoplay,
        dsp: features.dsp,
        history: features.history,
        playlists: features.playlists,
        import: features.import.unwrap_or(features.playlists),
        dsp_effects: features.dsp_effects,
        skip_segments: features.skip_segments,
        segments_server: features.segments_server,
    };

    let resolver = resolver(raw_resolver, cache, providers.credentials, p);

    p.range(
        "voice.empty-channel-hold-seconds",
        voice.empty_channel_hold_seconds,
        1,
        WEEK_SECONDS,
    );
    p.range(
        "voice.idle-timeout-seconds",
        voice.idle_timeout_seconds,
        1,
        WEEK_SECONDS,
    );
    p.range(
        "voice.reconnect-cooldown-seconds",
        voice.reconnect_cooldown_seconds,
        1,
        3600,
    );

    p.range("limits.max-queue-size", limits.max_queue_size, 1, 100_000);
    p.range(
        "limits.max-collection-import",
        limits.max_collection_import,
        1,
        10_000,
    );
    p.range(
        "limits.max-playlists-per-user",
        limits.max_playlists_per_user,
        1,
        1000,
    );
    p.range(
        "limits.max-playlist-entries",
        limits.max_playlist_entries,
        1,
        20_000,
    );
    // Discord limits choice names to 100 characters.
    p.range("limits.playlist-name-max", limits.playlist_name_max, 8, 100);
    p.range(
        "limits.history-per-user",
        limits.history_per_user,
        1,
        super::HISTORY_CAP,
    );
    p.range(
        "limits.max-active-streams",
        limits.max_active_streams,
        1,
        10_000,
    );
    p.range(
        "limits.dsp-budget-units",
        limits.dsp_budget_units,
        1,
        1_000_000,
    );

    p.range(
        "startup.check-timeout-ms",
        startup.check_timeout_ms,
        1000,
        MAX_TIMEOUT_MS,
    );
    p.range(
        "startup.total-timeout-ms",
        startup.total_timeout_ms,
        1000,
        MAX_TIMEOUT_MS,
    );
    p.check(
        startup.total_timeout_ms >= startup.check_timeout_ms,
        "startup.total-timeout-ms must not be shorter than startup.check-timeout-ms",
    );

    p.check(
        !storage.path.as_os_str().is_empty(),
        "storage.path must not be empty",
    );

    let mut owned = std::collections::BTreeMap::new();
    for (application, mut set) in application_emojis {
        let id = application.parse::<u64>().ok().filter(|&id| id != 0);
        p.check(
            id.is_some(),
            "application-emojis: keys must be application IDs",
        );
        set.retain(|name, _| !super::RETIRED_EMOJIS.contains(&name.as_str()));
        for (name, emoji) in &set {
            p.check(
                emoji_name(name) && emoji.chars().count() <= 100,
                format!("application-emojis: unknown or oversized entry `{name}`"),
            );
        }
        set.retain(|_, emoji| !emoji.trim().is_empty());
        if let Some(id) = id {
            owned.insert(id, set);
        }
    }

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
        application_emojis: owned,
    })
}

fn emoji_name(name: &str) -> bool {
    super::UI_EMOJIS.contains(&name) || ProviderId::ALL.iter().any(|id| id.key() == name)
}
