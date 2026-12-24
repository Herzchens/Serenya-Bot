//! What autoplay plays next: something related to a song of whoever started
//! the session, from this session first and from their listening history when
//! that leads nowhere.

use resonare::matching::verify;
use resonare::{TrackInfo, Verdict};

use super::Services;
use crate::session::state::{Taste, TrackKey, key_of};

/// Candidates asked for when continuing a finished queue. One answer has about
/// this many.
const CANDIDATES: usize = 25;
/// How many songs of each kind it starts from until one leads on.
const SEEDS: usize = 2;
/// The newest songs of a listening history it goes by.
const FROM_HISTORY: usize = 20;

/// The first of `tracks` that is none of `heard`, also under another address.
pub(super) fn first_unheard(tracks: Vec<TrackInfo>, heard: &[TrackInfo]) -> Option<TrackInfo> {
    tracks.into_iter().find(|track| {
        !heard
            .iter()
            .any(|old| key_of(old) == key_of(track) || verify(old, track).verdict == Verdict::Same)
    })
}

impl Services {
    /// A song to follow, and the one that led to it.
    pub(super) async fn suggestion(&self, taste: Taste) -> Option<(TrackInfo, TrackKey)> {
        let Taste {
            owner,
            own,
            turn,
            mut tired,
            last,
            mut heard,
        } = taste;
        heard.push(last);
        for seed in own.iter().take(SEEDS) {
            if let Some(found) = self.follow(seed, &heard).await {
                return Some(found);
            }
        }
        tired.extend(own.iter().map(key_of));
        if let Some(owner) = owner {
            for seed in self.history_of(owner, turn, &tired).await {
                if let Some(found) = self.follow(&seed, &heard).await {
                    return Some(found);
                }
            }
        }
        // Nobody's taste is known, or it is used up.
        for seed in heard.iter().rev().take(SEEDS) {
            if let Some(found) = self.follow(seed, &heard).await {
                return Some(found);
            }
        }
        None
    }

    async fn follow(&self, seed: &TrackInfo, heard: &[TrackInfo]) -> Option<(TrackInfo, TrackKey)> {
        // Nothing follows from the name of a station.
        if seed.live {
            return None;
        }
        match self.resolver.related(seed, CANDIDATES).await {
            Ok(tracks) => first_unheard(tracks, heard).map(|found| (found, key_of(seed))),
            Err(error) => {
                tracing::warn!(%error, provider = seed.provider.key(), "autoplay lookup failed");
                None
            }
        }
    }

    /// Songs the user listened to, others each turn. None if they keep no
    /// history, also when some is left from before.
    pub(super) async fn history_of(
        &self,
        user: u64,
        turn: usize,
        but: &[TrackKey],
    ) -> Vec<TrackInfo> {
        let read = async {
            if !self.history || !self.store.user_settings(user).await?.history_enabled {
                return Ok(Vec::new());
            }
            let page = self.store.history_page(user, 1, FROM_HISTORY).await?;
            Ok::<_, serenya_store::Error>(page.items)
        };
        let items = read.await.unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read a history for autoplay");
            Vec::new()
        });
        let mut songs: Vec<TrackInfo> = Vec::new();
        for item in items {
            let song = item.entry.to_track_info();
            let key = key_of(&song);
            if !but.contains(&key) && !songs.iter().any(|known| key_of(known) == key) {
                songs.push(song);
            }
        }
        if !songs.is_empty() {
            let turn = turn % songs.len();
            songs.rotate_left(turn);
            songs.truncate(SEEDS);
        }
        let mut named = Vec::with_capacity(songs.len());
        for song in songs {
            // Some catalogs do not let their names be kept.
            if song.title.is_empty() {
                match self.resolver.track(song.provider, &song.id).await {
                    Ok(song) => named.push(song),
                    Err(error) => {
                        tracing::debug!(%error, "cannot name a song of a history");
                    }
                }
            } else {
                named.push(song);
            }
        }
        named
    }
}
