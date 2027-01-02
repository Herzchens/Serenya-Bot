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
        let mut can = Capabilities::default();
        can.search = true;
        can.audio = true;
        can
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
    let mut config = ResonareConfig::default();
    config.allow_private_networks = true;
    Arc::get_mut(&mut services).unwrap().resolver =
        Resonare::with_providers(config, vec![Arc::new(Directory(server.base.clone()))]).unwrap();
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
    assert!(now.body.contains("===>]`\nLive"), "{}", now.body);
    // Nothing that only a song has.
    let fields: Vec<_> = now.fields.iter().map(|(name, _)| name.as_str()).collect();
    for name in ["Seekable", "Loop", "Autoplay", "Lyrics"] {
        assert!(!fields.contains(&name), "{fields:?}");
    }
    assert_eq!(now.footer, None);
    let (buttons, menu) = offered(&now);
    let none = ["rw", "fw", "loop", "shuffle", "autoplay", "lyrics"];
    assert!(buttons.iter().all(|b| !none.contains(b)), "{buttons:?}");
    assert!(!menu.contains(&"seek"), "{menu:?}");
    assert!(buttons.contains(&"leave") && !menu.contains(&"leave"));

    compact_panel(&rig, true).await;
    let now = rig.say(ALICE, "np").await;
    assert!(now.body.contains("On air: **Some"), "{}", now.body);
    let (buttons, menu) = offered(&now);
    assert_eq!(buttons, ["previous", "pause", "skip", "stop", "queue"]);
    assert!(
        menu.contains(&"sleep") && menu.contains(&"leave"),
        "{menu:?}"
    );
    assert!(!now.body.contains("Source"), "{}", now.body);
    assert!(
        menu.iter().all(|m| *m != "seek" && !none.contains(m)),
        "{menu:?}"
    );
    refused(&rig.say(ALICE, "seek 10s").await, "cannot seek");
    rig.say(ALICE, "stop").await;
}

/// What the card says of a stream with titles of its own, whose station
/// answers at `gateway`, once it names `song`.
async fn on_listen_moe(gateway: &str, song: &str) -> (Rig, Reply) {
    let server = Server::start(|_| {
        let mut answer = Answer::ok(with_title(&fixture("tone.mp3"), "Another name"));
        answer.headers = vec![
            ("icy-name".into(), "Some Radio".into()),
            ("icy-metaint".into(), ICY_INTERVAL.to_string()),
        ];
        answer.endless = true;
        answer
    })
    .await;
    let mut services = services().await;
    let host = server.base.trim_start_matches("http://");
    Arc::get_mut(&mut services).unwrap().listen_moe =
        crate::player::listen_moe::ListenMoe::at(host, gateway);
    let rig = Rig::with(services).await;
    rig.say(ALICE, &format!("play {}/stream", server.base))
        .await;
    for _ in 0..200 {
        let now = rig.say(ALICE, "np").await;
        if now.body.contains(&format!("On air: **{song}**")) {
            return (rig, now);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{song} is not shown");
}

/// The streams of LISTEN.moe have no titles, or ones without a picture.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listen_moe_says_itself_what_it_plays() {
    let (gateway, open) = crate::player::listen_moe::tests::gateway(true).await;
    let (rig, now) = on_listen_moe(&gateway, "Yumi Hara, Aimer - Yuunagi").await;
    let cover = now.thumbnail.expect("the cover of the song");
    assert!(
        cover.starts_with("https://cdn.listen.moe/covers/"),
        "{cover}"
    );
    rig.say(ALICE, "stop").await;
    for _ in 0..200 {
        if open.load(Ordering::SeqCst) == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the gateway is still asked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listen_moe_plays_on_when_it_does_not_say_what() {
    let (_, now) = on_listen_moe("ws://127.0.0.1:1", "Another name").await;
    assert_eq!(now.thumbnail, None);
}

/// Regression: the panel had no title at all then, until the stream named the
/// next song.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_titles_of_the_stream_come_back_when_listen_moe_falls_silent() {
    let (gateway, _) = crate::player::listen_moe::tests::gateway(false).await;
    let (rig, _) = on_listen_moe(&gateway, "Yumi Hara, Aimer - Yuunagi").await;
    for _ in 0..100 {
        let now = rig.say(ALICE, "np").await;
        if now.body.contains("On air: **Another name**") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the title is gone");
}
