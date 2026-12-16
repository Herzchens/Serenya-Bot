//! Export, import and the Serenya 1.x importer.

use serenya_store::{
    Error, ExportFormat, ImportGuard, MAX_IMPORT_BYTES, Playlist, PlaylistRef, ProviderId, Quality,
    Result, Store, parse_playlist_json,
};
use serenya_testkit::store::{entries, entry, ids, limited, store};

/// What the bot does with an uploaded file.
async fn import(store: &Store, user: u64, json: &[u8], name: Option<&str>) -> Result<Playlist> {
    let guard = store.begin_import(user)?;
    let document = parse_playlist_json(json, &store.limits())?;
    guard
        .commit(name.unwrap_or(&document.name), document.entries)
        .await
}

const ATTACHMENT: &str = "https://cdn.discordapp.com/attachments/1/2/a.mp3?ex=1&is=2&hm=SECRET";

#[tokio::test]
async fn json_export_round_trips_and_withholds_signed_links() {
    let store = store().await;
    let mut rich = entry("a");
    rich.album = Some("Album".into());
    rich.isrc = Some("USUM71234567".into());
    rich.provider = ProviderId::InternetArchive;
    rich.match_mode = serenya_store::MatchMode::Strict;
    let mut attachment = entry("att");
    attachment.provider = ProviderId::Direct;
    attachment.url = ATTACHMENT.into();
    let source = store
        .create_playlist(1, "Mix", vec![rich.clone(), attachment.clone(), entry("b")])
        .await
        .unwrap();
    // Storage keeps the attachment link exactly.
    let (_, stored) = store.load_playlist(1, source.id.into()).await.unwrap();
    assert_eq!(stored[1], attachment);

    let export = store
        .export_playlist(1, source.id.into(), ExportFormat::Json)
        .await
        .unwrap();
    assert_eq!(export.withheld_links, 1);
    assert!(!export.content.contains("SECRET"));
    for key in [
        "\"format\": \"serenya.playlist\"",
        "\"version\": 1",
        "\"exportedAt\"",
        "\"providerItemId\"",
        "\"durationMs\"",
        "\"matchMode\": \"strict\"",
        "\"provider\": \"archive\"",
    ] {
        assert!(export.content.contains(key), "{key}");
    }

    let imported = import(&store, 2, export.content.as_bytes(), None)
        .await
        .unwrap();
    assert_eq!((imported.name.as_str(), imported.owner_id), ("Mix", 2));
    let (_, copied) = store.load_playlist(2, imported.id.into()).await.unwrap();
    assert_eq!(copied, [rich, entry("b")]);

    let renamed = import(&store, 2, export.content.as_bytes(), Some("Again"))
        .await
        .unwrap();
    assert_eq!(renamed.name, "Again");
    let clash = import(&store, 2, export.content.as_bytes(), None).await;
    assert!(matches!(clash, Err(Error::NameTaken)));

    let hidden = store
        .export_playlist(3, source.id.into(), ExportFormat::Json)
        .await;
    assert!(matches!(hidden, Err(Error::NotFound(_))));
}

#[tokio::test]
async fn text_export_lists_tracks_without_signed_links() {
    let store = store().await;
    let mut attachment = entry("att");
    attachment.provider = ProviderId::Direct;
    attachment.url = ATTACHMENT.into();
    attachment.duration_ms = Some(3_725_000);
    let p = store
        .create_playlist(1, "Mix", vec![entry("a"), attachment])
        .await
        .unwrap();
    let export = store
        .export_playlist(1, p.id.into(), ExportFormat::Txt)
        .await
        .unwrap();
    assert_eq!(
        export.content,
        "Mix\n\n1. Artist - Song a [3:20]\n   https://www.youtube.com/watch?v=a\n\
         2. Artist - Song att [1:02:05]\n"
    );
    assert_eq!(export.withheld_links, 1);
}

