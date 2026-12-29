//! The configuration in force, for `config show`: the file with defaults,
//! environment values and command-line overrides applied. A secret can only
//! come out of here as [`SET`].

use resonare::ProviderId;
use resonare::config::CacheSettings;
use serde_json::{Map, Value, json};

use super::{CREDENTIAL_KEYS, Config, Secret};

const SET: &str = "<set>";

fn shown(secret: Option<&Secret>) -> &'static str {
    if secret.is_some_and(|s| !s.is_empty()) {
        SET
    } else {
        ""
    }
}

fn names(providers: &[ProviderId]) -> Vec<&'static str> {
    providers.iter().map(|p| p.key()).collect()
}

fn cache(settings: &CacheSettings) -> Value {
    json!({
        "ttl-seconds": settings.ttl_seconds,
        "idle-seconds": settings.idle_seconds,
        "capacity": settings.capacity,
        "memory-budget-bytes": settings.memory_budget_bytes,
    })
}

impl Config {
    /// JSON, which is also valid YAML.
    pub fn effective(&self) -> Value {
        let Config {
            bot,
            logging,
            features,
            resolver,
            voice,
            limits,
            startup,
            storage,
            application_emojis,
        } = self;

        let mut bot_section = Map::new();
        for (key, token) in bot.accounts() {
            bot_section.insert(key, shown(Some(token)).into());
        }
        let rest = json!({
            "owner-id": bot.owner_id,
            "prefix": bot.prefix,
            "prefix-enabled": bot.prefix_enabled,
            "invite-url": bot.invite_url,
            "public-instances": bot.public_instances,
            "support-url": bot.support_url,
            "language": bot.language,
            "language-dir": bot.language_dir,
            "status-enabled": bot.status_enabled,
            "status-minutes": bot.status_minutes,
        });
        bot_section.extend(rest.as_object().cloned().unwrap_or_default());

        let webhooks: Map<String, Value> = logging
            .instances
            .iter()
            .map(|(account, hooks)| {
                let hooks = json!({
                    "webhook-url": shown(hooks.webhook_url.as_ref()),
                    "request-webhook-url": shown(hooks.request_webhook_url.as_ref()),
                });
                (account.clone(), hooks)
            })
            .collect();

        let c = &resolver.credentials;
        let values = [
            &c.spotify_sp_dc,
            &c.spotify_client_id,
            &c.spotify_client_secret,
            &c.jamendo_client_id,
            &c.audiomack_consumer_key,
            &c.audiomack_consumer_secret,
            &c.audius_app_name,
            &c.youtube_cookie,
            &c.netease_cookie,
            &c.qqmusic_cookie,
            &c.bilibili_cookie,
            &c.soundcloud_client_id,
            &c.twitch_auth_token,
        ];
        let credentials: Map<String, Value> = CREDENTIAL_KEYS
            .iter()
            .zip(values)
            .map(|(key, value)| ((*key).to_owned(), shown(value.as_ref()).into()))
            .collect();

        let rates: Map<String, Value> = resolver
            .request_rates
            .providers
            .iter()
            .map(|(id, rate)| (id.key().to_owned(), json!(rate)))
            .collect();

        json!({
            "bot": bot_section,
            "logging": {
                "level": logging.level.as_str(),
                "webhook-enabled": logging.webhook_enabled,
                "webhook-url": shown(logging.webhook_url.as_ref()),
                "webhook-min-level": logging.webhook_min_level.as_str(),
                "request-webhook-url": shown(logging.request_webhook_url.as_ref()),
                "instances": webhooks,
            },
            "features": {
                "lyrics": features.lyrics,
                "autoplay": features.autoplay,
                "dsp": features.dsp,
                "dsp-effects": features.dsp_effects,
                "history": features.history,
                "playlists": features.playlists,
                "import": features.import,
                "skip-segments": features.skip_segments,
                "segments-server": features.segments_server,
            },
            "resolver": {
                "providers": names(&resolver.providers),
                "search-order": names(&resolver.search_order),
                "search-select": resolver.search_select.as_str(),
                "audio-order": names(&resolver.audio_order),
                "skipped-without-credentials": names(&resolver.skipped),
                "markets": resolver.markets,
                "request-timeout-ms": resolver.request_timeout_ms,
                "search-timeout-ms": resolver.search_timeout_ms,
                "max-concurrent-requests": resolver.max_concurrent_requests,
                "requests-per-second": rates,
                "max-requests-per-second": resolver.request_rates.together,
                "max-response-bytes": resolver.max_response_bytes,
            },
            "providers": { "credentials": credentials },
            "cache": {
                "search": cache(&resolver.cache.search),
                "metadata": cache(&resolver.cache.metadata),
                "stream": cache(&resolver.cache.stream),
                "negative": cache(&resolver.cache.negative),
                "stream-expiry-margin-seconds": resolver.cache.stream_expiry_margin_seconds,
            },
            "voice": {
                "empty-channel-hold-seconds": voice.empty_channel_hold_seconds,
                "idle-timeout-seconds": voice.idle_timeout_seconds,
                "reconnect-cooldown-seconds": voice.reconnect_cooldown_seconds,
            },
            "limits": {
                "max-queue-size": limits.max_queue_size,
                "max-collection-import": limits.max_collection_import,
                "max-playlists-per-user": limits.max_playlists_per_user,
                "max-playlist-entries": limits.max_playlist_entries,
                "playlist-name-max": limits.playlist_name_max,
                "history-per-user": limits.history_per_user,
                "max-active-streams": limits.max_active_streams,
                "dsp-budget-units": limits.dsp_budget_units,
            },
            "startup": {
                "check-timeout-ms": startup.check_timeout_ms,
                "total-timeout-ms": startup.total_timeout_ms,
            },
            "storage": { "path": storage.path.display().to_string() },
            "application-emojis": application_emojis,
        })
    }
}
