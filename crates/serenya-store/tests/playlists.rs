use serenya_store::{
    Error, LimitKind, Playlist, PlaylistId, PlaylistKind, PlaylistRef, Store, Visibility,
};
use serenya_testkit::store::{entries, entry, ids, limited, store};

const OWNER: u64 = 1;
const OTHER: u64 = 2;

async fn playlist(store: &Store, name: &str, items: &[&str]) -> Playlist {
    store
        .create_playlist(OWNER, name, entries(items))
        .await
        .unwrap()
}

async fn order(store: &Store, id: PlaylistId) -> Vec<String> {
    let (_, entries) = store.load_playlist(OWNER, id.into()).await.unwrap();
    ids(&entries).into_iter().map(str::to_owned).collect()
}

fn by_name(owner: u64, name: &str) -> PlaylistRef {
    PlaylistRef::Name {
        owner,
        name: name.into(),
    }
}

#[tokio::test]
async fn create_rename_add_delete() {
    let store = store().await;
    let created = playlist(&store, "  Road Trip ", &["a", "b"]).await;
    assert_eq!(created.name, "Road Trip");
    assert_eq!(created.visibility, Visibility::Private);
    assert_eq!(created.kind, PlaylistKind::Normal);
    assert_eq!((created.revision, created.entry_count), (1, 2));
    assert_eq!(
        created.id.to_string().parse::<PlaylistId>().unwrap(),
        created.id
    );

    let added = store
        .add_entries(OWNER, created.id, entries(&["c"]))
        .await
        .unwrap();
    assert_eq!((added.revision, added.entry_count), (2, 3));
    let renamed = store
        .rename_playlist(OWNER, created.id, "road trip")
        .await
        .unwrap();
    assert_eq!(
        (renamed.name.as_str(), renamed.id),
        ("road trip", created.id)
    );
    assert_eq!(order(&store, created.id).await, ["a", "b", "c"]);

    store.delete_playlist(OWNER, created.id).await.unwrap();
    let gone = store.get_playlist(OWNER, created.id.into()).await;
    assert!(matches!(gone, Err(Error::NotFound(_))));
}

#[tokio::test]
async fn names_are_unique_per_owner_ignoring_case_and_composition() {
    let store = store().await;
    playlist(&store, "Nhạc Việt", &[]).await;
    // Same name, upper case and with decomposed diacritics.
    for name in ["NHẠC VIỆT", "Nha\u{323}c Vie\u{323}\u{302}t"] {
        let duplicate = store.create_playlist(OWNER, name, Vec::new()).await;
        assert!(matches!(duplicate, Err(Error::NameTaken)), "{name}");
    }
    store
        .create_playlist(OTHER, "Nhạc Việt", Vec::new())
        .await
        .unwrap();

    let second = playlist(&store, "Second", &[]).await;
    let clash = store.rename_playlist(OWNER, second.id, "nhạc việt").await;
    assert!(matches!(clash, Err(Error::NameTaken)));

    let found = store
        .get_playlist(OWNER, by_name(OWNER, " nhạc VIỆT "))
        .await
        .unwrap();
    assert_eq!(found.name, "Nhạc Việt");
}

