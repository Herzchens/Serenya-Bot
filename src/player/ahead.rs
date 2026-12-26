//! Finds the audio of the next entries while the playing one is heard, so that
//! a skip has only to open it. One that is nowhere is known before its turn.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use resonare::{AudioResolution, MediaSource, ProviderId, TrackInfo};

use super::timings::Stage;
use super::{Failure, Services, Worker, lock};
use crate::domain::queue::{Entry, EntryId};
use crate::language;
use crate::session::actor::SessionHandle;
use crate::session::state::FailureKind;
use crate::ui::reasons;

/// Skips and additions mostly come in a row, and only the last one counts.
pub(super) const SETTLE: Duration = Duration::from_secs(2);
/// How many entries that are nowhere are passed over to find one that plays.
const DEPTH: usize = 4;
/// How long an answer without an end of its own is relied on.
const LIFETIME: Duration = Duration::from_mins(5);
/// An address is not used this shortly before it expires.
const MARGIN: Duration = Duration::from_mins(1);

/// Where the audio of an entry is.
#[derive(Clone)]
pub(super) struct Found {
    /// What the track is called, when the entry knew only its link.
    pub named: Option<TrackInfo>,
    pub resolution: AudioResolution,
}

type Answer = Result<Box<Found>, Failure>;

struct Known {
    entry: EntryId,
    since: Instant,
    answer: Answer,
}

impl Known {
    fn holds(&self) -> bool {
        let age = self.since.elapsed();
        match &self.answer {
            Ok(found) => {
                let AudioResolution { source, track, .. } = &found.resolution;
                lasts(source, track.duration, age)
            }
            Err(_) => age < LIFETIME,
        }
    }
}

/// Whether an address found `age` ago still serves for a track of `length`.
fn lasts(source: &MediaSource, length: Option<Duration>, age: Duration) -> bool {
    if age < LIFETIME {
        return !source.expires_within(MARGIN);
    }
    // Asking again gives a newer one, so it has to last to the end.
    let (Some(_), Some(length)) = (source.expires_at, length) else {
        return false;
    };
    !source.expires_within(length + MARGIN)
}

/// What is known of the entries whose turn comes next.
#[derive(Clone, Default)]
pub(super) struct Foreseen(Arc<Mutex<Vec<Known>>>);

impl Foreseen {
    pub fn of(&self, entry: EntryId) -> Option<Answer> {
        let known = lock(&self.0);
        let known = known.iter().find(|k| k.entry == entry && k.holds());
        known.map(|k| k.answer.clone())
    }

    pub fn forget(&self, entry: EntryId) {
        lock(&self.0).retain(|k| k.entry != entry);
    }

    fn keep(&self, entries: &[Entry]) {
        lock(&self.0).retain(|k| k.holds() && entries.iter().any(|e| e.id == k.entry));
    }

    fn add(&self, entry: EntryId, answer: Answer) {
        let since = Instant::now();
        lock(&self.0).push(Known {
            entry,
            since,
            answer,
        });
    }
}

/// Asks for the audio of an entry.
pub(super) async fn find(services: &Services, entry: &Entry, exclude: &[ProviderId]) -> Answer {
    let failed = |error: resonare::Error, asked| {
        let kind = match error {
            resonare::Error::NoVerifiedMatch
            | resonare::Error::OnlySimilar { complete: true, .. } => FailureKind::Unmatched,
            _ => FailureKind::Source,
        };
        Failure {
            kind,
            provider: entry.track.provider,
            why: reasons::unplayable(&error, asked),
            detail: error.to_string(),
        }
    };
    let asked = Instant::now();
    let known = &entry.track;
    let named = if known.title.is_empty() {
        let found = services.resolver.track(known.provider, &known.id).await;
        Some(found.map_err(|error| failed(error, None))?)
    } else {
        None
    };
    let track = named.as_ref().unwrap_or(known);
    let resolution = services
        .resolver
        .resolve_audio(track, entry.mode, exclude)
        .await
        .map_err(|error| failed(error, Some((track, entry.mode))))?;
    // Here and not where it is waited for, which is mostly no time at all.
    services.timings.record(Stage::Resolve, asked.elapsed());
    Ok(Box::new(Found { named, resolution }))
}

impl Worker {
    /// Finds out about what follows `generation` once `after` has passed.
    pub(super) fn look_ahead(&mut self, session: SessionHandle, generation: u64, after: Duration) {
        self.forget_ahead();
        let (services, foreseen) = (self.services.clone(), self.foreseen.clone());
        let guild = self.guild;
        self.ahead = Some(crate::logging::spawn(async move {
            tokio::time::sleep(after).await;
            let next = session.run(move |state, _| state.following(generation, DEPTH));
            // A closed session plays nothing more.
            let Ok(next) = next.await else {
                return;
            };
            foreseen.keep(&next);
            for entry in next {
                let answer = match foreseen.of(entry.id) {
                    Some(answer) => answer,
                    None => {
                        let tongue = services.tongue_of(entry.requester).await;
                        let found = find(&services, &entry, &[]);
                        let answer = language::speaking(tongue, found).await;
                        // Another failure may be gone by its turn.
                        let lasts = !matches!(&answer, Err(f) if f.kind != FailureKind::Unmatched);
                        if lasts {
                            foreseen.add(entry.id, answer.clone());
                        }
                        answer
                    }
                };
                match answer {
                    Err(failure) if failure.kind == FailureKind::Unmatched => {}
                    Err(failure) => {
                        tracing::debug!(reason = failure.detail, "cannot look up the next track");
                        return;
                    }
                    Ok(found) => {
                        let recording = &found.resolution.track;
                        services.foresee_segments(guild, recording).await;
                        return;
                    }
                }
            }
        }));
    }

    pub(super) fn forget_ahead(&mut self) {
        if let Some(task) = self.ahead.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;

    #[test]
    fn an_old_address_must_outlast_the_song() {
        const MINUTE: Duration = Duration::from_mins(1);
        let mut source = MediaSource::progressive(ProviderId::SoundCloud, "https://a.test/a");
        let song = Some(MINUTE * 4);
        assert!(lasts(&source, song, MINUTE));
        assert!(!lasts(&source, song, MINUTE * 6), "nobody said how long");

        source.expires_at = Some(SystemTime::now() + MINUTE * 10);
        assert!(lasts(&source, song, MINUTE * 6));
        assert!(!lasts(&source, Some(MINUTE * 10), MINUTE * 6));
        assert!(!lasts(&source, None, MINUTE * 6), "how long is it?");
        // One just found is as good as it gets, however long the song.
        assert!(lasts(&source, Some(MINUTE * 60), MINUTE));
        source.expires_at = Some(SystemTime::now() + MINUTE / 2);
        assert!(!lasts(&source, song, Duration::ZERO));
    }
}
