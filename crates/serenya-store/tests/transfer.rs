//! Export and import.

use serenya_store::{
    Error, ExportFormat, ImportGuard, MAX_IMPORT_BYTES, Playlist, ProviderId, Result, Store,
    parse_playlist_json,
};
use serenya_testkit::store::{entries, entry, limited, store};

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
