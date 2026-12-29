//! What autoplay plays next: something related to the newest song added to the
//! session. The listening history of whoever started it only decides between
//! songs that fit as well, and leads when nothing in the session does: who
//! listened to fast music all day and turns to calm music wants calm music.

use std::collections::HashSet;
use std::pin::Pin;
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::FuturesUnordered;

use resonare::matching::verify;
use resonare::{TrackInfo, Verdict};

use super::Services;
use crate::session::state::{Taste, TrackKey, key_of};

/// Candidates asked for when continuing a finished queue. One answer has about
/// this many.
const CANDIDATES: usize = 25;
/// How many songs of each kind it starts from until one leads on.
const SEEDS: usize = 2;
/// So many of the first songs of an answer fit as well as one another.
const AS_GOOD: usize = 5;
/// The newest songs of a listening history it goes by.
const FROM_HISTORY: usize = 20;

/// A song mostly leads on within this long. The next one is then tried too.
const OVERLAP: Duration = Duration::from_millis(1200);
/// How long an answer waits for those of songs that say better what is wanted.
const GRACE: Duration = Duration::from_millis(1500);

/// What the first of `lookups` finds that finds anything. Each starts when the
/// one before has failed or taken a while, and all go on until one is chosen.
pub(super) async fn first_found<T>(lookups: Vec<BoxFuture<'_, Option<T>>>) -> Option<T> {
    let mut waiting = lookups.into_iter().enumerate();
    let mut running = FuturesUnordered::new();
    // Those before it are still looked up.
    let mut best: Option<(usize, T)> = None;
    let mut pending: Vec<usize> = Vec::new();
    let mut timer: Pin<Box<tokio::time::Sleep>> = Box::pin(tokio::time::sleep(OVERLAP));
    let mut start = true;
    loop {
        if std::mem::take(&mut start)
            && best.is_none()
            && let Some((at, lookup)) = waiting.next()
        {
            pending.push(at);
            running.push(async move { (at, lookup.await) });
            timer.as_mut().reset(tokio::time::Instant::now() + OVERLAP);
        }
        if let Some((at, found)) = best.take_if(|(at, _)| pending.iter().all(|p| p > at)) {
            tracing::debug!(at, "autoplay found a song");
            return Some(found);
        }
        if pending.is_empty() {
            return None;
        }
        tokio::select! {
            Some((at, found)) = running.next() => {
                pending.retain(|p| *p != at);
                match found {
                    Some(found) if best.as_ref().is_none_or(|(b, _)| at < *b) => {
                        if best.is_none() {
                            timer.as_mut().reset(tokio::time::Instant::now() + GRACE);
                        }
                        best = Some((at, found));
                    }
                    Some(_) => {}
                    None => start = true,
                }
            }
            () = &mut timer => {
                if let Some((_, found)) = best {
                    return Some(found);
                }
                start = true;
                // Until there is something new to wait for.
                timer.as_mut().reset(tokio::time::Instant::now() + OVERLAP);
            }
        }
    }
}

/// The first of `tracks` that is none of `heard`, also under another address.
/// One by an artist of `liked` goes first if it is about as good.
pub(super) fn first_unheard(
    tracks: Vec<TrackInfo>,
    heard: &[TrackInfo],
    liked: &HashSet<String>,
) -> Option<TrackInfo> {
    let mut good = tracks.into_iter().filter(|track| {
        !heard
            .iter()
            .any(|old| key_of(old) == key_of(track) || is_same_song(old, track))
    });
    let first = good.next()?;
    let by_liked = |track: &TrackInfo| artists(track).any(|artist| liked.contains(&artist));
    if by_liked(&first) {
        return Some(first);
    }
    Some(good.take(AS_GOOD - 1).find(by_liked).unwrap_or(first))
}

/// Whether both are the same song, however long. A music video may have a story
/// around it.
fn is_same_song(one: &TrackInfo, other: &TrackInfo) -> bool {
    let mut one = one.clone();
    one.duration = other.duration;
    verify(&one, other).verdict == Verdict::Same
}

fn artists(track: &TrackInfo) -> impl Iterator<Item = String> + '_ {
    let names = track.artists.iter().map(|name| name.trim().to_lowercase());
    names.filter(|name| !name.is_empty())
}

