//! Whether there are lyrics to the song a panel shows.

use std::sync::{Arc, PoisonError};

use resonare::lyrics::{Lyrics, LyricsError, LyricsFormat, LyricsRequest};
use resonare::{ProviderId, TrackInfo};

use super::App;
use crate::tr;

/// What is known of the lyrics to a song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sung {
    Looking,
    /// They can be shown in time with the music.
    Timed,
    Plain,
    Instrumental,
    Missing,
    /// Nobody could be asked, or not everybody who may have them.
    Failed,
}

/// The song by its provider and id, and what is known of its lyrics.
pub(super) type Known = ((ProviderId, String), Sung);

impl Sung {
    fn of(found: &Result<Lyrics, LyricsError>) -> Self {
        match found {
            Ok(lyrics) if lyrics.instrumental => Self::Instrumental,
            Ok(lyrics) if lyrics.format == LyricsFormat::Plain => Self::Plain,
            Ok(_) => Self::Timed,
            Err(LyricsError::NotFound { failures } | LyricsError::NoVerifiedMatch { failures })
                if failures.is_empty() =>
            {
                Self::Missing
            }
            Err(_) => Self::Failed,
        }
    }

    pub(super) fn text(self) -> String {
        match self {
            Self::Looking => tr!("value.lyrics_looking"),
            Self::Timed => tr!("value.lyrics_timed"),
            Self::Plain => tr!("value.yes"),
            Self::Instrumental => tr!("value.lyrics_instrumental"),
            Self::Missing => tr!("value.lyrics_missing"),
            Self::Failed => tr!("value.lyrics_failed"),
        }
    }
}

fn key_of(track: &TrackInfo) -> (ProviderId, String) {
    (track.provider, track.id.clone())
}

impl App {
    pub(super) fn sung_in(&self, guild: u64, track: &TrackInfo) -> Sung {
        let sung = self.sung.lock().unwrap_or_else(PoisonError::into_inner);
        match sung.get(&guild) {
            Some((song, state)) if *song == key_of(track) => *state,
            _ => Sung::Looking,
        }
    }

    pub(super) fn forget_lyrics(&self, guild: u64) {
        let mut sung = self.sung.lock().unwrap_or_else(PoisonError::into_inner);
        sung.remove(&guild);
    }

    /// Looks for the lyrics to the song that plays, once, and has the panel say
    /// so. The panel never waits for it, and `lyrics` has them at hand then.
    pub(super) async fn look_for_lyrics(self: &Arc<Self>, guild: u64) {
        if self.services.lyrics.is_none() {
            return;
        }
        let Some(session) = self.session(guild).await else {
            return;
        };
        let playing = |state: &mut crate::session::state::SessionState, _| {
            state.queue.current().map(|entry| entry.track.clone())
        };
        let Ok(Some(track)) = session.run(playing).await else {
            return;
        };
        if track.live {
            return;
        }
        let song = key_of(&track);
        {
            let mut sung = self.sung.lock().unwrap_or_else(PoisonError::into_inner);
            if sung.get(&guild).is_some_and(|(known, _)| *known == song) {
                return;
            }
            sung.insert(guild, (song.clone(), Sung::Looking));
        }
        let app = Arc::downgrade(self);
        let services = self.services.clone();
        crate::logging::spawn(async move {
            let Some(service) = &services.lyrics else {
                return;
            };
            let found = service.fetch(&track, &LyricsRequest::default()).await;
            let state = Sung::of(&found);
            if let (Sung::Failed, Err(error)) = (state, &found) {
                tracing::info!(%error, "cannot tell whether there are lyrics");
            }
            let Some(app) = app.upgrade() else {
                return;
            };
            let current = {
                let mut sung = app.sung.lock().unwrap_or_else(PoisonError::into_inner);
                let known = sung.get_mut(&guild).filter(|(known, _)| *known == song);
                known.map(|(_, known)| *known = state).is_some()
            };
            if current {
                app.panel_changed(guild);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::app::tests::{ALICE, Rig, Shown, caller};
    use crate::player::tests::services;

    fn found(format: &str, instrumental: bool) -> Result<Lyrics, LyricsError> {
        let matched = json!({"id": "1", "title": "Song", "artists": ["A"], "score": 1.0});
        let lyrics = json!({
            "format": format, "lines": [], "language": null, "provider": "lrclib",
            "matched": matched, "instrumental": instrumental,
        });
        Ok(serde_json::from_value(lyrics).unwrap())
    }

    #[test]
    fn what_was_found_is_what_is_said() {
        assert_eq!(Sung::of(&found("word", false)), Sung::Timed);
        assert_eq!(Sung::of(&found("line", false)), Sung::Timed);
        assert_eq!(Sung::of(&found("plain", false)), Sung::Plain);
        assert_eq!(Sung::of(&found("plain", true)), Sung::Instrumental);
    }

    /// A source that did not answer may have them.
    #[test]
    fn only_a_full_search_says_there_are_none() {
        let missing = |failures| Err(LyricsError::NotFound { failures });
        assert_eq!(Sung::of(&missing(Vec::new())), Sung::Missing);
        assert_eq!(Sung::of(&Err(LyricsError::NoProviders)), Sung::Failed);
    }

    /// Every song used to be shown with "Unknown", as nobody ever looked.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_panel_says_what_came_of_the_search() {
        let mut services = services().await;
        let mut config = resonare::lyrics::LyricsConfig::default();
        config.providers = Vec::new();
        let own = Arc::get_mut(&mut services).unwrap();
        let http = own.resolver.http().clone();
        own.lyrics = Some(Arc::new(resonare::lyrics::LyricsService::new(http, config)));
        let rig = Rig::with(services).await;
        rig.queue_paused(ALICE, &["one"]).await;
        let shown = async || {
            let card = rig.app.panel_card(caller(ALICE)).await.unwrap();
            let field = card.fields.into_iter().find(|(name, _)| name == "Lyrics");
            field.unwrap().1
        };
        assert_eq!(shown().await, "Searching");
        let (sender, mut drawn) = tokio::sync::mpsc::unbounded_channel();
        let message = Arc::new(Shown(sender));
        rig.app.keep_panel(caller(ALICE), message, None).await;
        // The panel is told by itself.
        let told = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while let Some(card) = drawn.recv().await {
                let fields = card.map(|card| card.fields).unwrap_or_default();
                if fields.iter().any(|(_, value)| value == "Could not check") {
                    return;
                }
            }
            panic!("the panel is gone");
        });
        told.await.unwrap();
        for (_, state) in rig.app.sung.lock().unwrap().values_mut() {
            *state = Sung::Timed;
        }
        assert_eq!(shown().await, "Yes, in time with the music");
    }
}
