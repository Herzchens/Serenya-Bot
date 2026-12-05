use super::*;

const EXAMPLE: &str = include_str!("../../../../config.example.toml");

const MINIMAL: &str = r#"
[bot]
token = "TOKEN-SECRET"
owner_id = 42
"#;

fn with(extra: &str) -> Result<Config, ConfigError> {
    Config::from_toml(&format!("{MINIMAL}\n{extra}"), None)
}

fn problems(result: Result<Config, ConfigError>) -> String {
    match result {
        Err(error @ (ConfigError::Invalid(_) | ConfigError::Parse { .. })) => error.to_string(),
        other => panic!("expected a configuration error, got {other:?}"),
    }
}

#[test]
fn minimal_file_gets_the_documented_defaults() {
    let config = with("").unwrap();
    assert_eq!(config.bot.prefix, "s.");
    assert!(config.bot.prefix_enabled);
    assert_eq!(config.voice.empty_channel_hold_seconds, 10_800);
    assert_eq!(config.voice.idle_timeout_seconds, 300);
    assert_eq!(config.limits.max_queue_size, 1000);
    assert_eq!(config.limits.max_collection_import, 500);
    assert_eq!(config.limits.max_playlists_per_user, 50);
    assert_eq!(config.limits.max_playlist_entries, 5000);
    assert_eq!(config.limits.playlist_name_max, 100);
    assert_eq!(config.limits.history_per_user, 500);
    assert!(config.features.import);
    // Spotify reads links without credentials; only its search needs them.
    assert!(config.resolver.is_enabled(ProviderId::Spotify));
    assert!(!config.resolver.is_enabled(ProviderId::Jamendo));
    assert!(!config.resolver.search_order.contains(&ProviderId::Spotify));

    let resonare = config.resonare_config();
    assert_eq!(resonare.max_collection_tracks, 500);
    assert_eq!(resonare.cache.search, CacheConfig::default().search);
    assert!(!resonare.allow_private_networks);
}

#[test]
fn shipped_example_is_a_placeholder_that_parses_once_filled_in() {
    let unfilled = problems(Config::from_toml(EXAMPLE, None));
    assert!(unfilled.contains("bot.token"), "{unfilled}");
    assert!(!unfilled.contains("bot.owner_id"), "{unfilled}");

    // The owner id is optional: the token is all a first start needs.
    let config = Config::from_toml(EXAMPLE, Some("t")).unwrap();
    assert_eq!(config.bot.owner_id, 0);
    let defaults = with("").unwrap();
    // The example documents the real defaults.
    assert_eq!(config.resolver.providers, defaults.resolver.providers);
    assert_eq!(config.resolver.audio_order, defaults.resolver.audio_order);
    assert_eq!(config.resolver.markets, defaults.resolver.markets);
    assert_eq!(config.resolver.search_order, defaults.resolver.search_order);
    assert_eq!(config.limits.max_queue_size, defaults.limits.max_queue_size);
    assert_eq!(config.resolver.cache.stream, defaults.resolver.cache.stream);
}

#[test]
fn environment_token_overrides_the_file() {
    let config = Config::from_toml(MINIMAL, Some("FROM-ENV")).unwrap();
    assert_eq!(config.bot.token.expose(), "FROM-ENV");
    let config = Config::from_toml(MINIMAL, Some("")).unwrap();
    assert_eq!(config.bot.token.expose(), "TOKEN-SECRET");
    let config = Config::from_toml("[bot]\nowner_id = 1", Some("FROM-ENV")).unwrap();
    assert_eq!(config.bot.token.expose(), "FROM-ENV");
}