/// The song of `own` whose turn it is, if it is like the newest one, which
/// `around` is related to. One from before the mood changed is not.
pub(super) fn another_lead<'a>(
    own: &'a [TrackInfo],
    turn: usize,
    around: &[TrackInfo],
) -> Option<&'a TrackInfo> {
    let newest = own.first()?;
    let near: HashSet<String> = artists(newest)
        .chain(around.iter().flat_map(artists))
        .collect();
    let alike: Vec<&TrackInfo> = own[1..]
        .iter()
        .filter(|song| artists(song).any(|artist| near.contains(&artist)))
        .collect();
    let turn = turn % (alike.len() + 1);
    turn.checked_sub(1).map(|at| alike[at])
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
        let known = match owner {
            Some(owner) => self.listened(owner).await,
            None => Vec::new(),
        };
        let liked: HashSet<String> = known.iter().flat_map(artists).collect();
        // All of those are known. What played last is nearer to them than what
        // was added long before.
        let newest = own.first().map(key_of);
        let lately = heard.iter().rev().take(SEEDS);
        let before = own.iter().skip(1).take(SEEDS);
        let mut seeds: Vec<&TrackInfo> = Vec::new();
        for seed in lately.chain(before) {
            let key = key_of(seed);
            let known = seeds.iter().any(|seed| key_of(seed) == key);
            if !known && Some(&key) != newest.as_ref() && !tired.contains(&key) {
                seeds.push(seed);
            }
        }
        let (heard, liked) = (&heard, &liked);
        let mut lookups: Vec<BoxFuture<'_, _>> = Vec::with_capacity(seeds.len() + 1);
        if let Some(newest) = own.first() {
            lookups.push(Box::pin(self.near(newest, &own, turn, heard, liked)));
        }
        for seed in seeds {
            lookups.push(Box::pin(self.follow(seed, heard, liked)));
        }
        if let Some(found) = first_found(lookups).await {
            return Some(found);
        }
        tired.extend(own.iter().map(key_of));
        let seeds = self.history_seeds(known, turn, &tired).await;
        let mut lookups: Vec<BoxFuture<'_, _>> = Vec::with_capacity(seeds.len());
        for seed in &seeds {
            lookups.push(Box::pin(self.follow(seed, heard, liked)));
        }
        first_found(lookups).await
    }

    /// Goes by the newest song, or by one like it when it is that one's turn.
    async fn near(
        &self,
        newest: &TrackInfo,
        own: &[TrackInfo],
        turn: usize,
        heard: &[TrackInfo],
        liked: &HashSet<String>,
    ) -> Option<(TrackInfo, TrackKey)> {
        let around = self.around(newest).await;
        if let Some(lead) = another_lead(own, turn, &around)
            && let Some(found) = self.follow(lead, heard, liked).await
        {
            return Some(found);
        }
        first_unheard(around, heard, liked).map(|found| (found, key_of(newest)))
    }

    async fn follow(
        &self,
        seed: &TrackInfo,
        heard: &[TrackInfo],
        liked: &HashSet<String>,
    ) -> Option<(TrackInfo, TrackKey)> {
        let tracks = self.around(seed).await;
        first_unheard(tracks, heard, liked).map(|found| (found, key_of(seed)))
    }

    /// Songs related to `seed`, none if they cannot be had.
    async fn around(&self, seed: &TrackInfo) -> Vec<TrackInfo> {
        // Nothing follows from the name of a station.
        if seed.live {
            return Vec::new();
        }
        self.resolver
            .related(seed, CANDIDATES)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, provider = seed.provider.key(), "autoplay lookup failed");
                Vec::new()
            })
    }

    /// The newest songs a user listened to. None if they keep no history, also
    /// when some is left from before.
    pub(super) async fn listened(&self, user: u64) -> Vec<TrackInfo> {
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
        items
            .iter()
            .map(|item| item.entry.to_track_info())
            .collect()
    }

    /// Some of the songs `known` from a history, others each turn.
    pub(super) async fn history_seeds(
        &self,
        known: Vec<TrackInfo>,
        turn: usize,
        but: &[TrackKey],
    ) -> Vec<TrackInfo> {
        let mut songs: Vec<TrackInfo> = Vec::new();
        for song in known {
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
