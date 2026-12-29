use super::*;

const EXAMPLE: &str = include_str!("../../../../config.example.yml");
const MINIMAL: &str = "bot:\n  bot-token: TOKEN-SECRET\n  owner-id: 42\n";

fn with(extra: &str) -> Result<Config, ConfigError> {
    Config::from_yaml(&format!("{MINIMAL}{extra}"), None)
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
    assert_eq!(config.limits.history_per_user, 100);
    assert!(config.features.import);
    // Spotify reads links without credentials; only its search needs them.
    assert!(config.resolver.providers.contains(&ProviderId::Spotify));
    assert!(!config.resolver.providers.contains(&ProviderId::Jamendo));
    assert!(!config.resolver.providers.contains(&ProviderId::Audiomack));
    assert!(!config.resolver.search_order.contains(&ProviderId::Spotify));

    let resonare = config.resonare_config();
    assert_eq!(resonare.max_collection_tracks, 500);
    assert_eq!(resonare.cache.search, CacheConfig::default().search);
    assert!(!resonare.allow_private_networks);
}

#[test]
fn shipped_example_is_a_placeholder_that_parses_once_filled_in() {
    let unfilled = problems(Config::from_yaml(EXAMPLE, None));
    assert!(unfilled.contains("bot.bot-token"), "{unfilled}");
    assert!(!unfilled.contains("bot.owner-id"), "{unfilled}");

    // The owner id is optional: the token is all a first start needs.
    let config = Config::from_yaml(EXAMPLE, Some("t")).unwrap();
    assert_eq!(config.bot.owner_id, 0);
    let defaults = with("").unwrap();
    // The example documents the real defaults.
    assert_eq!(config.resolver.providers, defaults.resolver.providers);
    assert_eq!(config.resolver.audio_order, defaults.resolver.audio_order);
    assert_eq!(config.resolver.markets, defaults.resolver.markets);
    assert_eq!(config.resolver.search_order, defaults.resolver.search_order);
    assert_eq!(
        config.resolver.search_select,
        defaults.resolver.search_select
    );
    assert_eq!(
        config.resolver.request_rates,
        defaults.resolver.request_rates
    );
    assert_eq!(config.limits.max_queue_size, defaults.limits.max_queue_size);
    assert_eq!(config.resolver.cache.stream, defaults.resolver.cache.stream);
}

#[test]
fn a_request_rate_is_changed_for_its_provider_only() {
    use resonare::ProviderId as P;

    let rates = |yaml: &str| with(yaml).unwrap().resonare_config().request_rates;
    let defaults = rates("");
    assert_eq!(
        (defaults.of(P::YouTube), defaults.of(P::YouTubeMusic)),
        (10, 10)
    );
    assert_eq!((defaults.of(P::Bandcamp), defaults.together), (0, 0));

    let changed = rates(
        "resolver:\n  requests-per-second:\n    youtube: 0\n    bandcamp: 5\n  max-requests-per-second: 50\n",
    );
    assert_eq!(
        (changed.of(P::YouTube), changed.of(P::YouTubeMusic)),
        (0, 10)
    );
    assert_eq!((changed.of(P::Bandcamp), changed.together), (5, 50));

    let wrong = problems(with(
        "resolver:\n  requests-per-second:\n    nowhere: 5\n    deezer: 20000\n",
    ));
    assert!(wrong.contains("unknown provider `nowhere`"), "{wrong}");
    assert!(wrong.contains("requests-per-second.deezer"), "{wrong}");
}

#[test]
fn environment_tokens_override_the_file_and_fill_slots() {
    let config = Config::from_yaml(MINIMAL, Some("FROM-ENV")).unwrap();
    assert_eq!(config.bot.token.expose(), "FROM-ENV");
    let config = Config::from_yaml(MINIMAL, Some("")).unwrap();
    assert_eq!(config.bot.token.expose(), "TOKEN-SECRET");

    let text = "bot:\n  instance-2: FILE-TWO\n  instance-5: FILE-FIVE\n";
    let config = Config::from_yaml_with(text, |name| match name {
        "SERENYA_TOKEN" => Some("primary".into()),
        "SERENYA_TOKEN_2" => Some(" env-two ".into()),
        "SERENYA_TOKEN_9" => Some("env-nine".into()),
        "SERENYA_TOKEN_5" => Some(String::new()),
        _ => None,
    })
    .unwrap();
    let accounts: Vec<_> = config
        .bot
        .accounts()
        .into_iter()
        .map(|(key, token)| (key, token.expose().to_owned()))
        .collect();
    let expected = [
        ("bot-token", "primary"),
        ("instance-2", "env-two"),
        ("instance-5", "FILE-FIVE"),
        ("instance-9", "env-nine"),
    ];
    assert_eq!(
        accounts,
        expected.map(|(k, v)| (k.to_owned(), v.to_owned()))
    );
}

