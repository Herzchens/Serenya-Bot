//! Spotify tracks are stored as links, and named again when they are needed.

use resonare::provider::{Capabilities, Link, Provider};
use resonare::{Container, MediaSource, Resonare, ResonareConfig};

use super::*;
use crate::session::state::Status;

const LINK: &str = "https://open.spotify.com/track/abc";

/// Answers for one Spotify track and plays a local file for it.
struct Spotify(String);

#[async_trait::async_trait]
impl Provider for Spotify {
    fn id(&self) -> ProviderId {
        ProviderId::Spotify
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            audio: true,
            ..Capabilities::default()
        }
    }

    fn parse_url(&self, url: &reqwest::Url) -> Option<Link> {
        (url.as_str() == LINK).then(|| Link {
            kind: resonare::EntityKind::Track,
            id: "abc".into(),
        })
    }

    async fn track(&self, id: &str) -> resonare::Result<TrackInfo> {
        let mut track = TrackInfo::new(ProviderId::Spotify, id, LINK, "Found Again");
        track.artists = vec!["Somebody".into()];
        Ok(track)
    }

    async fn resolve_audio(&self, _: &TrackInfo) -> resonare::Result<MediaSource> {
        let mut source =
            MediaSource::progressive(ProviderId::Spotify, format!("{}/long.wav", self.0));
        source.container = Container::Wav;
        Ok(source)
    }

    async fn health(&self) -> resonare::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stored_spotify_track_is_a_link_until_it_is_shown_or_played() {
    let base = serve();
    let mut services = services().await;
    Arc::get_mut(&mut services).unwrap().resolver = Resonare::with_providers(
        ResonareConfig {
            allow_private_networks: true,
            ..ResonareConfig::default()
        },
        vec![Arc::new(Spotify(base))],
    )
    .unwrap();
    let rig = Rig::with(services).await;
    let added = rig.say(ALICE, &format!("favorite add {LINK}")).await;
    assert_eq!(added.body, "Added 1 to your favorites.");

    let store = &rig.app.services.store;
    let favorites = store.favorites(ALICE).await.unwrap();
    let (_, kept) = store
        .load_playlist(ALICE, favorites.id.into())
        .await
        .unwrap();
    assert!(kept[0].is_unnamed(), "{kept:?}");

    let list = rig.say(ALICE, "favorite list").await;
    let line = format!("[Found Again](<{LINK}>) · Somebody");
    assert!(list.body.contains(&line), "{}", list.body);

    rig.say(ALICE, "favorite play").await;
    let session = rig.app.session(1).await.unwrap();
    for _ in 0..200 {
        let playing = session.run(|s, _| s.status() == Status::Playing);
        if playing.await.unwrap() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let now = rig.say(ALICE, "np").await;
    assert_eq!(now.title.as_deref(), Some("Found Again"));
}