#[tokio::test]
async fn visibility_controls_what_others_can_see_and_do() {
    let store = store().await;
    let p = playlist(&store, "Mine", &["a"]).await;
    let name = by_name(OWNER, "Mine");

    // Private: indistinguishable from missing.
    for reference in [p.id.into(), name.clone()] {
        let hidden = store.get_playlist(OTHER, reference).await;
        assert!(matches!(hidden, Err(Error::NotFound(_))));
    }
    let edit = store.add_entries(OTHER, p.id, entries(&["x"])).await;
    assert!(matches!(edit, Err(Error::NotFound(_))));

    // Unlisted: by id only, never listed, never editable.
    store
        .set_playlist_visibility(OWNER, p.id, Visibility::Unlisted)
        .await
        .unwrap();
    store.get_playlist(OTHER, p.id.into()).await.unwrap();
    let hidden = store.get_playlist(OTHER, name.clone()).await;
    assert!(matches!(hidden, Err(Error::NotFound(_))));
    assert!(store.list_playlists(OTHER, OWNER).await.unwrap().is_empty());
    let copy = store
        .clone_playlist(OTHER, p.id.into(), None)
        .await
        .unwrap();
    assert_eq!((copy.owner_id, copy.entry_count), (OTHER, 1));
    assert_eq!(copy.visibility, Visibility::Private);

    // Public: listed and found by name.
    store
        .set_playlist_visibility(OWNER, p.id, Visibility::Public)
        .await
        .unwrap();
    store.get_playlist(OTHER, name).await.unwrap();
    assert_eq!(store.list_playlists(OTHER, OWNER).await.unwrap().len(), 1);

    for denied in [
        store
            .add_entries(OTHER, p.id, entries(&["x"]))
            .await
            .map(drop),
        store.delete_playlist(OTHER, p.id).await,
        store.rename_playlist(OTHER, p.id, "Theirs").await.map(drop),
        store
            .remove_entries(OTHER, p.id, 3, vec![1])
            .await
            .map(drop),
        store.shuffle_playlist(OTHER, p.id).await.map(drop),
        store.deduplicate_playlist(OTHER, p.id).await.map(drop),
    ] {
        assert!(matches!(denied, Err(Error::Forbidden)), "{denied:?}");
    }
    assert_eq!(order(&store, p.id).await, ["a"]);
}

#[tokio::test]
async fn positional_mutations_validate_and_reorder() {
    let store = store().await;
    let p = playlist(&store, "P", &["a", "b", "c", "d", "e"]).await;

    let moved = store.move_entry(OWNER, p.id, 1, 1, 4).await.unwrap();
    assert_eq!(order(&store, p.id).await, ["b", "c", "d", "a", "e"]);
    let swapped = store
        .swap_entries(OWNER, p.id, moved.revision, 1, 5)
        .await
        .unwrap();
    assert_eq!(order(&store, p.id).await, ["e", "c", "d", "a", "b"]);

    // One bad position rejects the whole request.
    for bad in [vec![1, 6], vec![0], vec![]] {
        let result = store
            .remove_entries(OWNER, p.id, swapped.revision, bad)
            .await;
        assert!(matches!(
            result,
            Err(Error::InvalidPosition { .. } | Error::Invalid(_))
        ));
    }
    for (from, to) in [(0, 1), (1, 6)] {
        let result = store
            .move_entry(OWNER, p.id, swapped.revision, from, to)
            .await;
        assert!(matches!(result, Err(Error::InvalidPosition { len: 5, .. })));
    }
    assert_eq!(order(&store, p.id).await, ["e", "c", "d", "a", "b"]);

    let (after, removed) = store
        .remove_entries(OWNER, p.id, swapped.revision, vec![4, 2, 4])
        .await
        .unwrap();
    assert_eq!((removed, after.entry_count), (2, 3));
    assert_eq!(order(&store, p.id).await, ["e", "d", "b"]);

    // Appending after a removal keeps positions contiguous.
    store
        .add_entries(OWNER, p.id, entries(&["f"]))
        .await
        .unwrap();
    assert_eq!(order(&store, p.id).await, ["e", "d", "b", "f"]);
}

#[tokio::test]
async fn stale_revisions_conflict_without_changes() {
    let store = store().await;
    let p = playlist(&store, "P", &["a", "b"]).await;
    store
        .add_entries(OWNER, p.id, entries(&["c"]))
        .await
        .unwrap();

    for stale in [
        store
            .remove_entries(OWNER, p.id, 1, vec![1])
            .await
            .map(drop),
        store.move_entry(OWNER, p.id, 1, 1, 2).await.map(drop),
        store.swap_entries(OWNER, p.id, 1, 1, 2).await.map(drop),
    ] {
        assert!(matches!(
            stale,
            Err(Error::Conflict {
                current_revision: 2
            })
        ));
    }
    assert_eq!(order(&store, p.id).await, ["a", "b", "c"]);
}

