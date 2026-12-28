use serenya_store::{Entry, MatchMode, ProviderId, Store, StoreLimits};

pub async fn store() -> Store {
    Store::open_in_memory(StoreLimits::default()).await.unwrap()
}

pub async fn limited(change: impl FnOnce(&mut StoreLimits)) -> Store {
    let mut limits = StoreLimits::default();
    change(&mut limits);
    Store::open_in_memory(limits).await.unwrap()
}

pub fn entry(id: &str) -> Entry {
    Entry {
        provider: ProviderId::YouTube,
        provider_item_id: id.into(),
        url: format!("https://www.youtube.com/watch?v={id}"),
        title: format!("Song {id}"),
        artists: vec!["Artist".into()],
        album: None,
        duration_ms: Some(200_000),
        isrc: None,
        match_mode: MatchMode::Exact,
        excerpt: false,
    }
}

pub fn entries(ids: &[&str]) -> Vec<Entry> {
    ids.iter().map(|id| entry(id)).collect()
}

pub fn ids<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Vec<&'a str> {
    entries
        .into_iter()
        .map(|e| e.provider_item_id.as_str())
        .collect()
}
