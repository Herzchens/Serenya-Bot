use serenya_store::{
    Config, Entry, Error, GuildSettings, GuildStats, LyricsFormat, MatchMode, ProviderId, Quality,
    Station, Stay, StoreLimits, UserSettings,
};
use serenya_testkit::store::{entry, limited, store};

#[tokio::test]
async fn guild_settings_round_trip_and_stats_survive_reset() {
    let store = store().await;
    assert_eq!(
        store.guild_settings(1).await.unwrap(),
        GuildSettings::default()
    );
    store
        .add_guild_stats(
            1,
            GuildStats {
                songs_played: 2,
                listening_seconds: 100,
            },
        )
        .await
        .unwrap();

    let saved = store
        .update_guild_settings(1, |s| {
            s.prefix = Some("!".into());
            s.announce = false;
            s.vote_ratio_percent = Some(60);
            s.allowed_text_channels = vec![30, 20, 30];
            s.queue_limit = Some(50);
            s.idle_timeout_seconds = Some(60);
            s.empty_hold_seconds = Some(600);
            s.default_quality = Some(Quality::Balanced);
            s.default_autoplay = true;
            s.hints = false;
            s.compact_panel = true;
        })
        .await
        .unwrap();
    assert_eq!(saved.allowed_text_channels, [20, 30]);
    assert_eq!(store.guild_settings(1).await.unwrap(), saved);
    store.set_stay(7, 1, 100, Some(2)).await.unwrap();
    store.set_stay(7, 1, 101, None).await.unwrap();
    // Neither account 8 nor guild 5 has 24/7 mode.
    store.set_stay_mode(7, 1, true).await.unwrap();
    assert!(store.stay_mode(7, 1).await.unwrap());
    assert!(!store.stay_mode(8, 1).await.unwrap());
    assert!(!store.stay_mode(7, 5).await.unwrap());
    store.set_stay(8, 1, 100, Some(2)).await.unwrap();
    store.set_stay(7, 5, 100, Some(2)).await.unwrap();
    let stays = store.stays(7).await.unwrap();
    assert_eq!(
        stays,
        [Stay {
            guild: 1,
            channel: 101,
            text_channel: 2,
            station: None,
            volume: 100,
        }]
    );
    assert!(store.stays(8).await.unwrap().is_empty());

    store
        .add_guild_stats(
            1,
            GuildStats {
                songs_played: u64::MAX,
                listening_seconds: 1,
            },
        )
        .await
        .unwrap();
    store.reset_guild_settings(1).await.unwrap();
    assert_eq!(
        store.guild_settings(1).await.unwrap(),
        GuildSettings::default()
    );
    let stats = store.guild_stats(1).await.unwrap();
    assert_eq!(stats.songs_played, i64::MAX as u64);
    assert_eq!(stats.listening_seconds, 101);
}

#[tokio::test]
async fn guild_overrides_stay_within_host_bounds() {
    let store = store().await;
    let limits = store.limits();
    let rejected: [fn(&mut GuildSettings); 7] = [
        |s| s.queue_limit = Some(1001),
        |s| s.queue_limit = Some(0),
        |s| s.idle_timeout_seconds = Some(301),
        |s| s.empty_hold_seconds = Some(10_801),
        |s| s.vote_ratio_percent = Some(101),
        |s| s.prefix = Some("a b".into()),
        |s| s.allowed_text_channels = vec![0],
    ];
    for change in rejected {
        let result = store.update_guild_settings(1, change).await;
        assert!(matches!(result, Err(Error::Invalid(_))), "{result:?}");
    }
    assert_eq!(
        store.guild_settings(1).await.unwrap(),
        GuildSettings::default()
    );

    // A stored override above a lowered host bound is clamped, not an obstacle.
    let stored = GuildSettings {
        queue_limit: Some(900),
        empty_hold_seconds: Some(9000),
        ..Default::default()
    };
    let lowered = StoreLimits {
        max_queue_size: 100,
        empty_channel_hold_seconds: 60,
        ..limits
    };
    assert_eq!(stored.effective_queue_limit(&lowered), 100);
    assert_eq!(stored.effective_empty_hold_seconds(&lowered), 60);
    assert_eq!(stored.effective_idle_timeout_seconds(&lowered), 300);
    assert_eq!(
        GuildSettings::default().effective_queue_limit(&limits),
        1000
    );
}