#[tokio::test]
async fn hostile_import_files_are_rejected_without_side_effects() {
    let store = limited(|l| l.max_playlist_entries = 2).await;
    let document = |version: u32, items: &str| {
        format!(
            r#"{{"format":"serenya.playlist","version":{version},"name":"N","exportedAt":0,"entries":[{items}]}}"#
        )
    };
    let item =
        r#"{"provider":"youtube","providerItemId":"a","url":"https://youtu.be/a","title":"T"}"#;
    let signed = r#"{"provider":"youtube","providerItemId":"a","url":"https://x.test/?token=SECRET","title":"T"}"#;
    let cases = [
        "not json".to_owned(),
        r#"{"format":"other","version":1}"#.to_owned(),
        document(2, item),
        document(1, &[item, item, item].join(",")),
        document(1, &format!("{item},{signed}")),
        document(1, r#"{"provider":"SECRET"}"#),
        document(1, item).replace("\"name\"", "\"owner\":1,\"name\""),
        " ".repeat(MAX_IMPORT_BYTES + 1),
    ];
    for case in &cases {
        let error = import(&store, 1, case.as_bytes(), None).await.unwrap_err();
        assert!(!error.to_string().contains("SECRET"), "{error}");
    }
    assert!(store.list_playlists(1, 1).await.unwrap().is_empty());

    // The slot is free again after failures.
    import(&store, 1, document(1, item).as_bytes(), None)
        .await
        .unwrap();
}

#[tokio::test]
async fn one_import_per_user_at_a_time() {
    let store = store().await;
    let guard: ImportGuard = store.begin_import(1).unwrap();
    assert!(matches!(
        store.clone().begin_import(1),
        Err(Error::ImportInProgress)
    ));
    let other = store.begin_import(2).unwrap();
    drop(other);

    let p = guard.commit("Imported", entries(&["a"])).await.unwrap();
    assert_eq!(p.entry_count, 1);
    let again = store.begin_import(1).unwrap();
    drop(again);
    store.begin_import(1).unwrap();
}

const LEGACY: &str = r#"
guild_settings:
  '100':
    announce_track: false
    total_songs_played: 12
    total_listening_seconds: 3456
    quality: auto
    prefix: "!!"
  101:
    quality: lossless
    prefix: null
user_settings:
  '200':
    quality: high
  '201':
    quality: auto
user_playlists:
  '200':
    Chill:
      created_at: "2025-01-02T03:04:05.123456789+00:00"
      updated_at: "2025-02-02T03:04:05+00:00"
      tracks:
        - title: Video
          url: https://www.youtube.com/watch?v=abc123&list=x
          duration_secs: 61
        - title: Short link
          url: https://youtu.be/def456
          duration_secs: null
        - title: Blinding Lights
          url: "ytsearch1:The Weeknd - Blinding Lights"
          duration_secs: 200
        - title: Cloud
          url: https://soundcloud.com/a/b
        - title: Stream
          url: https://rr1.googlevideo.com/videoplayback?sig=SECRET
        - title: Broken
          url: not-a-url
    chill:
      created_at: "garbage"
      updated_at: ""
      tracks: []
bot_instances:
  serenya-1:
    display_name: Serenya
"#;

#[tokio::test]
async fn legacy_database_is_imported_once() {
    let store = store().await;
    let report = store.import_legacy_database(LEGACY).await.unwrap();
    assert_eq!(
        (report.guilds, report.users, report.playlists, report.tracks),
        (2, 2, 2, 4)
    );
    assert_eq!(report.skipped_existing, 0);
    // lossless, renamed duplicate, two dropped tracks.
    assert_eq!(report.warnings.len(), 4, "{:#?}", report.warnings);
    assert!(!report.warnings.join(" ").contains("SECRET"));

    let guild = store.guild_settings(100).await.unwrap();
    assert!(!guild.announce);
    assert_eq!(guild.prefix.as_deref(), Some("!!"));
    assert_eq!(guild.default_quality, None);
    let stats = store.guild_stats(100).await.unwrap();
    assert_eq!((stats.songs_played, stats.listening_seconds), (12, 3456));
    assert_eq!(
        store.guild_settings(101).await.unwrap().default_quality,
        Some(Quality::Max)
    );
    assert_eq!(
        store.user_settings(200).await.unwrap().quality,
        Some(Quality::Quality)
    );
    assert_eq!(store.user_settings(201).await.unwrap().quality, None);

    let list = store.list_playlists(200, 200).await.unwrap();
    let names: Vec<_> = list.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Chill", "chill (2)"]);
    assert_eq!(list[0].created_at, 1_735_787_045);

    let (_, tracks) = store.load_playlist(200, list[0].id.into()).await.unwrap();
    assert_eq!(ids(&tracks[..2]), ["abc123", "def456"]);
    assert_eq!(tracks[0].provider, ProviderId::YouTube);
    assert_eq!(tracks[0].duration_ms, Some(61_000));
    assert_eq!(
        tracks[2].search_query(),
        Some("The Weeknd - Blinding Lights")
    );
    assert_eq!(tracks[2].artists, ["The Weeknd"]);
    assert_eq!(tracks[3].provider, ProviderId::SoundCloud);
    assert_eq!(tracks[3].provider_item_id, tracks[3].url);

    // Re-running changes nothing, even after the user edits the data.
    store.delete_playlist(200, list[0].id).await.unwrap();
    store
        .update_guild_settings(100, |s| s.prefix = Some("?".into()))
        .await
        .unwrap();
    let again = store.import_legacy_database(LEGACY).await.unwrap();
    assert_eq!(
        (again.guilds, again.users, again.playlists, again.tracks),
        (0, 0, 0, 0)
    );
    assert_eq!(again.skipped_existing, 6);
    assert_eq!(store.list_playlists(200, 200).await.unwrap().len(), 1);
    assert_eq!(
        store.guild_settings(100).await.unwrap().prefix.as_deref(),
        Some("?")
    );
}

#[tokio::test]
async fn legacy_import_does_not_overwrite_and_retries_skipped_playlists() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("serenya.db");
    let limits = serenya_store::StoreLimits {
        max_playlists_per_user: 1,
        ..Default::default()
    };
    let store = serenya_store::Store::open(&path, limits).await.unwrap();
    store
        .update_user_settings(200, |s| s.quality = Some(Quality::Turbo))
        .await
        .unwrap();
    let report = store.import_legacy_database(LEGACY).await.unwrap();
    assert_eq!(report.playlists, 1);
    assert_eq!(report.skipped_existing, 1);
    assert_eq!(
        store.user_settings(200).await.unwrap().quality,
        Some(Quality::Turbo)
    );
    store.close().await.unwrap();

    let store = serenya_store::Store::open(&path, Default::default())
        .await
        .unwrap();
    let report = store.import_legacy_database(LEGACY).await.unwrap();
    assert_eq!(report.playlists, 1);
    let found = store
        .get_playlist(
            200,
            PlaylistRef::Name {
                owner: 200,
                name: "chill (2)".into(),
            },
        )
        .await;
    found.unwrap();
}