#[test]
fn debug_output_never_contains_secrets() {
    let config = with(
        r#"
[logging]
webhook_enabled = true
webhook_url = "https://discord.com/api/webhooks/1/HOOK-SECRET"

[providers.credentials]
spotify_sp_dc = "DC-SECRET"
spotify_client_id = "ID-SECRET"
spotify_client_secret = "CS-SECRET"
jamendo_client_id = "JA-SECRET"
youtube_cookie = "YT-SECRET"
netease_cookie = "NE-SECRET"
"#,
    )
    .unwrap();
    let debug = format!("{config:?} {config:#?}");
    assert!(!debug.contains("SECRET"), "{debug}");
    assert!(debug.contains("[redacted]"));
    // The values still reach the resolver.
    assert_eq!(
        config
            .resonare_config()
            .credentials
            .spotify_sp_dc
            .as_deref(),
        Some("DC-SECRET")
    );
}

#[test]
fn errors_never_echo_secrets() {
    for text in [
        // Unterminated string on the token line.
        "[bot]\ntoken = \"TOKEN-SECRET\nowner_id = 1",
        // A secret pasted where another type is expected.
        "[bot]\nowner_id = \"TOKEN-SECRET\"",
        "[bot]\nprefix_enabled = \"TOKEN-SECRET\"",
        "[bot]\ntoken = \"TOKEN-SECRET\"\nowner_id = 1\n[logging]\nwebhook_url = \"ftp://TOKEN-SECRET\"",
        "[bot]\ntoken = \"TOKEN-SECRET \"\nowner_id = 1",
    ] {
        let message = problems(Config::from_toml(text, None));
        assert!(!message.contains("TOKEN-SECRET"), "{message}");
    }
}

#[test]
fn unknown_keys_are_rejected_with_their_location() {
    for extra in [
        "[bot.extra]\nx = 1",
        "[voice]\nhold = 1",
        "[startup]\nskip_preflight = true",
        "[providers.credentials]\nspotify_password = \"x\"",
        "[cache.search]\nsize = 1",
        "[unknown]\nx = 1",
    ] {
        let message = problems(with(extra));
        assert!(message.contains("line "), "{message}");
        assert!(message.contains("unknown"), "{message}");
    }
}

#[test]
fn every_problem_is_reported_at_once() {
    let message = problems(Config::from_toml(
        "[bot]\nprefix = \"a b\"\n[limits]\nmax_queue_size = 0\n\
         [startup]\ncheck_timeout_ms = 5000\ntotal_timeout_ms = 1000",
        None,
    ));
    for expected in [
        "bot.token",
        "bot.prefix",
        "limits.max_queue_size",
        "startup.total_timeout_ms",
    ] {
        assert!(message.contains(expected), "{expected}: {message}");
    }
}

#[test]
fn feature_dependencies_and_effect_keys_are_checked() {
    let config = with("[features]\nplaylists = false").unwrap();
    assert!(!config.features.import);
    assert!(problems(with("[features]\nplaylists = false\nimport = true")).contains("import"));
    assert!(problems(with("[features]\ndsp_effects = [\"9d\"]")).contains("9d"));
    assert!(problems(with("[features]\ndsp_effects = [\"8d\", \"8d\"]")).contains("twice"));

    let config = with("[features]\ndsp_effects = [\"8d\"]").unwrap();
    assert!(config.features.effect_allowed("8d"));
    assert!(!config.features.effect_allowed("mono"));
    let config = with("[features]\ndsp = false").unwrap();
    assert!(!config.features.effect_allowed("8d"));
}