#[tokio::test]
async fn lowered_host_bound_does_not_block_other_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("serenya.db");
    let store = serenya_store::Store::open(&path, StoreLimits::default())
        .await
        .unwrap();
    store
        .update_guild_settings(1, |s| s.queue_limit = Some(900))
        .await
        .unwrap();
    store.close().await.unwrap();

    let config = Config::from_yaml(
        "bot:\n  bot-token: t\n  owner-id: 1\nlimits:\n  max-queue-size: 100\n",
        None,
    )
    .unwrap();
    let store = serenya_store::Store::open(&path, StoreLimits::from_config(&config))
        .await
        .unwrap();
    let updated = store
        .update_guild_settings(1, |s| s.announce = false)
        .await
        .unwrap();
    assert_eq!(updated.queue_limit, Some(900));
    assert_eq!(updated.effective_queue_limit(&store.limits()), 100);
}

#[tokio::test]
async fn user_settings_round_trip_validate_and_reset() {
    let store = store().await;
    let defaults = store.user_settings(7).await.unwrap();
    assert_eq!(defaults, UserSettings::default());
    assert!(defaults.history_enabled);
    assert_eq!(defaults.match_mode, MatchMode::Exact);

    let saved = store
        .update_user_settings(7, |s| {
            s.vocal_language = Some("zh-Hant".into());
            s.provider = Some(ProviderId::GoogleDrive);
            s.match_mode = MatchMode::Best;
            s.filter_profile = Some(r#"{"effects":["8d"]}"#.into());
            s.history_enabled = false;
            s.lyrics_format = LyricsFormat::Synced;
            s.quality = Some(Quality::Max);
            s.autoplay = Some(false);
        })
        .await
        .unwrap();
    assert_eq!(store.user_settings(7).await.unwrap(), saved);

    let rejected: [fn(&mut UserSettings); 3] = [
        |s| s.filter_profile = Some("{not json".into()),
        |s| s.filter_profile = Some(format!("\"{}\"", "x".repeat(20_000))),
        |s| s.vocal_language = Some("not a language".into()),
    ];
    for change in rejected {
        let result = store.update_user_settings(7, change).await;
        assert!(matches!(result, Err(Error::Invalid(_))));
    }
    assert_eq!(store.user_settings(7).await.unwrap(), saved);

    store.reset_user_settings(7).await.unwrap();
    assert_eq!(
        store.user_settings(7).await.unwrap(),
        UserSettings::default()
    );
}

#[tokio::test]
async fn history_is_newest_first_bounded_and_private() {
    let store = limited(|l| l.history_per_user = 3).await;
    assert!(store.history_page(1, 1, 10).await.unwrap().items.is_empty());
    for id in ["a", "b", "c", "d", "e"] {
        assert!(store.add_history(1, entry(id)).await.unwrap());
    }
    assert!(store.add_history(2, entry("z")).await.unwrap());

    let page = store.history_page(1, 1, 2).await.unwrap();
    assert_eq!((page.total_items, page.total_pages), (3, 2));
    let got: Vec<_> = page
        .items
        .iter()
        .map(|i| (i.position, i.entry.provider_item_id.as_str()))
        .collect();
    assert_eq!(got, [(1, "e"), (2, "d")]);
    let oldest = store.history_get(1, 3).await.unwrap();
    assert_eq!(oldest.entry, entry("c"));
    for bad in [0, 4] {
        let result = store.history_get(1, bad).await;
        assert!(matches!(result, Err(Error::InvalidPosition { len: 3, .. })));
    }

    assert_eq!(store.clear_history(1).await.unwrap(), 3);
    assert_eq!(store.history_page(1, 1, 5).await.unwrap().total_items, 0);
    assert_eq!(store.history_page(2, 1, 5).await.unwrap().total_items, 1);
}

#[tokio::test]
async fn disabled_history_records_nothing() {
    let store = store().await;
    store.add_history(1, entry("a")).await.unwrap();
    store
        .update_user_settings(1, |s| s.history_enabled = false)
        .await
        .unwrap();
    assert!(!store.add_history(1, entry("b")).await.unwrap());
    // What was recorded before stays until the user clears it.
    assert_eq!(store.history_page(1, 1, 5).await.unwrap().total_items, 1);
}

#[tokio::test]
async fn spotify_tracks_are_kept_as_links_only() {
    let store = store().await;
    let mut track = resonare::TrackInfo::new(
        resonare::ProviderId::Spotify,
        "4cOdK2wGLETKBW3PvgPWqT",
        "https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT",
        "Title",
    );
    track.artists = vec!["Artist".into()];
    track.album = Some("Album".into());
    track.isrc = Some("GBARL9300135".into());
    track.duration = Some(std::time::Duration::from_secs(213));
    let given = Entry::from_track(&track, MatchMode::Best);
    assert!(store.add_history(1, given.clone()).await.unwrap());

    let kept = store.history_get(1, 1).await.unwrap().entry;
    assert_eq!(
        (&kept.url, &kept.provider_item_id),
        (&given.url, &given.provider_item_id)
    );
    assert_eq!(kept.match_mode, MatchMode::Best);
    assert!(kept.title.is_empty() && kept.artists.is_empty(), "{kept:?}");
    assert_eq!(
        (kept.album.clone(), kept.duration_ms, kept.isrc.clone()),
        (None, None, None)
    );
    // What was read can be stored again, as a copy of a playlist is.
    assert!(store.add_history(2, kept.clone()).await.unwrap());
    // An unnamed track is the same as itself and nothing else.
    assert!(kept.same_recording(&given));
    let mut other = kept.clone();
    other.provider_item_id = "other".into();
    assert!(!kept.same_recording(&other));
}

#[tokio::test]
async fn the_volume_belongs_to_where_an_account_stays() {
    let store = store().await;
    let kept = async || store.stays(7).await.unwrap().remove(0).volume;
    store.set_stay_mode(7, 1, true).await.unwrap();
    // It stays nowhere yet.
    store.set_stay_volume(7, 1, 30).await.unwrap();
    store.set_stay(7, 1, 100, Some(2)).await.unwrap();
    assert_eq!(kept().await, 100);

    store.set_stay_volume(7, 1, 1000).await.unwrap();
    store.set_stay_volume(8, 1, 5).await.unwrap();
    store.set_stay(7, 1, 101, Some(3)).await.unwrap();
    assert_eq!(kept().await, 1000);
}

#[tokio::test]
async fn a_station_belongs_to_where_an_account_stays() {
    let store = store().await;
    let station = |id: &str| Station {
        user: 5,
        entry: entry(id),
    };
    let kept = async || store.stays(7).await.unwrap().remove(0).station;
    store.set_stay_mode(7, 1, true).await.unwrap();
    // It stays nowhere yet.
    store.set_station(7, 1, Some(station("a"))).await.unwrap();
    store.set_stay(7, 1, 100, Some(2)).await.unwrap();
    assert_eq!(kept().await, None);

    store.set_station(7, 1, Some(station("a"))).await.unwrap();
    store.set_station(8, 1, None).await.unwrap();
    // It moves along.
    store.set_stay(7, 1, 101, None).await.unwrap();
    store.set_stay(7, 1, 102, Some(3)).await.unwrap();
    assert_eq!(kept().await, Some(station("a")));

    // A link with a password is not written down, and the old one is over.
    let mut secret = station("b");
    secret.entry.url = "https://user:SECRET@example.com/live".into();
    let refused = store.set_station(7, 1, Some(secret)).await.unwrap_err();
    assert!(!refused.to_string().contains("SECRET"));
    assert_eq!(kept().await, None);
}