#[tokio::test]
async fn shuffle_permutes_and_deduplicate_keeps_the_first() {
    let store = store().await;
    let names: Vec<String> = (0..40).map(|i| format!("t{i:02}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let p = playlist(&store, "P", &names).await;
    let shuffled = store.shuffle_playlist(OWNER, p.id).await.unwrap();
    assert_eq!(shuffled.revision, 2);
    let mut after = order(&store, p.id).await;
    assert_ne!(after, names, "40 entries kept their order");
    after.sort_unstable();
    assert_eq!(after, names);

    let mut live = entry("live");
    live.title = "Song a (Live)".into();
    let mut same = entry("other-upload");
    same.title = "Song a".into();
    let mut list = entries(&["a", "b", "a"]);
    list.extend([live, same]);
    let p = store.create_playlist(OWNER, "D", list).await.unwrap();
    let (updated, removed) = store.deduplicate_playlist(OWNER, p.id).await.unwrap();
    assert_eq!(removed, 2);
    assert_eq!(updated.revision, 2);
    assert_eq!(order(&store, p.id).await, ["a", "b", "live"]);

    let (unchanged, removed) = store.deduplicate_playlist(OWNER, p.id).await.unwrap();
    assert_eq!((removed, unchanged.revision), (0, 2));
}

#[tokio::test]
async fn favorites_use_the_engine_but_are_protected_and_uncounted() {
    let store = limited(|l| l.max_playlists_per_user = 1).await;
    let favorites = store.favorites(OWNER).await.unwrap();
    assert_eq!(favorites.kind, PlaylistKind::Favorites);
    assert_eq!(store.favorites(OWNER).await.unwrap().id, favorites.id);

    store
        .add_entries(OWNER, favorites.id, entries(&["a", "b"]))
        .await
        .unwrap();
    store
        .remove_entries(OWNER, favorites.id, 2, vec![1])
        .await
        .unwrap();
    assert_eq!(order(&store, favorites.id).await, ["b"]);

    // Not listed, not counted, and a normal playlist may share the name.
    assert!(store.list_playlists(OWNER, OWNER).await.unwrap().is_empty());
    playlist(&store, "Favorites", &[]).await;
    let named = store
        .get_playlist(OWNER, by_name(OWNER, "favorites"))
        .await
        .unwrap();
    assert_eq!(named.kind, PlaylistKind::Normal);

    for protected in [
        store.delete_playlist(OWNER, favorites.id).await,
        store
            .rename_playlist(OWNER, favorites.id, "x")
            .await
            .map(drop),
        store
            .set_playlist_visibility(OWNER, favorites.id, Visibility::Public)
            .await
            .map(drop),
    ] {
        assert!(matches!(protected, Err(Error::FavoritesProtected)));
    }
    let hidden = store.get_playlist(OTHER, favorites.id.into()).await;
    assert!(matches!(hidden, Err(Error::NotFound(_))));
}

#[tokio::test]
async fn limits_are_enforced_atomically() {
    let store = limited(|l| {
        l.max_playlists_per_user = 2;
        l.max_playlist_entries = 3;
        l.playlist_name_max = 10;
    })
    .await;

    for name in ["", "   ", "eleven char", "line\nbreak"] {
        let result = store.create_playlist(OWNER, name, Vec::new()).await;
        assert!(matches!(result, Err(Error::Invalid(_))), "{name:?}");
    }
    let too_many = store
        .create_playlist(OWNER, "big", entries(&["a", "b", "c", "d"]))
        .await;
    assert!(matches!(
        too_many,
        Err(Error::LimitExceeded {
            kind: LimitKind::PlaylistEntries,
            max: 3
        })
    ));
    assert!(store.list_playlists(OWNER, OWNER).await.unwrap().is_empty());

    let p = playlist(&store, "one", &["a", "b"]).await;
    let overflow = store.add_entries(OWNER, p.id, entries(&["c", "d"])).await;
    assert!(matches!(overflow, Err(Error::LimitExceeded { .. })));
    assert_eq!(order(&store, p.id).await, ["a", "b"]);

    playlist(&store, "two", &[]).await;
    for third in [
        store.create_playlist(OWNER, "three", Vec::new()).await,
        store.clone_playlist(OWNER, p.id.into(), Some("copy")).await,
    ] {
        assert!(matches!(
            third,
            Err(Error::LimitExceeded {
                kind: LimitKind::PlaylistsPerUser,
                max: 2
            })
        ));
    }
}

#[tokio::test]
async fn invalid_entries_are_never_stored() {
    let store = store().await;
    let mut stream = entry("a");
    stream.url = "https://rr1.googlevideo.com/videoplayback?sig=x".into();
    let mut empty_id = entry("b");
    empty_id.provider_item_id.clear();
    for bad in [stream, empty_id] {
        let result = store
            .create_playlist(OWNER, "P", vec![entry("ok"), bad])
            .await;
        assert!(matches!(result, Err(Error::Invalid(_))));
    }
    assert!(store.list_playlists(OWNER, OWNER).await.unwrap().is_empty());
}

#[tokio::test]
async fn pages_and_large_snowflakes() {
    let store = store().await;
    let big = u64::MAX - 5;
    let p = store
        .create_playlist(big, "P", entries(&["a", "b", "c"]))
        .await
        .unwrap();
    assert_eq!(p.owner_id, big);
    let (_, page) = store.playlist_page(big, p.id.into(), 2, 2).await.unwrap();
    assert_eq!(ids(&page.items), ["c"]);
    assert_eq!((page.total_items, page.total_pages), (3, 2));
    for bad in [0, 3] {
        let result = store.playlist_page(big, p.id.into(), bad, 2).await;
        assert!(matches!(result, Err(Error::InvalidPosition { .. })));
    }
}

#[tokio::test]
async fn data_survives_reopening_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("serenya.db");
    let first = Store::open(&path, Default::default()).await.unwrap();
    let p = playlist(&first, "Kept", &["a"]).await;
    first.close().await.unwrap();

    let second = Store::open(&path, Default::default()).await.unwrap();
    second.health_check().await.unwrap();
    assert_eq!(order(&second, p.id).await, ["a"]);
}

#[tokio::test]
async fn newer_database_is_refused_and_left_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("serenya.db");
    let store = Store::open(&path, Default::default()).await.unwrap();
    store.close().await.unwrap();

    // Bump user_version in the file header (big-endian at offset 60).
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[60..64].copy_from_slice(&99u32.to_be_bytes());
    std::fs::write(&path, &bytes).unwrap();

    let result = Store::open(&path, Default::default()).await;
    assert!(matches!(result, Err(Error::SchemaTooNew { found: 99, .. })));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

/// Songs of one performer and length differ only in their names, which makes
/// for the most work.
#[tokio::test]
async fn a_long_playlist_is_deduplicated_in_reasonable_time() {
    const SONGS: usize = 1_000;
    let store = store().await;
    let mut list: Vec<serenya_store::Entry> = (0..SONGS)
        .map(|n| {
            let mut song = entry(&format!("song-{n}"));
            song.title = format!("Song number {n} (Official Video)");
            song.artists = vec!["One Performer".into()];
            song.duration_ms = Some(210_000);
            song
        })
        .collect();
    let mut again = list[7].clone();
    again.provider_item_id = "another-upload".into();
    list.push(again);
    let p = store.create_playlist(OWNER, "Long", list).await.unwrap();
    let asked = std::time::Instant::now();
    let (_, removed) = store.deduplicate_playlist(OWNER, p.id).await.unwrap();
    assert_eq!(removed, 1);
    let took = asked.elapsed();
    println!("{took:?}");
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");
}

#[tokio::test]
async fn a_part_of_a_song_is_known_as_one_in_playlists_and_history() {
    let store = store().await;
    let mut part = entry("part");
    part.excerpt = true;
    let items = vec![part.clone(), entry("whole")];
    let created = store
        .create_playlist(OWNER, "Reels", items.clone())
        .await
        .unwrap();
    let (_, kept) = store.load_playlist(OWNER, created.id.into()).await.unwrap();
    assert_eq!(kept, items);
    assert!(kept[0].to_track_info().excerpt);

    store.add_history(OWNER, part.clone()).await.unwrap();
    let page = store.history_page(OWNER, 1, 10).await.unwrap();
    assert_eq!(page.items[0].entry, part);
}