#[test]
fn debug_output_never_contains_secrets() {
    let config = with(
        r#"  instance-1: INSTANCE-SECRET
logging:
  webhook-enabled: true
  webhook-url: "https://discord.com/api/webhooks/1/HOOK-SECRET"
providers:
  credentials:
    spotify-sp-dc: DC-SECRET
    spotify-client-id: ID-SECRET
    spotify-client-secret: CS-SECRET
    jamendo-client-id: JA-SECRET
    audiomack-consumer-key: AK-SECRET
    audiomack-consumer-secret: AS-SECRET
    youtube-cookie: YT-SECRET
    netease-cookie: NE-SECRET
    twitch-auth-token: TW-SECRET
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
    let twitch = config.resonare_config().credentials.twitch_auth_token;
    assert_eq!(twitch.as_deref(), Some("TW-SECRET"));
}

#[test]
fn errors_never_echo_secrets() {
    for text in [
        // Unterminated string on the token line.
        "bot:\n  bot-token: \"TOKEN-SECRET\n  owner-id: 1",
        // A secret pasted where another type is expected.
        "bot:\n  owner-id: TOKEN-SECRET",
        "bot:\n  prefix-enabled: TOKEN-SECRET",
        "bot: TOKEN-SECRET",
        "bot:\n  bot-token: TOKEN-SECRET\nlogging:\n  webhook-url: ftp://TOKEN-SECRET",
        "bot:\n  bot-token: \"TOKEN-SECRET x\"",
        "bot:\n  bot-token: TOKEN-SECRET\n  instance-3: TOKEN-SECRET",
        "bot:\n  bot-token: TOKEN-SECRET\n  bot-token: TOKEN-SECRET",
        "bot:\n  bot-token: *TOKEN-SECRET",
    ] {
        let message = problems(Config::from_yaml(text, None));
        assert!(!message.contains("TOKEN-SECRET"), "{message}");
    }
}

#[test]
fn repeated_keys_aliases_merges_and_extra_documents_are_rejected() {
    for text in [
        "bot:\n  owner-id: 1\n  owner-id: 2\n",
        "voice: {}\nvoice: {}\n",
        "bot:\n  prefix: &p \"s.\"\n  language: *p\n",
        "cache:\n  search: &s\n    capacity: 1\n  stream:\n    <<: *s\n",
        "voice: {}\n---\nvoice: {}\n",
    ] {
        problems(Config::from_yaml(text, Some("t")));
    }
}

#[test]
fn wrong_types_are_rejected() {
    for extra in [
        "  prefix-enabled: \"true\"\n",
        "limits:\n  max-queue-size: many\n",
        "limits:\n  max-queue-size: -1\n",
        "resolver:\n  markets: US\n",
        "features:\n  dsp: yes\n",
    ] {
        problems(with(extra));
    }
}

#[test]
fn sections_may_be_left_empty() {
    Config::from_yaml("bot:\nlogging:\nvoice:\n", Some("t")).unwrap();
}

#[test]
fn unknown_keys_are_rejected_with_their_location() {
    for extra in [
        "  extra: 1\n",
        "  instance-10: x\n",
        "  instance-0: x\n",
        "  extra-tokens: []\n",
        "  token: x\n",
        "voice:\n  hold: 1\n",
        "voice:\n  idle_timeout_seconds: 5\n",
        "startup:\n  skip-preflight: true\n",
        "providers:\n  credentials:\n    spotify-password: x\n",
        "cache:\n  search:\n    size: 1\n",
        "unknown:\n  x: 1\n",
    ] {
        let message = problems(with(extra));
        assert!(message.contains("line "), "{extra}: {message}");
        assert!(message.contains("unknown"), "{extra}: {message}");
    }
}

#[test]
fn every_problem_is_reported_at_once() {
    let message = problems(Config::from_yaml(
        "bot:\n  prefix: \"a b\"\nlimits:\n  max-queue-size: 0\n\
         startup:\n  check-timeout-ms: 5000\n  total-timeout-ms: 1000\n",
        None,
    ));
    for expected in [
        "bot.bot-token",
        "bot.prefix",
        "limits.max-queue-size",
        "startup.total-timeout-ms",
    ] {
        assert!(message.contains(expected), "{expected}: {message}");
    }
}

#[test]
fn feature_dependencies_and_effect_keys_are_checked() {
    let features = |body: &str| with(&format!("features:\n{body}"));
    let config = features("  playlists: false\n").unwrap();
    assert!(!config.features.import);
    assert!(problems(features("  playlists: false\n  import: true\n")).contains("import"));
    assert!(problems(features("  dsp-effects: [9d]\n")).contains("9d"));
    assert!(problems(features("  dsp-effects: [8d, 8d]\n")).contains("twice"));

    let config = features("  dsp-effects: [8d]\n").unwrap();
    assert!(config.features.effect_allowed("8d"));
    assert!(!config.features.effect_allowed("mono"));
    let config = features("  dsp: false\n").unwrap();
    assert!(!config.features.effect_allowed("8d"));
}

/// Files from when Smart Mix was an experiment must still start the bot.
#[test]
fn the_old_smart_mix_switch_is_accepted() {
    for value in ["true", "false"] {
        let config = with(&format!("features:\n  smart-mix-experimental: {value}\n"));
        assert!(config.unwrap().features.effect_allowed("smart-mix"));
    }
}

#[test]
fn spotify_searches_only_with_credentials_and_jamendo_needs_them() {
    let config = with(
        "resolver:\n  providers: [youtube, spotify, jamendo]\n\
         \x20 search-order: [spotify, jamendo, youtube]\n",
    )
    .unwrap();
    assert_eq!(
        config.resolver.providers,
        [ProviderId::YouTube, ProviderId::Spotify]
    );
    assert_eq!(config.resolver.search_order, [ProviderId::YouTube]);
    // Listing a provider that cannot run leaves it out and says so.
    assert_eq!(config.resolver.skipped, [ProviderId::Jamendo]);
    let message = problems(with("resolver:\n  providers: [jamendo]\n"));
    assert!(message.contains("at least one provider"), "{message}");

    let half = "providers:\n  credentials:\n    audiomack-consumer-key: x\n";
    let message = problems(with(half));
    assert!(message.contains("must be set together"), "{message}");
    let whole = format!("{half}    audiomack-consumer-secret: y\n");
    let config = with(&whole).unwrap();
    assert!(config.resolver.providers.contains(&ProviderId::Audiomack));
    let given = config.resonare_config().credentials;
    assert_eq!(given.audiomack_consumer_key.as_deref(), Some("x"));
    assert_eq!(given.audiomack_consumer_secret.as_deref(), Some("y"));

    let config = with("providers:\n  credentials:\n    spotify-sp-dc: x\n").unwrap();
    assert!(config.resolver.providers.contains(&ProviderId::Spotify));
    assert!(config.resolver.search_order.contains(&ProviderId::Spotify));

    // An explicit list wins over the presence of credentials.
    let config = with(
        "resolver:\n  providers: [youtube, gdrive]\n\
         providers:\n  credentials:\n    spotify-sp-dc: x\n",
    )
    .unwrap();
    assert_eq!(
        config.resolver.providers,
        [ProviderId::YouTube, ProviderId::GoogleDrive]
    );
    assert_eq!(config.resolver.audio_order, [ProviderId::YouTube]);

    let message = problems(with(
        "providers:\n  credentials:\n    spotify-client-id: x\n",
    ));
    assert!(message.contains("together"), "{message}");

    let message = problems(with(
        "resolver:\n  providers: [youtube]\n  search-order: [deezer]\n",
    ));
    assert!(message.contains("not enabled"), "{message}");
}

#[test]
fn markets_are_an_ordered_list_of_country_codes() {
    let config = with("").unwrap();
    assert_eq!(config.resolver.markets, ["US", "VN", "CN"]);
    let config = with("resolver:\n  markets: [VN, JP]\n").unwrap();
    assert_eq!(config.resonare_config().markets, ["VN", "JP"]);
    for bad in ["[]", "[vn]", "[VNM]", "[VN, VN]"] {
        let message = problems(with(&format!("resolver:\n  markets: {bad}\n")));
        assert!(message.contains("resolver.markets"), "{bad}: {message}");
    }
}

#[test]
fn partial_cache_tables_keep_the_other_defaults() {
    let config = with("cache:\n  search:\n    ttl-seconds: 900\n").unwrap();
    let search = config.resolver.cache.search;
    assert_eq!(search.ttl_seconds, 900);
    assert_eq!(search.capacity, CacheConfig::default().search.capacity);
    let stream = |body: &str| with(&format!("cache:\n  stream:\n{body}"));
    assert!(problems(stream("    ttl-seconds: 0\n")).contains("cache.stream"));
    stream("    ttl-seconds: 0\n    capacity: 0\n").unwrap();
}

#[test]
fn webhook_is_validated() {
    assert!(problems(with("logging:\n  webhook-enabled: true\n")).contains("webhook-url"));
    // Emojis are recorded per application now.
    assert!(with("emojis:\n  youtube: x\n").is_err());
}

#[test]
fn recorded_emojis_that_were_retired_are_passed_over() {
    let load = |name: &str| with(&format!("application-emojis:\n  \"5\":\n    {name}: x\n"));
    assert!(load("bar_end_full").unwrap().application_emojis[&5].is_empty());
    assert!(load("bar_cursor").unwrap().application_emojis[&5].contains_key("bar_cursor"));
    assert!(load("nonsense").is_err());
}

#[test]
fn load_reports_a_missing_file() {
    let error = Config::load("does/not/exist.yml").unwrap_err();
    assert!(matches!(error, ConfigError::Io { .. }));
}

#[test]
fn instance_slots_may_have_gaps_and_need_their_own_tokens() {
    let load = |body: &str| Config::from_yaml(&format!("bot:\n  bot-token: one\n{body}"), None);
    let config = load("  instance-1: \"\"\n  instance-4: two\n  instance-9: three\n").unwrap();
    let slots: Vec<_> = config.bot.instances.iter().map(|i| i.slot).collect();
    assert_eq!(slots, [4, 9]);
    assert!(load("").unwrap().bot.instances.is_empty());
    for bad in [
        "  instance-2: one\n",
        "  instance-2: two\n  instance-3: two\n",
        "  instance-2: SECRET X\n",
    ] {
        let error = load(bad).unwrap_err().to_string();
        assert!(error.contains("bot.instance-"), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
    }
}

#[test]
fn credentials_are_edited_without_touching_the_rest() {
    let text = "# keep\nbot:\n  bot-token: t # mine\nproviders:\n  credentials:\n    # note\n    youtube-cookie: \"old # not a comment\" # why\n    netease-cookie: >\n      folded\n      value\nvoice:\n  idle-timeout-seconds: 9\n";
    let new = set_credentials(
        text,
        &[
            ("youtube-cookie", "a\"b\\c".into()),
            ("netease-cookie", String::new()),
            ("spotify-sp-dc", "dc".into()),
        ],
    )
    .unwrap();
    for kept in [
        "# keep",
        "# mine",
        "# note",
        "# why",
        "idle-timeout-seconds: 9",
    ] {
        assert!(new.contains(kept), "{kept}: {new}");
    }
    assert!(!new.contains("folded"), "{new}");
    assert_eq!(
        credential_names(&new)
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        ["spotify-sp-dc", "youtube-cookie"]
    );
    for start in ["", "bot:\n  bot-token: t\n", "providers:\n"] {
        let new = set_credentials(start, &[("spotify-sp-dc", "dc".into())]).unwrap();
        assert!(
            credential_names(&new).unwrap().contains("spotify-sp-dc"),
            "{new}"
        );
    }
    let flow = "providers: {credentials: {youtube-cookie: SECRET}}\n";
    let error = set_credentials(flow, &[("youtube-cookie", "x".into())]).unwrap_err();
    assert!(!error.to_string().contains("SECRET"));
}

#[test]
fn history_can_be_kept_shorter_but_not_longer_than_the_cap() {
    let with = |n: u32| {
        let text = format!(
            "bot:
  bot-token: t
limits:
  history-per-user: {n}
"
        );
        Config::from_yaml_with(&text, |_| None)
    };
    let default = Config::from_yaml_with(
        "bot:
  bot-token: t
",
        |_| None,
    )
    .unwrap();
    assert_eq!(default.limits.history_per_user, 100);
    assert_eq!(with(10).unwrap().limits.history_per_user, 10);
    assert!(with(101).is_err());
}

#[test]
fn overrides_narrow_a_run_and_refuse_what_is_not_there() {
    let text = "bot:\n  bot-token: t\n  instance-2: u\n  owner-id: 1\n\
                resolver:\n  providers: [direct, deezer]\n\
                logging:\n  webhook-enabled: true\n  webhook-url: https://example.test/hook\n";
    let load = || Config::from_yaml(text, None).unwrap();
    let mut config = load();
    config
        .apply(&Overrides {
            log_level: Some(LogLevel::Debug),
            instances: vec!["instance-2".into()],
            exclude_providers: vec![ProviderId::Deezer],
            no_webhook: true,
            ..Overrides::default()
        })
        .unwrap();
    let accounts: Vec<_> = config.bot.accounts().into_iter().map(|a| a.0).collect();
    assert_eq!(accounts, ["instance-2"]);
    assert_eq!(config.resolver.providers, [ProviderId::Direct]);
    assert_eq!(config.logging.level, LogLevel::Debug);
    assert!(!config.logging.webhook_enabled);

    for refused in [
        Overrides {
            instances: vec!["instance-9".into()],
            ..Overrides::default()
        },
        Overrides {
            only_providers: vec![ProviderId::YouTube],
            ..Overrides::default()
        },
        Overrides {
            exclude_providers: vec![ProviderId::Direct, ProviderId::Deezer],
            ..Overrides::default()
        },
    ] {
        assert!(load().apply(&refused).is_err(), "{refused:?}");
    }
}

#[test]
fn credentials_can_come_from_the_environment_and_are_never_shown() {
    assert_eq!(credential_env("youtube-cookie"), "SERENYA_YOUTUBE_COOKIE");
    let text = "bot:\n  bot-token: hunter2\n  owner-id: 1\n\
                providers:\n  credentials:\n    youtube-cookie: hunter3\n    netease-cookie: ''\n";
    let config = Config::from_yaml_with(text, |name| {
        (name == "SERENYA_YOUTUBE_COOKIE").then(|| "from-env".to_owned())
    })
    .unwrap();
    let cookie = config.resolver.credentials.youtube_cookie.unwrap();
    assert_eq!(cookie.expose(), "from-env");

    // What is shown is what runs: defaults and environment values included.
    let text_with_hooks = format!(
        "{text}logging:\n  instances:\n    bot-token:\n      \
         request-webhook-url: https://example.test/hunter4\n"
    );
    let shown = Config::from_yaml_with(&text_with_hooks, |name| {
        (name == "SERENYA_BILIBILI_COOKIE").then(|| "hunter5".to_owned())
    })
    .unwrap()
    .effective();
    assert!(!shown.to_string().contains("hunter"), "{shown}");
    let credentials = &shown["providers"]["credentials"];
    assert_eq!(credentials["bilibili-cookie"], "<set>");
    assert_eq!(credentials["netease-cookie"], "");
    assert_eq!(shown["bot"]["bot-token"], "<set>");
    assert_eq!(shown["bot"]["prefix"], "s.");
    assert_eq!(
        shown["logging"]["instances"]["bot-token"]["request-webhook-url"],
        "<set>"
    );
}

#[test]
fn public_instances_are_a_checked_list_of_names_and_links() {
    let config = with(concat!(
        "  public-instances:\n",
        "    - name: ' First '\n",
        "      invite-url: https://discord.com/oauth2/authorize?scope=bot&client_id=123\n",
        "    - name: Second\n",
        "      invite-url: https://example.com/second\n",
    ))
    .unwrap();
    let listed = &config.bot.public_instances;
    assert_eq!(listed[0].name, "First");
    assert_eq!(listed[0].application_id(), Some(123));
    assert_eq!(listed[1].application_id(), None);
    assert!(with("").unwrap().bot.public_instances.is_empty());

    let wrong = problems(with(concat!(
        "  public-instances:\n",
        "    - {name: '', invite-url: https://example.com}\n",
        "    - {name: a, invite-url: 'javascript:alert(1)'}\n",
        "    - {name: A, invite-url: https://example.com}\n",
    )));
    for expected in ["[0].name", "[1].invite-url", "[2].name is used twice"] {
        assert!(wrong.contains(expected), "{expected}: {wrong}");
    }
}

#[test]
fn the_status_is_updated_every_five_minutes_unless_told_otherwise() {
    let bot = with("").unwrap().bot;
    assert_eq!((bot.status_enabled, bot.status_minutes), (true, 5));
    let bot = with("  status-enabled: false\n  status-minutes: 1\n")
        .unwrap()
        .bot;
    assert_eq!((bot.status_enabled, bot.status_minutes), (false, 1));
    for wrong in ["0", "1441"] {
        let told = problems(with(&format!("  status-minutes: {wrong}\n")));
        assert!(told.contains("status-minutes"), "{told}");
    }
}

/// The example with its secrets filled in, so that it is valid.
fn whole_example() -> String {
    let text = EXAMPLE.replace("\r\n", "\n");
    let text = with_line(&text, "bot-token:", "  bot-token: \"TOKEN\"");
    with_line(&text, "owner-id:", "  owner-id: 42")
}

fn with_line(text: &str, key: &str, new: &str) -> String {
    let is_it = |line: &&str| line.trim_start().starts_with(key);
    let old = text.lines().find(is_it).unwrap();
    text.replacen(old, new, 1)
}

#[test]
fn no_number_is_too_large_to_be_refused() {
    let text = whole_example();
    Config::from_yaml(&text, None).unwrap();
    let (mut tried, mut taken) = (0, Vec::<String>::new());
    for line in text.lines() {
        let content = line.split(" #").next().unwrap().trim_end();
        let Some((key, value)) = content.split_once(": ") else {
            continue;
        };
        let is_number = value.trim().parse::<u64>().is_ok();
        if !is_number || key.trim().starts_with('#') || key.ends_with("-id") {
            continue;
        }
        tried += 1;
        for huge in ["18446744073709551615", "9999999999", "-1", ".nan", "1e400"] {
            let changed = text.replacen(line, &format!("{key}: {huge}"), 1);
            let read = Config::from_yaml(&changed, None);
            if read.is_ok() {
                taken.push(format!("{key}: {huge}"));
            }
        }
    }
    assert!(tried > 20, "only {tried} numbers");
    assert!(taken.is_empty(), "{taken:#?}");
}

#[test]
fn a_damaged_file_is_an_error_and_no_crash() {
    const JUNK: [&str; 12] = [
        ":",
        "- ",
        "\"",
        "{",
        "[",
        "&a *a",
        "!!binary x",
        "\t",
        "\u{0}",
        "\u{feff}",
        "|",
        "ế",
    ];
    let text: Vec<char> = whole_example().chars().collect();
    let mut dice = 1_u64;
    let mut below = |sides: usize| {
        dice = dice.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (dice >> 33) as usize % sides
    };
    for _ in 0..400 {
        let mut damaged = text.clone();
        for _ in 0..=below(3) {
            let (at, some) = (below(damaged.len()), below(60));
            let end = (at + some).min(damaged.len());
            let junk = JUNK[below(JUNK.len())].chars();
            match below(3) {
                0 => drop(damaged.splice(at..at, junk)),
                1 => drop(damaged.splice(at..end, junk)),
                _ => damaged.truncate(damaged.len().min(at + 2_000)),
            }
        }
        let damaged: String = damaged.into_iter().collect();
        // Whatever becomes of it, what `serenya credentials` writes is no worse.
        let read = Config::from_yaml(&damaged, None).is_ok();
        let secret =
            ["spotify-client-id", "spotify-client-secret"].map(|key| (key, "x".to_owned()));
        if let Ok(edited) = edit::set_credentials(&damaged, &secret)
            && read
        {
            Config::from_yaml(&edited, None).unwrap_or_else(|e| panic!("{e}\n{edited}"));
        }
    }
}

#[test]
fn a_search_asks_unless_the_operator_lets_the_bot_pick() {
    let select = |yaml: &str| with(yaml).unwrap().resolver.search_select;
    assert_eq!(select(""), SearchSelect::Ask);
    assert_eq!(
        select("resolver:\n  search-select: ask\n"),
        SearchSelect::Ask
    );
    assert_eq!(
        select("resolver:\n  search-select: auto\n"),
        SearchSelect::Auto
    );
    assert!(with("resolver:\n  search-select: maybe\n").is_err());
}

/// Whoever updates keeps the file they have, so no later 2.x may refuse it.
#[test]
fn a_configuration_of_2_0_0_still_works() {
    let old = include_str!("../../tests/data/2.0.0.yml");
    let config = Config::from_yaml(old, Some("t")).unwrap();
    assert_eq!(config.bot.prefix, "s.");
}
