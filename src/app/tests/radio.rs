//! Stations are found by genre and country and say what they play.

use resonare::provider::{Capabilities, Link, Provider, SearchHit, SearchRequest};
use resonare::{Container, Delivery, MediaSource, Resonare, ResonareConfig};
use serenya_testkit::audio::{ICY_INTERVAL, Reply as Answer, Server, fixture, with_title};

use super::*;

/// Knows one station, which must be asked for by its filters.
struct Directory(String);

#[async_trait::async_trait]
impl Provider for Directory {
    fn id(&self) -> ProviderId {
        ProviderId::Radio
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            search: true,
            audio: true,
            ..Capabilities::default()
        }
    }

    fn parse_url(&self, _: &reqwest::Url) -> Option<Link> {
        None
    }

    async fn search(&self, request: &SearchRequest) -> resonare::Result<Vec<SearchHit>> {
        assert_eq!(request.query, "night genre:drum_and_bass country:DE");
        Ok(vec![SearchHit::track(self.track("s").await?)])
    }

    async fn track(&self, id: &str) -> resonare::Result<TrackInfo> {
        let mut station = TrackInfo::new(self.id(), id, "https://example.com/s", "Some Station");
        station.live = true;
        Ok(station)
    }

    async fn resolve_audio(&self, _: &TrackInfo) -> resonare::Result<MediaSource> {
        let mut source = MediaSource::progressive(self.id(), format!("{}/live", self.0));
        source.container = Container::Mp3;
        source.delivery = Delivery::Broadcast;
        source.seekable = false;
        Ok(source)
    }

    async fn health(&self) -> resonare::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_station_is_found_played_and_names_its_song() {
    let server = Server::start(|_| {
        let mut answer = Answer::ok(with_title(&fixture("tone.mp3"), "Some *Song*"));
        answer.headers = vec![("icy-metaint".into(), ICY_INTERVAL.to_string())];
        answer
    })
    .await;
    let mut services = services().await;
    Arc::get_mut(&mut services).unwrap().resolver = Resonare::with_providers(
        ResonareConfig {
            allow_private_networks: true,
            ..ResonareConfig::default()
        },
        vec![Arc::new(Directory(server.base.clone()))],
    )
    .unwrap();
    let rig = Rig::with(services).await;
    refused(&rig.say(ALICE, "radio").await, "Give a station name");

    let line = "radio night --genre \"drum and bass\" --country DE";
    let offer = rig.say(ALICE, line).await;
    let Some(Row::Select { action, .. }) = offer.rows.first() else {
        panic!("a menu, not {offer:?}");
    };
    rig.app
        .component(caller(ALICE), action, &["0".to_owned()])
        .await;

    let mut now = rig.say(ALICE, "np").await;
    for _ in 0..200 {
        if now.body.contains("On air") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        now = rig.say(ALICE, "np").await;
    }
    assert_eq!(now.title.as_deref(), Some("Some Station"));
    assert!(
        now.body.contains("On air: **Some \\*Song\\***"),
        "{}",
        now.body
    );
    assert!(now.body.contains("live"), "{}", now.body);
    refused(&rig.say(ALICE, "seek 10s").await, "cannot seek");
    rig.say(ALICE, "stop").await;
}