#[test]
fn spotify_searches_only_with_credentials_and_jamendo_needs_them() {
    let config = with(
        "[resolver]\nproviders = [\"youtube\", \"spotify\", \"jamendo\"]\n\
         search_order = [\"spotify\", \"jamendo\", \"youtube\"]",
    )
    .unwrap();
    assert_eq!(
        config.resolver.providers,
        [ProviderId::YouTube, ProviderId::Spotify]
    );
    assert_eq!(config.resolver.search_order, [ProviderId::YouTube]);
    // Listing a provider that cannot run leaves it out and says so.
    assert_eq!(config.resolver.skipped, [ProviderId::Jamendo]);
    let message = problems(with("[resolver]\nproviders = [\"jamendo\"]"));
    assert!(message.contains("at least one provider"), "{message}");

    let config = with("[providers.credentials]\nspotify_sp_dc = \"x\"").unwrap();
    assert!(config.resolver.is_enabled(ProviderId::Spotify));
    assert!(config.resolver.search_order.contains(&ProviderId::Spotify));

    // An explicit list wins over the presence of credentials.
    let config = with(
        "[resolver]\nproviders = [\"youtube\", \"gdrive\"]\n\
         [providers.credentials]\nspotify_sp_dc = \"x\"",
    )
    .unwrap();
    assert_eq!(
        config.resolver.providers,
        [ProviderId::YouTube, ProviderId::GoogleDrive]
    );
    assert_eq!(config.resolver.audio_order, [ProviderId::YouTube]);

    let message = problems(with("[providers.credentials]\nspotify_client_id = \"x\""));
    assert!(message.contains("together"), "{message}");

    let message = problems(with(
        "[resolver]\nproviders = [\"youtube\"]\nsearch_order = [\"deezer\"]",
    ));
    assert!(message.contains("not enabled"), "{message}");
}

#[test]
fn markets_are_an_ordered_list_of_country_codes() {
    let config = with("").unwrap();
    assert_eq!(config.resolver.markets, ["US", "VN", "CN"]);
    let config = with("[resolver]\nmarkets = [\"VN\", \"JP\"]").unwrap();
    assert_eq!(config.resonare_config().markets, ["VN", "JP"]);
    for bad in ["[]", "[\"vn\"]", "[\"VNM\"]", "[\"VN\", \"VN\"]"] {
        let message = problems(with(&format!("[resolver]\nmarkets = {bad}")));
        assert!(message.contains("resolver.markets"), "{bad}: {message}");
    }
}

#[test]
fn partial_cache_tables_keep_the_other_defaults() {
    let config = with("[cache.search]\nttl_seconds = 900").unwrap();
    let search = config.resolver.cache.search;
    assert_eq!(search.ttl_seconds, 900);
    assert_eq!(search.capacity, CacheConfig::default().search.capacity);
    assert!(problems(with("[cache.stream]\nttl_seconds = 0")).contains("cache.stream"));
    with("[cache.stream]\nttl_seconds = 0\ncapacity = 0").unwrap();
}

#[test]
fn webhook_and_emojis_are_validated() {
    assert!(problems(with("[logging]\nwebhook_enabled = true")).contains("webhook_url"));
    with("[emojis]\nyoutube = \"x\"\ndefault = \"y\"").unwrap();
    let config = with("[emojis]\nyoutube = \"\"\ndefault = \"y\"").unwrap();
    assert_eq!(config.emojis.keys().collect::<Vec<_>>(), ["default"]);
    assert!(problems(with("[emojis]\nzing = \"x\"")).contains("zing"));
}

#[test]
fn load_reports_a_missing_file() {
    let error = Config::load("does/not/exist.toml").unwrap_err();
    assert!(matches!(error, ConfigError::Io { .. }));
}

#[test]
fn extra_bot_accounts_need_their_own_tokens() {
    let load = |extra: &str| {
        Config::from_toml(
            &format!("[bot]\ntoken = \"one\"\nextra_tokens = {extra}\n"),
            None,
        )
    };
    let config = load("[\"two\", \"three\"]").unwrap();
    assert_eq!(config.bot.extra_tokens.len(), 2);
    for bad in [
        "[\"one\"]",
        "[\"two\", \"two\"]",
        "[\"\"]",
        "[\"SECRET X\"]",
    ] {
        let error = load(bad).unwrap_err().to_string();
        assert!(error.contains("bot.extra_tokens"), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
    }
    let many: Vec<String> = (0..10).map(|n| format!("\"t{n}\"")).collect();
    assert!(load(&format!("[{}]", many.join(","))).is_err());
}
