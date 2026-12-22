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
        let mut can = Capabilities::default();
        can.audio = true;
        can
    }

    fn parse_url(&self, url: &reqwest::Url) -> Option<Link> {
        (url.as_str() == LINK).then(|| Link::new(resonare::EntityKind::Track, "abc"))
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
    let mut config = ResonareConfig::default();
    config.allow_private_networks = true;
    Arc::get_mut(&mut services).unwrap().resolver =
        Resonare::with_providers(config, vec![Arc::new(Spotify(base))]).unwrap();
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

/// Answers after a while, and notes when it was asked for audio.
struct Distant(String, Arc<std::sync::Mutex<Option<std::time::Instant>>>);

#[async_trait::async_trait]
impl Provider for Distant {
    fn id(&self) -> ProviderId {
        ProviderId::Spotify
    }

    fn capabilities(&self) -> Capabilities {
        Spotify(String::new()).capabilities()
    }

    fn parse_url(&self, url: &reqwest::Url) -> Option<Link> {
        Spotify(String::new()).parse_url(url)
    }

    async fn track(&self, id: &str) -> resonare::Result<TrackInfo> {
        tokio::time::sleep(Duration::from_millis(300)).await;
        Spotify(String::new()).track(id).await
    }

    async fn resolve_audio(&self, track: &TrackInfo) -> resonare::Result<MediaSource> {
        self.1
            .lock()
            .unwrap()
            .get_or_insert(std::time::Instant::now());
        Spotify(self.0.clone()).resolve_audio(track).await
    }

    async fn health(&self) -> resonare::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_song_is_looked_up_while_the_bot_joins() {
    let asked = Arc::default();
    let mut services = services().await;
    let mut config = ResonareConfig::default();
    config.allow_private_networks = true;
    let provider = Arc::new(Distant(serve(), Arc::clone(&asked)));
    Arc::get_mut(&mut services).unwrap().resolver =
        Resonare::with_providers(config, vec![provider]).unwrap();
    let rig = Rig::with(services).await;
    let play = |channel| {
        let words = prefix_words().unwrap();
        let invocation = parse_prefix(&words, &format!("play {LINK}"), None);
        let caller = Caller {
            voice_channel: Some(channel),
            ..caller(ALICE)
        };
        rig.app.dispatch(caller, invocation.unwrap().unwrap())
    };
    // One that cannot be entered is still said to be, and nothing plays.
    let refused = play(98).await;
    assert!(refused.body.contains("closed"), "{}", refused.body);
    assert!(rig.app.session(1).await.is_none());
    rig.app.services.resolver.clear_caches();
    asked.lock().unwrap().take();

    let began = std::time::Instant::now();
    let reply = play(FAR).await;
    let took = began.elapsed();
    assert!(reply.body.contains("Preparing"), "{}", reply.body);
    // The join takes 600 ms and the lookup 300.
    assert!(took < Duration::from_millis(850), "{took:?}");
    let audio = asked.lock().unwrap().expect("asked for audio") - began;
    assert!(audio < Duration::from_millis(550), "{audio:?}");
}