#[tokio::test]
async fn legacy_import_is_all_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("serenya.db");
    let store = serenya_store::Store::open(&path, Default::default())
        .await
        .unwrap();

    let error = store
        .import_legacy_database("guild_settings: [TOKEN-SECRET")
        .await
        .unwrap_err();
    assert!(!error.to_string().contains("SECRET"), "{error}");

    // Make the last stage fail after guilds were already written.
    let saboteur = rusqlite::Connection::open(&path).unwrap();
    saboteur
        .execute_batch(
            "CREATE TRIGGER fail_playlists BEFORE INSERT ON playlists
             BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
        )
        .unwrap();
    let result = store.import_legacy_database(LEGACY).await;
    assert!(matches!(result, Err(Error::Sqlite(_))), "{result:?}");
    assert_eq!(store.guild_stats(100).await.unwrap().songs_played, 0);

    saboteur
        .execute_batch("DROP TRIGGER fail_playlists;")
        .unwrap();
    let report = store.import_legacy_database(LEGACY).await.unwrap();
    assert_eq!((report.guilds, report.playlists), (2, 2));
}

#[tokio::test]
async fn large_legacy_databases_are_not_cut_off() {
    let store = store().await;
    let mut yaml = String::from("user_playlists:\n");
    for user in 1..=100 {
        yaml.push_str(&format!("  '{user}':\n    list:\n      tracks:\n"));
        for track in 0..500 {
            yaml.push_str(&format!(
                "        - {{title: t{track}, url: 'https://youtu.be/{track}', duration_secs: 1}}\n"
            ));
        }
    }
    let report = store.import_legacy_database(&yaml).await.unwrap();
    assert_eq!((report.playlists, report.tracks), (100, 50_000));

    let empty = store.import_legacy_database("").await.unwrap();
    assert_eq!(empty, Default::default());
}
