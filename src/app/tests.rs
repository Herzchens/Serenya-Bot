//! Commands as typed, through the real parser, services and session.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use resonare::{ProviderId, TrackInfo};
use serenya_store::{Config, MatchMode};

use super::playback::Purpose;
use super::{App, Caller, Cleaned, Platform};
use crate::commands::invocation::parse_prefix;
use crate::commands::registry::prefix_words;
use crate::domain::perms::Presence;
use crate::domain::queue::SteerPosition;
use crate::player::tests::{FakeVoice, Stale, serve, services};
use crate::player::{Announce, Voice};
use crate::session::state::Status;
use crate::ui::reply::{Button, Reply, Row, Tone};

const OWNER: u64 = 42;
pub(crate) const ALICE: u64 = 7;
const BOB: u64 = 8;
const CAROL: u64 = 9;
const ROOM: u64 = 100;
/// A channel that takes long to join.
const FAR: u64 = 97;

/// Counts the joins it is asked for.
/// Counts its joins; the second is the application ID.
struct FakePlatform(Arc<AtomicUsize>, u64, Arc<Beside>);

/// What the platform does besides joining.
#[derive(Default)]
struct Beside {
    /// What was announced, and in which text channel.
    said: std::sync::Mutex<Vec<(u64, String)>>,
    /// Another account that is free.
    spare: std::sync::Mutex<Option<std::sync::Weak<App>>>,
    /// Music takes as long as it does, where it is otherwise read at once.
    realtime: AtomicBool,
}

impl Platform for FakePlatform {
    fn join(&self, _: u64, channel: u64) -> BoxFuture<'_, Result<(), String>> {
        let before = self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            // Discord takes its time, and other commands run meanwhile.
            let takes = if channel == FAR { 600 } else { 20 };
            tokio::time::sleep(Duration::from_millis(takes)).await;
            // Channel 98 stands for one the bot cannot enter, and 95 for one
            // whose voice server does not answer the first two times.
            (channel != 98 && (channel != 95 || before >= 2))
                .then_some(())
                .ok_or("closed".to_owned())
        })
    }

    fn is_voice_channel(&self, _: u64, channel: u64) -> bool {
        // Channel 96 is one of text.
        channel != 96
    }

    fn standing(&self, _: u64) -> Option<Option<u64>> {
        None
    }

    fn listeners(&self, _: u64, _: u64) -> Presence {
        Presence([ALICE, BOB, CAROL].into())
    }

    fn voice(&self, guild: u64) -> Arc<dyn Voice> {
        if stay::PARTY.contains(&guild) {
            return Arc::new(stay::LeavesWithTheOthers::default());
        }
        let voice = FakeVoice::default();
        voice.0.lock().unwrap().realtime = self.2.realtime.load(Ordering::SeqCst);
        Arc::new(voice)
    }

    fn all_accounts_busy(&self, _: u64, channel: u64) -> bool {
        // Channel 99 stands for "no bot left to send".
        channel == 99
    }

    fn stand_in(&self, _: u64, _: u64) -> Option<Arc<App>> {
        self.2.spare.lock().unwrap().as_ref()?.upgrade()
    }

    fn has_application(&self, _: u64, application: u64) -> bool {
        application == 7
    }

    fn application_id(&self) -> u64 {
        self.1
    }

    fn account_picture(&self) -> Option<String> {
        None
    }
    fn account_name(&self) -> String {
        "Test Bot".into()
    }

    fn announce(&self, _: u64, to: Arc<AtomicU64>) -> Announce {
        let beside = self.2.clone();
        Arc::new(move |card: Reply| {
            let channel = to.load(Ordering::SeqCst);
            beside.said.lock().unwrap().push((channel, card.body));
        })
    }

    fn reach(&self) -> super::Reach {
        super::Reach {
            accounts: 1,
            servers: 1,
            calls: 1,
        }
    }

    fn joined(&self) -> BoxFuture<'_, super::Memberships> {
        // The first says who may do what; the last fills a second page.
        let servers = (1..=6).map(|id| super::Joined {
            id,
            name: format!("Server_{id}"),
            members: Some(100 - id),
            accounts: vec![(7, "One".into()), (8, "Two".into())],
            reader: (id != 3).then_some(0),
            inviter: (id != 4).then_some(1),
        });
        let all = super::Memberships {
            servers: servers.collect(),
            unknown: vec!["Three".into()],
        };
        Box::pin(async { all })
    }

    fn invite(&self, account: usize, guild: u64) -> BoxFuture<'_, Result<Option<String>, String>> {
        assert_eq!(account, 0);
        Box::pin(async move { Ok((guild == 1).then(|| "known".into())) })
    }

    fn new_invite(
        &self,
        account: usize,
        guild: u64,
    ) -> BoxFuture<'_, Result<Option<String>, String>> {
        assert_eq!(account, 1);
        Box::pin(async move { Ok((guild == 2).then(|| "made".into())) })
    }

    fn latency(&self, _: u64) -> Option<Duration> {
        Some(Duration::from_millis(37))
    }

    fn cleanup(
        &self,
        _: u64,
        _: u64,
        scan: usize,
        prefix: Option<String>,
        _: Arc<crate::app::LivePanels>,
    ) -> BoxFuture<'_, Result<Cleaned, String>> {
        assert_eq!(prefix.as_deref(), Some("s."));
        Box::pin(async move {
            Ok(Cleaned {
                scanned: scan,
                removed: 1,
                stopped: scan > 1000,
                kept: 0,
            })
        })
    }
}

pub(crate) struct Rig {
    pub(crate) app: Arc<App>,
    base: String,
    joins: Arc<AtomicUsize>,
    beside: Arc<Beside>,
}

impl Rig {
    pub(crate) async fn new() -> Self {
        Self::with(services().await).await
    }

    pub(crate) async fn with(services: Arc<crate::player::Services>) -> Self {
        Self::configured(services, "").await
    }

    /// `more` continues the `bot` section of the configuration.
    async fn configured(services: Arc<crate::player::Services>, more: &str) -> Self {
        let config = Config::from_yaml(
            &format!("bot:\n  bot-token: t\n  owner-id: {OWNER}\n{more}"),
            None,
        )
        .unwrap();
        let joins = Arc::new(AtomicUsize::new(0));
        let beside = Arc::new(Beside::default());
        Self {
            app: Arc::new(App::new(
                Arc::new(config),
                None,
                services,
                Arc::new(FakePlatform(joins.clone(), 7, beside.clone())),
            )),
            base: serve(),
            joins,
            beside,
        }
    }

    async fn say(&self, user: u64, text: &str) -> Reply {
        let invocation = parse_prefix(&prefix_words().unwrap(), text, None)
            .unwrap()
            .unwrap();
        let reply = self.app.dispatch(caller(user), invocation).await;
        // A loading card is followed to what it is edited into.
        match &reply.then {
            Some(settling) => settling.wait().await.unwrap_or(reply),
            None => reply,
        }
    }

    /// Queues files slow enough not to matter: playback is paused at once.
    pub(crate) async fn queue_paused(&self, user: u64, names: &[&str]) {
        for (index, name) in names.iter().enumerate() {
            let reply = self
                .say(user, &format!("play {}/{name}.wav", self.base))
                .await;
            assert!(
                matches!(reply.tone, Tone::Success | Tone::Info),
                "{}",
                reply.body
            );
            if index == 0 {
                assert_eq!(self.say(user, "pause").await.tone, Tone::Success);
            }
        }
    }
}

pub(crate) fn caller(user: u64) -> Caller {
    Caller {
        user,
        guild: 1,
        text_channel: 2,
        voice_channel: Some(ROOM),
        guild_admin: false,
        moderator: false,
    }
}

fn refused(reply: &Reply, why: &str) {
    assert!(
        matches!(reply.tone, Tone::Error | Tone::Warning),
        "{}",
        reply.body
    );
    assert!(reply.private);
    assert!(reply.body.contains(why), "{}", reply.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playing_queues_and_shows_tracks() {
    let rig = Rig::new().await;
    refused(&rig.say(ALICE, "skip").await, "no track currently playing");
    let outsider = Caller {
        voice_channel: None,
        ..caller(ALICE)
    };
    let invocation = parse_prefix(&prefix_words().unwrap(), "play song", None)
        .unwrap()
        .unwrap();
    refused(
        &rig.app.dispatch(outsider, invocation).await,
        "voice channel",
    );

    rig.queue_paused(ALICE, &["one", "two", "three"]).await;
    let queue = rig.say(BOB, "queue").await;
    for name in ["one", "two", "three"] {
        assert!(queue.body.contains(name), "{}", queue.body);
    }
    let now = rig.say(BOB, "np").await;
    assert_eq!(now.title.as_deref(), Some("one"));
}

/// A direct link or a file on Google Drive does not say how long it plays: that
/// is known once it is open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_panel_shows_a_length_that_only_the_opened_file_told() {
    let rig = Rig::new().await;
    rig.say(ALICE, &format!("play {}/long.wav", rig.base)).await;
    let until = std::time::Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    while !seen.iter().any(|body: &String| body.contains(" / 0:14")) {
        assert!(std::time::Instant::now() < until, "{seen:?}");
        seen.push(rig.say(BOB, "np").await.body);
        seen.dedup();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_that_cannot_play_is_explained_in_plain_words() {
    let rig = Rig::new().await;
    for (path, why) in [
        ("page", crate::tr!("reason.not_playable")),
        ("missing.wav", crate::tr!("reason.not_found")),
    ] {
        let reply = rig.say(ALICE, &format!("play {}/{path}", rig.base)).await;
        refused(&reply, &why);
        assert!(!reply.body.contains("Direct"), "{}", reply.body);
    }
}

/// A service whose playlists nobody else can see.
struct Hidden;

#[async_trait::async_trait]
impl resonare::Provider for Hidden {
    fn id(&self) -> ProviderId {
        ProviderId::Spotify
    }
    fn capabilities(&self) -> resonare::Capabilities {
        resonare::Capabilities::default()
    }
    fn parse_url(&self, url: &reqwest::Url) -> Option<resonare::provider::Link> {
        use resonare::{EntityKind, provider::Link};
        let (kind, id) = url.path().trim_start_matches('/').split_once('/')?;
        let kind = match kind {
            "playlist" => EntityKind::Playlist,
            _ => EntityKind::Track,
        };
        Some(Link::new(kind, id))
    }
    async fn collection(
        &self,
        _: &resonare::provider::Link,
        _: usize,
    ) -> resonare::Result<resonare::Collection> {
        Err(resonare::Error::NotFound("Spotify: HTTP 404".into()))
    }
    async fn track(&self, _: &str) -> resonare::Result<resonare::TrackInfo> {
        Err(resonare::Error::NotFound("Spotify: HTTP 404".into()))
    }
    async fn health(&self) -> resonare::Result<()> {
        Ok(())
    }
}

/// The services say the same of a private playlist and of none at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_playlist_that_is_not_found_may_be_private() {
    let mut services = services().await;
    Arc::get_mut(&mut services).unwrap().resolver =
        resonare::Resonare::with_providers(Default::default(), vec![Arc::new(Hidden)]).unwrap();
    let rig = Rig::with(services).await;
    let playlist = "https://open.spotify.com/playlist/abc";
    let private = crate::tr!("reason.playlist_hidden");
    refused(&rig.say(ALICE, &format!("play {playlist}")).await, &private);
    let track = rig.say(ALICE, "play https://open.spotify.com/track/abc");
    refused(&track.await, &crate::tr!("reason.not_found"));
}

/// Finding the stream takes seconds at times, and so does choosing. The first
/// result is mostly the right one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_result_is_looked_up_while_somebody_chooses() {
    let asked = Arc::new(AtomicUsize::new(0));
    let mut services = services().await;
    let mut config = resonare::ResonareConfig::default();
    config.allow_private_networks = true;
    let source = crate::player::tests::Stale(
        ProviderId::SoundCloud,
        asked.clone(),
        format!("{}/long.wav", serve()),
        None,
    );
    Arc::get_mut(&mut services).unwrap().resolver =
        resonare::Resonare::with_providers(config, vec![Arc::new(source)]).unwrap();
    let rig = Rig::with(services).await;
    // Nobody waits for a stream here.
    rig.say(ALICE, "search quiet harbour").await;
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    let offer = rig.say(ALICE, "play quiet harbour").await;
    let Some(Row::Select { action, .. }) = offer.rows.first() else {
        panic!("no choice: {}", offer.body);
    };
    let found = tokio::time::timeout(Duration::from_secs(5), async {
        while asked.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    assert!(found.await.is_ok(), "nothing happens until the choice");
    let first = ["0".to_owned()];
    let picked = rig.app.component(caller(ALICE), action, &first).await;
    let Some(settling) = picked.then else {
        panic!("it does not start");
    };
    let started = settling.wait().await.unwrap();
    assert!(started.body.contains("Quiet Harbour"), "{}", started.body);
    assert_eq!(asked.load(Ordering::SeqCst), 1, "it was asked for again");
}

/// The entry it was offered for has left the queue by then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_similar_recording_plays_once_it_is_picked() {
    let mut services = services().await;
    let mut config = resonare::ResonareConfig::default();
    config.allow_private_networks = true;
    let audio = format!("{}/long.wav", serve());
    let provider = Stale(ProviderId::SoundCloud, Arc::default(), audio, None);
    Arc::get_mut(&mut services).unwrap().resolver =
        resonare::Resonare::with_providers(config, vec![Arc::new(provider)]).unwrap();
    let rig = Rig::with(services).await;
    let press = async |action: &str, values: &[String]| {
        let reply = rig.app.component(caller(ALICE), action, values).await;
        match &reply.then {
            Some(settling) => settling.wait().await.unwrap_or(reply),
            None => reply,
        }
    };
    let reply = press("exact:similar", &["soundcloud:near".into()]).await;
    assert!(reply.body.contains("Quiet Harbour"), "{reply:?}");
    let now = rig.say(BOB, "np").await;
    assert_eq!(now.title.as_deref(), Some("Quiet Harbour"));
    // With others waiting, it still comes next.
    let session = rig.app.session(1).await.unwrap();
    let others = ["one", "two"].map(|title| {
        let track = TrackInfo::new(ProviderId::SoundCloud, title, "", title);
        crate::domain::queue::NewEntry::by(BOB, track, resonare::MatchMode::Exact)
    });
    let bob = crate::domain::perms::Actor {
        user: BOB,
        in_channel: true,
        ..Default::default()
    };
    let added = session.run(move |state, _| state.play_batch(bob, others.into()));
    added.await.unwrap().unwrap();
    press("exact:similar", &["soundcloud:near".into()]).await;
    let waiting = session.run(|state, _| {
        let titles = state.queue.waiting().map(|entry| entry.track.title.clone());
        titles.collect::<Vec<_>>()
    });
    assert_eq!(waiting.await.unwrap(), ["Quiet Harbour", "one", "two"]);
    // One from an older version, or for a source that is not there any more.
    for item in ["exact:nothing", "exact:spotify:asked"] {
        let reply = press(item, &[]).await;
        assert!(
            matches!(reply.tone, Tone::Warning | Tone::Error),
            "{reply:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_users_cannot_take_over_the_session() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    refused(&rig.say(BOB, "stop").await, "session owner");
    refused(&rig.say(BOB, "clear").await, "session owner");
    refused(&rig.say(BOB, "remove 1").await, "another user");
    refused(&rig.say(BOB, "leave").await, "session owner");
    refused(&rig.say(BOB, "247 on").await, "admin");
    // Skipping another listener's track is a vote.
    let vote = rig.say(BOB, "skip").await;
    assert!(vote.body.contains("1/"), "{}", vote.body);

    let cleared = rig.say(OWNER, "clear").await.body;
    assert!(cleared.starts_with("Cleared 1 waiting track."), "{cleared}");
    assert_eq!(rig.say(ALICE, "stop").await.tone, Tone::Success);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn filters_are_per_user_and_conflicts_ask_first() {
    let rig = Rig::new().await;
    refused(
        &rig.say(ALICE, "filter reverb bassboost on").await,
        "not a reverb",
    );

    rig.say(ALICE, "filter speed nightcore on").await;
    let conflict = rig.say(ALICE, "filter speed daycore on").await;
    assert_eq!(conflict.tone, Tone::Warning, "{}", conflict.body);
    let Some(Row::Buttons(buttons)) = conflict.rows.first() else {
        panic!("a confirmation button");
    };
    assert_eq!(rig_settings(&rig, ALICE).await.unwrap(), r#"["nightcore"]"#);
    rig.app
        .component(caller(ALICE), &buttons[0].action, &[])
        .await;
    assert_eq!(rig_settings(&rig, ALICE).await.unwrap(), r#"["daycore"]"#);
    assert_eq!(rig_settings(&rig, BOB).await, None);
    rig.say(ALICE, "filter reset").await;
    assert_eq!(rig_settings(&rig, ALICE).await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_account_has_its_own_session_and_the_same_switches() {
    let rig = Rig::new().await;
    let second = rig.app.sibling(Arc::new(FakePlatform(
        Arc::new(AtomicUsize::new(0)),
        8,
        Arc::default(),
    )));
    rig.queue_paused(ALICE, &["one"]).await;
    assert!(rig.app.session(1).await.is_some());
    assert!(second.session(1).await.is_none());
    // One resolver, store and budget for all accounts.
    assert!(Arc::ptr_eq(&rig.app.services, &second.services));

    let words = prefix_words().unwrap();
    let say = |user, text: &str| {
        let invocation = parse_prefix(&words, text, None).unwrap().unwrap();
        second.dispatch(caller(user), invocation)
    };
    refused(&say(ALICE, "skip").await, "no track currently playing");
    let on = library::slash(
        &rig,
        library::admin(OWNER),
        "admin maintenance",
        &[("mode", "on")],
    );
    assert_ne!(on.await.tone, Tone::Error);
    refused(
        &say(ALICE, &format!("play {}/two.wav", rig.base)).await,
        "maintenance",
    );
    refused(&say(ALICE, "radio jazz").await, "maintenance");
}

async fn rig_settings(rig: &Rig, user: u64) -> Option<String> {
    let store = &rig.app.services.store;
    store.user_settings(user).await.unwrap().filter_profile
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offered_results_belong_to_whoever_searched() {
    let rig = Rig::new().await;
    let url = format!("{}/found.wav", rig.base);
    let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "found");
    let offer = rig
        .app
        .offer(caller(ALICE), vec![track], MatchMode::Exact, Purpose::Play);
    let Some(Row::Select { action, .. }) = offer.rows.first() else {
        panic!("a menu");
    };
    let picked = vec!["0".to_owned()];
    let reply = rig.app.component(caller(BOB), action, &picked).await;
    refused(&reply, "Only the person");
    let reply = rig.app.component(caller(ALICE), action, &picked).await;
    let reply = match &reply.then {
        Some(settling) => settling.wait().await.unwrap(),
        None => reply,
    };
    assert!(reply.body.contains("found"), "{}", reply.body);
    let reply = rig.app.component(caller(ALICE), action, &picked).await;
    refused(&reply, "expired");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steered_search_keeps_its_position_when_a_result_is_picked() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two", "three"]).await;
    let url = format!("{}/found.wav", rig.base);
    let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "found");
    let offer = rig.app.offer(
        caller(ALICE),
        vec![track],
        MatchMode::Exact,
        Purpose::Steer(SteerPosition::Index(1)),
    );
    let Some(Row::Select { action, .. }) = offer.rows.first() else {
        panic!("a menu");
    };
    let picked = rig
        .app
        .component(caller(ALICE), action, &["0".to_owned()])
        .await;
    assert_eq!(picked.tone, Tone::Success, "{}", picked.body);
    let queue = rig.say(ALICE, "queue").await.body;
    assert!(
        queue.find("found").unwrap() < queue.find("two").unwrap(),
        "{queue}"
    );
}

mod filter_panel;
mod garbage;
mod instances;
mod library;
mod radio;
mod spotify;
mod stay;
#[cfg(feature = "measurements")]
mod storm;
mod unruly;

#[tokio::test]
async fn a_search_is_offered_as_a_menu_unless_auto_is_asked_for() {
    let asks = Rig::new().await;
    let picks = Rig::configured(services().await, "resolver:\n  search-select: auto\n").await;
    for (rig, text, auto) in [
        (&asks, "play some song", false),
        (&asks, "play some song --select manual", false),
        (&asks, "play some song --select auto", true),
        (&picks, "play some song", true),
        (&picks, "play some song --select manual", false),
        (&picks, "play some song --select auto", true),
    ] {
        let invocation = parse_prefix(&prefix_words().unwrap(), text, None)
            .unwrap()
            .unwrap();
        let request = rig.app.request(caller(5), &invocation).await;
        let Ok(request) = request else {
            panic!("a query was given");
        };
        assert_eq!(request.options.auto_select, auto, "{text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn now_playing_shows_filters_and_has_playback_controls() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    rig.say(ALICE, "filter speed nightcore on").await;
    let card = rig.say(ALICE, "np").await;
    assert!(
        card.fields
            .iter()
            .any(|f| format!("{f:?}").contains("nightcore")),
        "{:?}",
        card.fields
    );
    assert!(card.embed);
    let rows: Vec<Vec<&str>> = card
        .rows
        .iter()
        .filter_map(|row| match row {
            Row::Buttons(buttons) => Some(buttons.iter().map(|b| b.action.as_str()).collect()),
            Row::Select { .. } | Row::Toggles { .. } => None,
        })
        .collect();
    assert_eq!(
        rows,
        [
            ["previous", "rw", "resume", "fw", "skip"],
            ["shuffle", "loop", "autoplay", "sleep", "stop"],
            ["favorite", "queue", "filters", "lyrics", "songinfo"],
        ]
        .map(|row| row.map(|name| format!("control:{name}")).to_vec())
        .into_iter()
        .chain([["mute", "quieter", "volume", "louder", "refresh"]
            .map(|name| format!("control:{name}"))
            .to_vec()])
        .collect::<Vec<_>>()
    );
    for row in &card.rows {
        if let Row::Buttons(buttons) = row {
            assert!(buttons.iter().all(|b| !b.label.contains("button.")));
        }
    }
    // A change made from the panel redraws the panel.
    let looped = rig.app.component(caller(ALICE), "control:loop", &[]).await;
    assert!(looped.embed && looped.in_place, "{looped:?}");
    // And everybody hears of it, and who it was.
    let said = looped.aside.as_deref().expect("nobody was told");
    assert!(!said.private && said.vanish.is_some(), "{said:?}");
    assert!(said.title.is_some(), "{said:?}");
    assert!(said.body.contains(&format!("<@{ALICE}>")), "{}", said.body);

    // A button is the command: the same permissions apply.
    refused(
        &rig.app.component(caller(BOB), "control:stop", &[]).await,
        "session owner",
    );
    let resumed = rig
        .app
        .component(caller(ALICE), "control:resume", &[])
        .await;
    assert!(resumed.embed && resumed.in_place, "{}", resumed.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_volume_is_set_by_command_and_from_the_panel() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    let shown = |card: &Reply| {
        let mut fields = card.fields.iter();
        let volume = fields.find(|(name, _)| name == "Volume");
        volume.map(|(_, value)| value.clone())
    };
    let offers = |card: &Reply, name: &str| {
        let action = format!("control:{name}");
        card.rows.iter().any(|row| match row {
            Row::Buttons(buttons) => buttons.iter().any(|b| b.action == action),
            _ => false,
        })
    };
    let press = async |name: &str| {
        let action = format!("control:{name}");
        rig.app.component(caller(ALICE), &action, &[]).await
    };
    let typed = async |text: &str| {
        let values = [text.to_owned()];
        rig.app
            .component(caller(ALICE), "modal:volume", &values)
            .await
    };
    assert!(rig.say(ALICE, "volume").await.body.contains("100%"));
    let louder = press("louder").await;
    assert!(louder.in_place, "{louder:?}");
    assert_eq!(shown(&louder).as_deref(), Some("110%"));
    assert_eq!(shown(&press("quieter").await).as_deref(), Some("100%"));

    // All of it, and with the sign people write.
    assert!(rig.say(ALICE, "volume 1000%").await.body.contains("1000%"));
    assert_eq!(shown(&press("louder").await).as_deref(), Some("1000%"));
    refused(&rig.say(ALICE, "volume 1001").await, "1000%");
    refused(&typed("loud").await, "1000%");
    assert!(press("volume").await.modal.is_some());
    assert_eq!(shown(&typed("35 %").await).as_deref(), Some("35%"));

    // One button silences it and brings it back, and so does turning it up.
    for back in ["unmute", "louder"] {
        let muted = press("mute").await;
        assert_eq!(shown(&muted).as_deref(), Some("0%"));
        assert!(offers(&muted, "unmute") && !offers(&muted, "mute"));
        let heard = press(back).await;
        assert_eq!(shown(&heard).as_deref(), Some("35%"), "{back}");
        assert!(offers(&heard, "mute") && !offers(&heard, "unmute"));
    }
    assert!(press("refresh").await.in_place);

    // It is everybody's, so not everybody sets it.
    refused(&rig.say(BOB, "volume 5").await, "session owner");
    assert!(rig.say(BOB, "volume").await.body.contains("35%"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_result_offers_play_next_and_save() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    rig.say(ALICE, "playlist create mix").await;
    let url = format!("{}/found.wav", rig.base);
    let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "found");
    let results = rig.app.offer(
        caller(ALICE),
        vec![track],
        MatchMode::Exact,
        Purpose::Search,
    );
    let Some(Row::Select { action, .. }) = results.rows.first() else {
        panic!("no menu: {:?}", results.rows);
    };
    let card = rig
        .app
        .component(caller(ALICE), action, &["0".to_owned()])
        .await;
    let Some(Row::Buttons(buttons)) = card.rows.first() else {
        panic!("no actions: {:?} {}", card.rows, card.body);
    };
    let labels: Vec<&str> = buttons.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, ["Play", "Next", "Save"]);
    // Picking alone queues nothing.
    assert!(!rig.say(ALICE, "queue").await.body.contains("found"));

    let press = |user: u64, index: usize| {
        let action = buttons[index].action.clone();
        let app = &rig.app;
        async move { app.component(caller(user), &action, &[]).await }
    };
    refused(&press(BOB, 0).await, "who searched");
    let next = press(ALICE, 1).await;
    assert_eq!(next.tone, Tone::Success, "{}", next.body);
    let queue = rig.say(ALICE, "queue").await.body;
    assert!(
        queue.find("found").unwrap() < queue.find("two").unwrap(),
        "{queue}"
    );

    let save = press(ALICE, 2).await;
    let Some(Row::Select {
        action, choices, ..
    }) = save.rows.first()
    else {
        panic!("no playlists: {:?} {}", save.rows, save.body);
    };
    let saved = rig
        .app
        .component(caller(ALICE), action, &[choices[0].value.clone()])
        .await;
    assert_eq!(saved.tone, Tone::Success, "{}", saved.body);
    assert!(
        rig.say(ALICE, "playlist info mix")
            .await
            .body
            .contains("found")
    );
}

/// A refused pick leaves the menu as it was; one that worked uses it up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_menu_is_used_up_by_the_pick_that_works() {
    let rig = Rig::new().await;
    let url = format!("{}/found.wav", rig.base);
    let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "found");
    let menu = rig
        .app
        .offer(caller(ALICE), vec![track], MatchMode::Exact, Purpose::Play);
    let Some(Row::Select { action, .. }) = menu.rows.first() else {
        panic!("no menu: {:?}", menu.rows);
    };
    let picked = ["0".to_owned()];
    let outside = Caller {
        voice_channel: None,
        ..caller(ALICE)
    };
    let no_voice = rig.app.component(outside, action, &picked).await;
    refused(&no_voice, "voice");
    assert!(!no_voice.spent);
    let added = rig.app.component(caller(ALICE), action, &picked).await;
    assert!(added.spent, "{}", added.body);
    refused(
        &rig.app.component(caller(ALICE), action, &picked).await,
        "expired",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unused_menus_and_buttons_expire() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one"]).await;
    // A card without controls has nothing to expire; the queue panel has.
    assert_eq!(rig.say(ALICE, "ping").await.expires_in(), None);
    assert_eq!(
        rig.say(ALICE, "queue").await.expires_in(),
        Some(crate::ui::reply::CONTROL_LIFETIME)
    );
    let card = rig.say(ALICE, "np").await;
    // The panel lives as long as its session.
    assert_eq!(card.expires_in(), None);

    let url = format!("{}/found.wav", rig.base);
    let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "found");
    let menu = rig.app.offer(
        caller(ALICE),
        vec![track],
        MatchMode::Exact,
        Purpose::Search,
    );
    assert_eq!(menu.expires_in(), Some(Duration::from_secs(120)));
    let Some(Row::Select { action, .. }) = menu.rows.first() else {
        panic!("no menu: {:?}", menu.rows);
    };
    let picked = ["0".to_owned()];
    let found = rig.app.component(caller(ALICE), action, &picked).await;
    // Another result can still be picked.
    assert!(!found.spent);
    // The buttons live only as long as the results behind them.
    assert!(found.expires_in().unwrap() <= Duration::from_secs(120));

    // Nobody has to search again for the results to be released.
    rig.app
        .forget_expired(std::time::Instant::now() + Duration::from_secs(121));
    refused(
        &rig.app.component(caller(ALICE), action, &picked).await,
        "expired",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_results_go_with_the_session() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one"]).await;
    let url = format!("{}/found.wav", rig.base);
    let track = TrackInfo::new(ProviderId::Direct, url.clone(), url, "found");
    let menu = rig.app.offer(
        caller(ALICE),
        vec![track],
        MatchMode::Exact,
        Purpose::Search,
    );
    let Some(Row::Select { action, .. }) = menu.rows.first() else {
        panic!("no menu: {:?}", menu.rows);
    };
    // Playback that is still winding down keeps the session a little longer.
    let _busy = rig.app.session(1).await.unwrap();
    rig.say(ALICE, "leave").await;
    refused(
        &rig.app
            .component(caller(ALICE), action, &["0".to_owned()])
            .await,
        "expired",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reload_does_not_switch_on_what_was_never_checked() {
    let path = std::env::temp_dir().join(format!("serenya-reload-{}.yml", std::process::id()));
    let text =
        |extra: &str| format!("bot:\n  bot-token: t\n  owner-id: {OWNER}\n  prefix: s.\n{extra}");
    let off = Config::from_yaml(&text("features:\n  dsp: false\n"), None).unwrap();
    let app = App::new(
        Arc::new(off),
        Some(path.clone()),
        services().await,
        Arc::new(FakePlatform(
            Arc::new(AtomicUsize::new(0)),
            8,
            Arc::default(),
        )),
    );
    let reload = || {
        let command = crate::commands::registry::find("admin reload").unwrap();
        app.dispatch(
            library::admin(OWNER),
            crate::commands::invocation::Invocation::new(command),
        )
    };
    std::fs::write(&path, text("features:\n  dsp: true\n")).unwrap();
    refused(&reload().await, "restart");
    assert!(!app.config().features.dsp);

    std::fs::write(&path, text("features:\n  dsp: false\n  autoplay: false\n")).unwrap();
    refused(&reload().await, "autoplay");
    assert!(app.config().features.autoplay);
    let moved = format!(
        "bot:\n  bot-token: t\n  owner-id: {OWNER}\n  prefix: x.\nfeatures:\n  dsp: false\n"
    );
    std::fs::write(&path, moved).unwrap();
    assert_ne!(reload().await.tone, Tone::Error);
    assert_eq!(app.config().bot.prefix, "x.");
    std::fs::write(&path, text("features:\n  dsp: false\n  lyrics: false\n")).unwrap();
    refused(&reload().await, "lyrics");
    assert!(app.config().features.lyrics);
    std::fs::remove_file(&path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typing_is_completed_from_local_data() {
    let rig = Rig::new().await;
    rig.say(ALICE, "playlist create Night Drive").await;
    rig.say(BOB, "playlist create Night Shift").await;
    let offered = rig
        .app
        .suggest(ALICE, "playlist info", "playlist", "night")
        .await;
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].0, "Night Drive");
    // The value is the stable ID, which the command accepts.
    let info = rig
        .say(ALICE, &format!("playlist info {}", offered[0].1))
        .await;
    assert_ne!(info.tone, Tone::Error, "{}", info.body);

    let words =
        |offered: Vec<(String, String)>| offered.into_iter().map(|(_, v)| v).collect::<Vec<_>>();
    let steer = rig.app.suggest(ALICE, "steer", "position", "n").await;
    assert_eq!(words(steer), ["now", "next"]);
    let number = rig.app.suggest(ALICE, "steer", "position", "3").await;
    assert_eq!(words(number), ["3"]);
    let help = rig.app.suggest(ALICE, "help", "command", "playlist").await;
    assert!(words(help).contains(&"playlist create".to_owned()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_with_no_bot_to_spare_says_so() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one"]).await;
    let mut elsewhere = caller(BOB);
    elsewhere.voice_channel = Some(99);
    for command in ["play", "join"] {
        let mut invocation = crate::commands::invocation::Invocation::new(
            crate::commands::registry::find(command).unwrap(),
        );
        if command == "play" {
            invocation = match crate::commands::invocation::parse_prefix(
                &prefix_words().unwrap(),
                "play something",
                None,
            ) {
                Ok(Some(parsed)) => parsed,
                other => panic!("{other:?}"),
            };
        }
        let reply = rig.app.dispatch(elsewhere, invocation).await;
        refused(&reply, "already in another voice channel");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn added_tracks_get_a_compact_card_with_their_place() {
    let rig = Rig::new().await;
    let line = format!("play {}/one.wav", rig.base);
    let invocation = parse_prefix(&prefix_words().unwrap(), &line, None)
        .unwrap()
        .unwrap();
    let first = rig.app.dispatch(caller(ALICE), invocation).await;
    assert!(first.thumbnail.is_none(), "{first:?}");
    assert_eq!(first.title.as_deref(), Some("Finding the Rhythm"));
    assert_eq!(first.body, "Preparing audio playback...");
    let first = first.then.clone().unwrap().wait().await.unwrap();
    assert_eq!(first.title.as_deref(), Some("A New Melody"));
    let Some(Row::Buttons(buttons)) = first.rows.first() else {
        panic!("a queue button: {first:?}");
    };
    assert_eq!(buttons[0].action, "view:queue");
    let second = rig.say(ALICE, &format!("play {}/two.wav", rig.base)).await;
    assert!(second.rows.is_empty(), "{second:?}");
    assert_eq!(second.title.as_deref(), Some("Another Melody Awaits"));
    assert!(
        second.body.contains("Queue Position: #1"),
        "{}",
        second.body
    );
    assert!(second.body.contains("Estimated Wait"), "{}", second.body);
    let queue = rig.app.component(caller(ALICE), "view:queue", &[]).await;
    assert!(!queue.private && queue.body.contains("two"), "{queue:?}");
}

/// What was opened or done with the panel used to be shown to nobody else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_panel_opens_is_for_everybody() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two", "three"]).await;
    let press = async |who, action: &str| rig.app.component(caller(who), action, &[]).await;
    for action in ["control:queue", "control:songinfo"] {
        let opened = press(BOB, action).await;
        assert!(!opened.private, "{action}: {opened:?}");
    }
    let sleep = ["15".to_owned()];
    let sleep = rig.app.component(caller(ALICE), "advanced:sleep", &sleep);
    assert!(!sleep.await.private);
    let start = ["0".to_owned()];
    let sought = rig.app.component(caller(ALICE), "modal:seek", &start).await;
    assert!(sought.aside.is_some(), "{sought:?}");
    // What only concerns whoever pressed it stays with them.
    for (who, action) in [(BOB, "control:stop"), (ALICE, "control:favorite")] {
        let own = press(who, action).await;
        assert!(own.private && own.aside.is_none(), "{action}: {own:?}");
    }
    let menu = press(ALICE, "control:sleep").await;
    assert!(menu.private, "{menu:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_control_answers_with_more_than_one_word() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    let resumed = rig.say(ALICE, "resume").await;
    assert_eq!(resumed.title.as_deref(), Some("The Melody Returns"));
    assert_eq!(resumed.body, "Playback resumed.");
    // Title and one direct line, nothing else.
    assert!(resumed.footer.is_none() && resumed.thumbnail.is_none());
    let refused = rig.say(ALICE, "resume").await;
    assert_eq!(refused.tone, Tone::Warning);
}

#[test]
fn every_event_has_an_approved_title() {
    for event in crate::ui::events::Event::ALL {
        let title = event.title();
        assert!(!title.is_empty() && !title.contains("event."), "{event:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn being_removed_from_a_server_ends_its_session() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one"]).await;
    let session = rig.app.session(1).await.unwrap();
    rig.app.guild_removed(1).await;
    assert!(session.run(|_, _| ()).await.is_err());
    assert!(!rig.app.sessions.lock().await.contains_key(&1), "kept");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tempo_takes_a_speed_and_goes_back_to_normal_without_one() {
    let rig = Rig::new().await;
    let set = rig.say(ALICE, "filter speed tempo 1.25").await;
    assert!(set.body.contains("tempo 1.25x"), "{}", set.body);
    assert_eq!(rig_settings(&rig, ALICE).await.unwrap(), r#"["tempo=125"]"#);
    for edge in ["0.1", "3.0", "3x", "1,5"] {
        let reply = rig.say(ALICE, &format!("filter speed tempo {edge}")).await;
        assert_eq!(reply.tone, Tone::Success, "{edge}: {}", reply.body);
    }
    for bad in ["0.09", "3.01", "-1", "nan", "inf", "fast"] {
        refused(
            &rig.say(ALICE, &format!("filter speed tempo {bad}")).await,
            "0.1",
        );
    }
    assert_eq!(rig_settings(&rig, ALICE).await.unwrap(), r#"["tempo=150"]"#);
    rig.say(ALICE, "filter speed tempo").await;
    assert_eq!(rig_settings(&rig, ALICE).await, None);
    // A number means nothing to the other effects.
    refused(
        &rig.say(ALICE, "filter speed nightcore 1.5").await,
        "on, off",
    );

    // Replacing another speed effect keeps the number that was asked for.
    rig.say(ALICE, "filter speed nightcore on").await;
    let conflict = rig.say(ALICE, "filter speed tempo 2").await;
    let Some(Row::Buttons(buttons)) = conflict.rows.first() else {
        panic!("a confirmation button: {conflict:?}");
    };
    rig.app
        .component(caller(ALICE), &buttons[0].action, &[])
        .await;
    assert_eq!(rig_settings(&rig, ALICE).await.unwrap(), r#"["tempo=200"]"#);
}

pub(crate) struct Shown(pub(crate) tokio::sync::mpsc::UnboundedSender<Option<Reply>>);

impl crate::app::PanelMessage for Shown {
    fn show(&self, reply: Reply) -> serenity::futures::future::BoxFuture<'_, bool> {
        let sent = self.0.send(Some(reply)).is_ok();
        Box::pin(async move { sent })
    }

    fn repost(
        &self,
        reply: Reply,
    ) -> serenity::futures::future::BoxFuture<'_, Option<Arc<dyn crate::app::PanelMessage>>> {
        // The old message is removed, then the new one carries the card.
        let moved = self.0.send(None).is_ok() && self.0.send(Some(reply)).is_ok();
        let next: Arc<dyn crate::app::PanelMessage> = Arc::new(Self(self.0.clone()));
        Box::pin(async move { moved.then_some(next) })
    }

    fn remove(&self) -> serenity::futures::future::BoxFuture<'_, ()> {
        let _ = self.0.send(None);
        Box::pin(async {})
    }
}

/// The next thing the panel's channel saw; `None` is a removed message.
async fn drawn(from: &mut tokio::sync::mpsc::UnboundedReceiver<Option<Reply>>) -> Option<Reply> {
    tokio::time::timeout(Duration::from_secs(10), from.recv())
        .await
        .expect("a redraw")
        .expect("the panel is kept")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_panel_follows_changes_made_elsewhere() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    let (sender, mut first) = tokio::sync::mpsc::unbounded_channel();
    rig.app
        .keep_panel(caller(ALICE), Arc::new(Shown(sender)), None)
        .await;
    rig.say(ALICE, "loop track").await;
    let card = drawn(&mut first).await.unwrap();
    assert!(card.embed && card.panel);
    assert!(
        card.fields.iter().any(|(n, v)| n == "Loop" && v != "Off"),
        "{:?}",
        card.fields
    );

    // A new track takes the panel to the bottom of the channel.
    // The loop keeps the short test file playing while the panel waits.
    rig.say(ALICE, "skip").await;
    loop {
        if drawn(&mut first).await.is_none() {
            break;
        }
    }
    assert_eq!(
        drawn(&mut first).await.unwrap().title.as_deref(),
        Some("two")
    );

    // A second panel takes over; the first is removed.
    let (sender, mut second) = tokio::sync::mpsc::unbounded_channel();
    rig.app
        .keep_panel(caller(ALICE), Arc::new(Shown(sender)), None)
        .await;
    while drawn(&mut first).await.is_some() {}
    rig.say(ALICE, "leave").await;
    // The looping file keeps redrawing and moving the panel, so a card drawn
    // before the leave may still be on its way.
    loop {
        if drawn(&mut second).await.is_some_and(|c| c.rows.is_empty()) {
            break;
        }
    }
}

/// The names of the buttons of a panel and of what its menu has.
fn offered(card: &Reply) -> (Vec<&str>, Vec<&str>) {
    let (mut buttons, mut menu) = (Vec::new(), Vec::new());
    for row in &card.rows {
        match row {
            Row::Buttons(row) => buttons.extend(row.iter().map(|b| {
                let name = b.action.strip_prefix("control:");
                name.expect("a control")
            })),
            Row::Select { choices, .. } | Row::Toggles { choices, .. } => {
                menu.extend(choices.iter().map(|c| c.value.as_str()));
            }
        }
    }
    (buttons, menu)
}

async fn compact_panel(rig: &Rig, compact: bool) {
    let form = if compact { "compact" } else { "detailed" };
    let options = [("panel", form)];
    let reply = library::slash(rig, library::admin(ALICE), "settings guild", &options).await;
    let shown = reply.fields.iter().find(|(name, _)| name == "Player panel");
    assert_eq!(shown.map(|(_, value)| value.as_str()), Some(form));
}

/// One message cannot have both forms, so the panel is sent anew.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_can_choose_a_compact_panel_that_still_does_everything() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    let detailed = rig.say(ALICE, "np").await;
    let (every_button, mut every) = offered(&detailed);
    every.extend(every_button);
    let (sender, mut panel) = tokio::sync::mpsc::unbounded_channel();
    rig.app
        .keep_panel(caller(ALICE), Arc::new(Shown(sender)), detailed.drawn)
        .await;
    compact_panel(&rig, true).await;
    while drawn(&mut panel).await.is_some() {}
    let card = drawn(&mut panel).await.unwrap();
    assert!(card.panel && !card.embed, "{card:?}");

    let (buttons, menu) = offered(&card);
    assert_eq!(buttons, ["previous", "resume", "skip", "stop", "queue"]);
    for name in &every {
        assert!(buttons.contains(name) || menu.contains(name), "{name}");
    }
    for told in [
        "0:00 / ",
        "Voice: <#100> · Volume: 100%",
        &format!("Requested by: <@{ALICE}> · Quality: "),
        "Next Track: two",
    ] {
        assert!(card.body.contains(told), "{told} in {}", card.body);
    }
    let label = |card: &Reply, name: &str| {
        let Some(Row::Select { choices, .. }) = card.rows.last() else {
            panic!("a menu");
        };
        let choice = choices.iter().find(|c| c.value == name);
        choice.expect("the entry").label.clone()
    };
    assert_eq!(label(&card, "mute"), "Mute 🟢");
    assert_eq!(label(&card, "loop"), "Loop");
    rig.say(ALICE, "volume 0").await;
    rig.say(ALICE, "loop track").await;
    let silent = rig.say(ALICE, "np").await;
    assert_eq!(label(&silent, "mute"), "Unmute 🔴");
    assert_eq!(label(&silent, "loop"), "Loop 🟢");

    let expired = crate::tr!("body.expired");
    for name in menu.iter().filter(|name| **name != "leave") {
        let reply = rig
            .app
            .component(caller(ALICE), "advanced:player:0", &[(*name).to_owned()])
            .await;
        assert_ne!(reply.body, expired, "{name}");
    }

    compact_panel(&rig, false).await;
    loop {
        if drawn(&mut panel).await.is_some_and(|card| card.embed) {
            break;
        }
    }
}

/// The panel is in the language of whose song plays, and in their form.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everyone_chooses_the_form_of_the_panel_for_their_songs() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    let choose = async |user, form: &str| {
        let line = [("panel", form)];
        library::slash(&rig, caller(user), "settings user", &line).await;
        rig.say(ALICE, "np").await.embed
    };
    assert!(choose(BOB, "compact").await);
    let (sender, mut panel) = tokio::sync::mpsc::unbounded_channel();
    let message = Arc::new(Shown(sender));
    let card = rig.app.panel_card(caller(ALICE)).await.unwrap();
    rig.app.keep_panel(caller(ALICE), message, card.drawn).await;
    assert!(!choose(ALICE, "compact").await);
    while drawn(&mut panel).await.is_some() {}
    assert!(!drawn(&mut panel).await.unwrap().embed);
    compact_panel(&rig, true).await;
    assert!(choose(ALICE, "detailed").await);
    assert!(!choose(ALICE, "auto").await);
}

/// A message that Discord takes its time with, until it is told to go on.
struct Held(tokio::sync::watch::Receiver<bool>);

impl Held {
    async fn released(&self) {
        let mut open = self.0.clone();
        open.wait_for(|open| *open).await.expect("the test goes on");
    }
}

impl crate::app::PanelMessage for Held {
    fn show(&self, _: Reply) -> BoxFuture<'_, bool> {
        Box::pin(async {
            self.released().await;
            true
        })
    }

    fn repost(&self, _: Reply) -> BoxFuture<'_, Option<Arc<dyn crate::app::PanelMessage>>> {
        Box::pin(async {
            self.released().await;
            None
        })
    }

    fn remove(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.released())
    }
}

/// Whoever asked for the panel does not wait for a change that is being drawn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_panel_does_not_wait_for_its_first_change() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one"]).await;
    let (old, held) = tokio::sync::watch::channel(false);
    let old_panel = Arc::new(Held(held));
    rig.app.keep_panel(caller(ALICE), old_panel, None).await;
    let (new, held) = tokio::sync::watch::channel(false);
    let app = rig.app.clone();
    let kept = tokio::spawn(async move {
        let panel = Arc::new(Held(held));
        app.keep_panel(caller(ALICE), panel, None).await;
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    rig.app.panel_changed(1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    old.send_replace(true);
    let kept = tokio::time::timeout(Duration::from_secs(3), kept).await;
    new.send_replace(true);
    kept.expect("it is kept at once").unwrap();
}

/// Nothing happens here but the song playing on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bar_of_the_panel_moves_by_itself() {
    let rig = Rig::new().await;
    rig.beside.realtime.store(true, Ordering::SeqCst);
    rig.say(ALICE, &format!("play {}/beats-long.wav", rig.base))
        .await;
    for _ in 0..200 {
        if rig.app.playing(1).await.is_some_and(|(_, ready)| ready) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let card = rig.app.panel_card(caller(ALICE)).await.unwrap();
    let (sender, mut panel) = tokio::sync::mpsc::unbounded_channel();
    let message = Arc::new(Shown(sender));
    rig.app.keep_panel(caller(ALICE), message, card.drawn).await;
    // Drawn for other reasons, if at all, it would still be at the start.
    let moved = async {
        loop {
            let card = panel.recv().await.unwrap().unwrap();
            assert!(card.panel, "{card:?}");
            if card.body.contains("0:09 /") || card.body.contains("0:1") {
                break;
            }
        }
    };
    let moved = tokio::time::timeout(Duration::from_secs(20), moved).await;
    moved.expect("the bar moves");
}

/// Regression: sending a panel takes a moment, and the song could change in it.
/// The panel then counted as one of the new song while it showed the old one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_song_that_changes_while_the_panel_is_sent_is_shown() {
    let rig = Rig::new().await;
    // The second is long enough not to end meanwhile.
    rig.queue_paused(ALICE, &["one", "beats-long"]).await;
    let card = rig.app.panel_card(caller(ALICE)).await.unwrap();
    assert_eq!(card.title.as_deref(), Some("one"));
    rig.say(ALICE, "skip").await;
    let playing = tokio::time::timeout(Duration::from_secs(10), async {
        let session = rig.app.session(1).await.unwrap();
        while session.run(|s, _| s.status()).await.unwrap() == Status::Loading {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    playing.await.expect("the next song starts");
    // Only now has Discord answered.
    let (sender, mut panel) = tokio::sync::mpsc::unbounded_channel();
    let message = Arc::new(Shown(sender));
    rig.app.keep_panel(caller(ALICE), message, card.drawn).await;
    let shown = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(card) = drawn(&mut panel).await {
                return card.title;
            }
        }
    });
    let shown = shown.await.expect("the panel stays at the old song");
    assert_eq!(shown.as_deref(), Some("beats-long"));
}

/// Discord keeps what was picked in a menu, and says nothing when it is picked
/// again. After a time that made no sense, or a window that was closed, nobody
/// could ask for the window a second time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_choice_of_the_panel_can_be_made_again() {
    /// The menu of the next panel that has one. A panel that moves is removed
    /// first, and waits without controls between two songs.
    async fn menu(from: &mut tokio::sync::mpsc::UnboundedReceiver<Option<Reply>>) -> String {
        loop {
            let rows = drawn(from).await.map_or_else(Vec::new, |card| card.rows);
            let menu = rows.into_iter().find_map(|row| match row {
                Row::Select { action, .. } => Some(action),
                _ => None,
            });
            if let Some(action) = menu {
                return action;
            }
        }
    }
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    let (sender, mut panel) = tokio::sync::mpsc::unbounded_channel();
    rig.app
        .keep_panel(caller(ALICE), Arc::new(Shown(sender)), None)
        .await;
    rig.say(ALICE, "loop track").await;
    let mut shown = menu(&mut panel).await;
    let mut seen = std::collections::HashSet::from([shown.clone()]);
    for value in ["seek", "seek", "history", "seek"] {
        // The one that takes its place was drawn while it was still there.
        if value == "history" {
            let (sender, next) = tokio::sync::mpsc::unbounded_channel();
            let next_panel = Arc::new(Shown(sender));
            rig.app.keep_panel(caller(ALICE), next_panel, None).await;
            panel = next;
        }
        let picked = [value.to_owned()];
        let answer = rig.app.component(caller(ALICE), &shown, &picked).await;
        assert_eq!(answer.modal.is_some(), value == "seek", "{answer:?}");
        // A menu of another name is a new one, with nothing picked.
        let another = async {
            loop {
                let next = menu(&mut panel).await;
                if next != shown {
                    return next;
                }
            }
        };
        let next = tokio::time::timeout(Duration::from_secs(5), another).await;
        shown = next.expect("a new menu");
        assert!(seen.insert(shown.clone()), "{shown} was there before");
    }
}

/// Only `play` took the panel along; the answers to all other commands were
/// left below it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_panel_moves_below_the_answers_to_commands() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    // The test files are short, and without a song there is no panel to move.
    rig.say(ALICE, "loop track").await;
    // Each repeat would move it below its announcement.
    let store = &rig.app.services.store;
    let quiet = store.update_guild_settings(1, |s| s.announce = false).await;
    quiet.unwrap();
    let (sender, mut panel) = tokio::sync::mpsc::unbounded_channel();
    let asked = caller(ALICE);
    rig.app
        .keep_panel(asked, Arc::new(Shown(sender)), None)
        .await;

    // Another channel does not concern it; answers in a row move it once.
    rig.app.panel_covered(asked.guild, asked.text_channel + 1);
    rig.app.panel_covered(asked.guild, asked.text_channel);
    rig.app.panel_covered(asked.guild, asked.text_channel);
    // It may have been redrawn in place before.
    let removed = async { while drawn(&mut panel).await.is_some() {} };
    tokio::time::timeout(Duration::from_secs(10), removed)
        .await
        .expect("the panel moves");
    assert!(drawn(&mut panel).await.unwrap().panel);
    let more = tokio::time::timeout(Duration::from_secs(2), async {
        while panel.recv().await.is_some_and(|seen| seen.is_some()) {}
    });
    assert!(more.await.is_err(), "it moved twice");
}

/// The old one was about to move below an answer when `play` posted another. It
/// still moved, and stayed at the bottom with nobody to update it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panel_that_was_replaced_is_not_posted_again() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    // The test files are short, and without a song there is no panel to move.
    rig.say(ALICE, "loop track").await;
    let store = &rig.app.services.store;
    let quiet = store.update_guild_settings(1, |s| s.announce = false).await;
    quiet.unwrap();
    let asked = caller(ALICE);
    let (sender, mut old) = tokio::sync::mpsc::unbounded_channel();
    rig.app
        .keep_panel(asked, Arc::new(Shown(sender)), None)
        .await;
    rig.app.panel_covered(asked.guild, asked.text_channel);
    // It waits for more answers before it moves.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (sender, _new) = tokio::sync::mpsc::unbounded_channel();
    rig.app
        .keep_panel(asked, Arc::new(Shown(sender)), None)
        .await;
    let seen = async {
        while drawn(&mut old).await.is_some() {}
        old.recv().await
    };
    let after = tokio::time::timeout(Duration::from_secs(3), seen).await;
    assert!(!matches!(after, Ok(Some(_))), "it was posted again");
}

/// Neither is part of the session, and nothing else happens while paused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_panel_follows_the_choices_of_the_listener() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    let (sender, mut panel) = tokio::sync::mpsc::unbounded_channel();
    rig.app
        .keep_panel(caller(ALICE), Arc::new(Shown(sender)), None)
        .await;
    for (said, field, value) in [
        ("filter spatial 16d on", "Active Filters", "16d"),
        (
            "filter transition smart-mix on",
            "Active Filters",
            "smart-mix",
        ),
        ("quality max", "Audio Quality", "Max"),
    ] {
        rig.say(ALICE, said).await;
        loop {
            let card = drawn(&mut panel).await.unwrap();
            let fields = &card.fields;
            if fields.iter().any(|(n, v)| n == field && v.contains(value)) {
                break;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_panel_uses_icons_and_the_segment_bar() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one"]).await;
    // A file of unknown length is not reported as a live stream.
    let bare = rig.say(ALICE, "np").await;
    assert!(!bare.body.contains("live"), "{}", bare.body);
    let (at, long) = (Duration::from_secs(42), Duration::from_secs(108));
    let ascii = rig.app.progress(at, Some(long));
    assert_eq!(
        ascii,
        "`[====>-------]`
0:42 / 1:48"
    );

    let owned = serenya_store::UI_EMOJIS
        .iter()
        .map(|name| ((*name).to_owned(), format!("<:{name}:5>")))
        .collect();
    rig.app.services.provide_emojis(7, owned);
    let card = rig.say(ALICE, "np").await;
    let mut icons = Vec::new();
    for row in &card.rows {
        match row {
            Row::Buttons(buttons) => icons.extend(buttons.iter().map(|b| b.emoji.clone())),
            Row::Select { choices, .. } | Row::Toggles { choices, .. } => {
                assert_eq!(choices.len(), 7);
                assert!(choices.iter().all(|c| c.emoji.is_some()));
            }
        }
    }
    assert_eq!(icons.len(), 20);
    assert!(icons.iter().all(Option::is_some), "{icons:?}");
    for (seconds, first, last) in [
        (0, "<:bar_cursor:5>", "<:bar_end_empty:5>"),
        (54, "<:bar_start_full:5>", "<:bar_end_empty:5>"),
        (108, "<:bar_start_full:5>", "<:bar_cursor:5>"),
    ] {
        let bar = rig.app.progress(Duration::from_secs(seconds), Some(long));
        let line = bar.lines().next().unwrap();
        assert_eq!(line.matches("<:bar_").count(), 12, "{line}");
        assert!(line.starts_with(first) && line.ends_with(last), "{line}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_queue_panel_manages_the_chosen_entry() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two", "three"]).await;
    let queue = rig.say(ALICE, "queue").await;
    assert!(queue.body.contains("Up Next"), "{}", queue.body);
    let pick = queue
        .rows
        .iter()
        .find_map(|row| match row {
            Row::Select {
                action, choices, ..
            } if action.ends_with(":pick") => Some((action.clone(), choices.clone())),
            _ => None,
        })
        .unwrap();
    let three = pick.1[1].value.clone();
    let chosen = rig
        .app
        .component(caller(ALICE), &pick.0, std::slice::from_ref(&three))
        .await;
    assert!(chosen.in_place);
    let remove = format!("q:all:1:{three}:remove");
    let after = rig.app.component(caller(ALICE), &remove, &[]).await;
    assert!(!after.body.contains("three"), "{}", after.body);
    // The same press again names a track that is gone, not the next one.
    let again = rig.app.component(caller(ALICE), &remove, &[]).await;
    assert!(again.body.contains("no longer"), "{}", again.body);
    assert!(rig.say(ALICE, "queue").await.body.contains("two"));

    let ask = rig
        .app
        .component(caller(ALICE), "q:all:1:0:clear", &[])
        .await;
    assert!(ask.body.contains("Remove all 1"), "{}", ask.body);
    let cleared = rig
        .app
        .component(caller(ALICE), &button(&ask, ":confirm").action, &[])
        .await;
    assert!(cleared.body.contains("No melodies"), "{}", cleared.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_to_ask_for_the_bot_gets_it() {
    // Regression: both saw a bot in no channel, and the second command took it
    // out of the channel the first had brought it to.
    let rig = Rig::new().await;
    let text = format!("play {}/one.wav", rig.base);
    let elsewhere = parse_prefix(&prefix_words().unwrap(), &text, None);
    let next_door = Caller {
        voice_channel: Some(ROOM + 1),
        ..caller(BOB)
    };
    let (alice, bob) = tokio::join!(
        rig.say(ALICE, &text),
        rig.app.dispatch(next_door, elsewhere.unwrap().unwrap())
    );
    assert_eq!(rig.joins.load(Ordering::SeqCst), 1);
    // Either may be first; the bot stays with that one.
    let session = rig.app.session(1).await.unwrap();
    let channel = session.run(|s, _| s.channel).await.unwrap();
    let late = if channel == Some(ROOM) { bob } else { alice };
    refused(&late, "voice channel");
}

/// The button of `reply` whose action ends with `verb`.
fn button(reply: &Reply, verb: &str) -> Button {
    let mut buttons = reply.rows.iter().flat_map(|row| match row {
        Row::Buttons(buttons) => buttons.clone(),
        _ => Vec::new(),
    });
    buttons.find(|b| b.action.ends_with(verb)).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_choice_does_not_outlive_the_page_that_shows_it() {
    let rig = Rig::new().await;
    // More than two pages, as the fake voice plays on however little it has.
    let names: Vec<String> = (0..25).map(|n| format!("long-{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    rig.queue_paused(ALICE, &names).await;
    let queue = rig.say(ALICE, "queue").await;
    let first = queue.rows.iter().find_map(|row| match row {
        Row::Select {
            action, choices, ..
        } if action.ends_with(":pick") => Some((action.clone(), choices[0].value.clone())),
        _ => None,
    });
    let (pick, first) = first.unwrap();
    let chosen = rig.app.component(caller(ALICE), &pick, &[first]).await;
    assert!(!button(&chosen, ":remove").disabled);
    let next = button(&chosen, ":next").action;
    let second = rig.app.component(caller(ALICE), &next, &[]).await;
    let shown = button(&second, ":refresh").action;
    assert!(shown.contains(":2:"), "not the second page: {shown}");
    for verb in [":jump", ":steer", ":move", ":remove"] {
        assert!(button(&second, verb).disabled, "{verb} acts on page 1");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clearing_spares_tracks_added_after_the_question() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["long-one", "long-two"]).await;
    let queue = rig.say(ALICE, "queue").await;
    let clear = button(&queue, ":clear").action;
    let ask = rig.app.component(caller(ALICE), &clear, &[]).await;
    assert!(ask.body.contains("Remove all 1"), "{}", ask.body);
    rig.say(ALICE, &format!("play {}/late.wav", rig.base)).await;
    let confirm = button(&ask, ":confirm").action;
    let stale = rig.app.component(caller(ALICE), &confirm, &[]).await;
    refused(&stale, "queue changed");
    let queue = rig.say(ALICE, "queue").await;
    assert!(queue.body.contains("late") && queue.body.contains("two"));

    // Asked again, with the tracks in view, it clears them.
    let ask = rig.app.component(caller(ALICE), &clear, &[]).await;
    let confirm = button(&ask, ":confirm").action;
    let cleared = rig.app.component(caller(ALICE), &confirm, &[]).await;
    assert!(cleared.body.contains("No melodies"), "{}", cleared.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gateway_reconnect_keeps_the_session_and_joins_again() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    // The test files are shorter than the wait for Discord, and the fake
    // voice plays on while paused.
    assert_eq!(rig.say(ALICE, "loop queue").await.tone, Tone::Success);
    let joined = rig.joins.load(Ordering::SeqCst);

    rig.app.gateway_lost().await;
    // Discord reporting us out of voice meanwhile is not a removal.
    rig.app.bot_voice(1, None).await;
    rig.app.restore_voice().await;

    assert_eq!(rig.joins.load(Ordering::SeqCst), joined + 1);
    let queue = rig.say(ALICE, "queue").await;
    for name in ["one", "two"] {
        assert!(queue.body.contains(name), "{}", queue.body);
    }
    // Nothing is left to restore, so a later ready event does nothing.
    rig.app.restore_voice().await;
    assert_eq!(rig.joins.load(Ordering::SeqCst), joined + 1);
    // And the guard is gone: a real removal ends the session again.
    rig.app.bot_voice(1, None).await;
    refused(&rig.say(ALICE, "skip").await, "no track currently playing");
}

/// The bot once posted a notice and waited for somebody to type `reconnect`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_voice_connection_is_joined_again_without_being_asked() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    assert_eq!(rig.say(ALICE, "loop queue").await.tone, Tone::Success);
    let joined = rig.joins.load(Ordering::SeqCst);

    // The connection says twice that it is gone; that is one repair.
    tokio::join!(rig.app.voice_lost(1), rig.app.voice_lost(1));
    assert_eq!(rig.joins.load(Ordering::SeqCst), joined + 1);
    let queue = rig.say(ALICE, "queue").await;
    for name in ["one", "two"] {
        assert!(queue.body.contains(name), "{}", queue.body);
    }
    let again = rig.say(ALICE, "join").await;
    assert!(again.body.contains("Already"), "{}", again.body);
}

/// Whoever drags the bot out of a channel ends the call there, and Discord sends
/// it to another voice server by itself. The bot left the channel it had just
/// come to all the same, and joined it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_discord_replaces_is_not_joined_again() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    assert_eq!(rig.say(ALICE, "loop queue").await.tone, Tone::Success);
    let joined = rig.joins.load(Ordering::SeqCst);

    assert!(rig.app.note_voice_lost(1).await);
    rig.app.voice_restored(1).await;
    rig.app.repair_voice(1).await;
    assert_eq!(rig.joins.load(Ordering::SeqCst), joined);

    // The next loss is one again.
    rig.app.voice_lost(1).await;
    assert_eq!(rig.joins.load(Ordering::SeqCst), joined + 1);
}

/// Discord gave the bot a new gateway session, and its voice was gone. The bot
/// stayed silent, or took the late news of that for a removal and dropped the
/// queue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_gateway_session_does_not_cost_the_music() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    assert_eq!(rig.say(ALICE, "loop queue").await.tone, Tone::Success);
    let joined = rig.joins.load(Ordering::SeqCst);
    let kept = async |what: &str| {
        let queue = rig.say(ALICE, "queue").await;
        assert!(queue.body.contains("two"), "{what}: {}", queue.body);
    };

    rig.app.renew_voice().await;
    let joins = || rig.joins.load(Ordering::SeqCst) - joined;
    assert_eq!(joins(), 0, "the session is the same");

    // Discord ends the voice of the old session whenever it likes. The bot does
    // not wait for that.
    rig.app.new_gateway_session();
    rig.app.renew_voice().await;
    assert_eq!(joins(), 1);
    kept("renewed").await;
    rig.app.renew_voice().await;
    assert_eq!(joins(), 1, "it belongs to the new session now");

    // It once ended before the bot had got round to it.
    rig.app.new_gateway_session();
    rig.app.bot_voice(1, None).await;
    assert_eq!(joins(), 2);
    kept("ended by Discord").await;

    // A person who removes the bot right after is taken at their word.
    rig.app.bot_voice(1, None).await;
    assert_eq!(joins(), 2);
    refused(&rig.say(ALICE, "skip").await, "no track currently playing");
}

/// After a longer outage the bot had used up its attempts, and stayed silent in
/// its channel although everything worked again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_given_up_during_an_outage_is_joined_when_the_gateway_is_back() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    assert_eq!(rig.say(ALICE, "loop queue").await.tone, Tone::Success);
    let joined = rig.joins.load(Ordering::SeqCst);
    let session = rig.app.session(1).await.unwrap();
    let given_up = session.run(|s, _| {
        s.on_voice_lost();
        (0..9).any(|_| s.next_repair(std::time::Instant::now()).is_none())
    });
    assert!(given_up.await.unwrap());
    rig.app.renew_voice().await;
    assert_eq!(rig.joins.load(Ordering::SeqCst), joined + 1);
    let queue = rig.say(ALICE, "queue").await;
    assert!(queue.body.contains("two"), "{}", queue.body);
}

/// `join` once answered that the bot is there already, though it was not heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commands_mend_a_voice_connection_that_is_gone() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    assert_eq!(rig.say(ALICE, "loop queue").await.tone, Tone::Success);
    for line in ["join", "play one"] {
        let session = rig.app.session(1).await.unwrap();
        session.run(|s, _| s.on_voice_lost()).await.unwrap();
        let joined = rig.joins.load(Ordering::SeqCst);
        let line = line.replace("one", &format!("{}/one.wav", rig.base));
        let reply = rig.say(ALICE, &line).await;
        assert_ne!(reply.tone, Tone::Error, "{line}: {}", reply.body);
        assert!(!reply.body.contains("Already"), "{line}: {}", reply.body);
        assert_eq!(rig.joins.load(Ordering::SeqCst), joined + 1, "{line}");
        let queue = rig.say(ALICE, "queue").await;
        assert!(queue.body.contains("two"), "{}", queue.body);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_to_what_is_no_voice_channel_moves_nothing() {
    let rig = Rig::new().await;
    rig.say(ALICE, "join").await;
    let joined = rig.joins.load(Ordering::SeqCst);
    for user in [ALICE, OWNER] {
        for line in ["join <#96>", "j https://discord.com/channels/1/96"] {
            let reply = rig.say(user, line).await;
            assert_ne!(reply.tone, Tone::Success, "{line}");
        }
    }
    assert_eq!(rig.joins.load(Ordering::SeqCst), joined);
    let session = rig.app.session(1).await.unwrap();
    assert_eq!(session.run(|s, _| s.channel).await.unwrap(), Some(ROOM));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_in_no_channel_does_not_stay() {
    let rig = Rig::new().await;
    assert_ne!(rig.say(ALICE, "join <#98>").await.tone, Tone::Success);
    assert!(rig.app.session(1).await.is_none());

    rig.say(ALICE, "join").await;
    let session = rig.app.session(1).await.unwrap();
    // As when the room stays empty: the session leaves, then Discord says so.
    session
        .run(|state, _| state.on_disconnected(crate::session::state::Departure::Left))
        .await
        .unwrap();
    // Not while somebody is at work on it: a command may be about to join.
    rig.app.bot_voice(1, None).await;
    assert!(rig.app.session(1).await.is_some());
    drop(session);
    rig.app.bot_voice(1, None).await;
    assert!(rig.app.session(1).await.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_requested_song_is_listed_once_on_the_request_webhook() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let webhook = format!("http://{}/hook", listener.local_addr().unwrap());
    resonare::net::ensure_crypto_provider();
    let log = crate::logging::requests::RequestLog::new(webhook, reqwest::Client::new());

    let mut rig = Rig::new().await;
    let app = Arc::into_inner(rig.app).unwrap();
    rig.app = Arc::new(app.with_requests(Some(log)));
    rig.queue_paused(ALICE, &["one"]).await;

    let (mut socket, _) = listener.accept().await.unwrap();
    let mut received = String::new();
    let mut chunk = [0_u8; 4096];
    while !received.contains("allowed_mentions") || !received.ends_with('}') {
        let read = socket.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0, "{received}");
        received.push_str(&String::from_utf8_lossy(&chunk[..read]));
    }
    socket
        .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let line = format!("<@{ALICE}> {}/one.wav", rig.base);
    assert_eq!(received.matches(&line).count(), 1, "{received}");
}

/// The history said "Page 1/10" and had nothing to press.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_history_is_browsed_and_played_from() {
    let rig = Rig::new().await;
    let store = &rig.app.services.store;
    let add = async |n: usize| {
        let url = format!("{}/one.wav", rig.base);
        let title = format!("song {n}");
        let track = resonare::TrackInfo::new(resonare::ProviderId::Direct, &url, &url, title);
        let entry = serenya_store::Entry::from_track(&track, resonare::MatchMode::default());
        store.add_history(ALICE, entry).await.unwrap();
    };
    for n in 1..=25 {
        add(n).await;
    }
    let shown = rig.say(ALICE, "history show").await;
    let pressed = |reply: &Reply, at: usize| {
        let Some(Row::Buttons(buttons)) = reply.rows.first() else {
            panic!("no buttons: {reply:?}");
        };
        (buttons[at].action.clone(), buttons[at].disabled)
    };
    assert!(shown.body.contains("song 25"), "{}", shown.body);
    assert!(pressed(&shown, 1).1 && !pressed(&shown, 3).1);

    let press = async |id: String| rig.app.component(caller(ALICE), &id, &[]).await;
    let second = press(pressed(&shown, 3).0).await;
    assert!(second.in_place && second.private);
    assert!(second.body.contains("song 15"), "{}", second.body);
    assert_eq!(second.title, shown.title);
    // In a direct message no server closes a channel to it.
    let guild = caller(ALICE).guild;
    let only = async |channels: Vec<u64>| {
        let change = move |settings: &mut serenya_store::GuildSettings| {
            settings.allowed_text_channels = channels;
        };
        store.update_guild_settings(guild, change).await.unwrap();
    };
    only(vec![1]).await;
    let direct = press("dm:next:2:history".into()).await;
    assert_eq!((&direct.body, &direct.title), (&second.body, &second.title));
    let refused = press(pressed(&shown, 3).0).await;
    assert_ne!(refused.body, second.body);
    only(Vec::new()).await;
    let last = press(pressed(&second, 4).0).await;
    assert!(last.body.contains("song 5"), "{}", last.body);
    assert!(pressed(&last, 3).1, "nothing after the last page");
    // A list that has become shorter ends where it ends.
    let beyond = press("turn:next:9:history".into()).await;
    assert_eq!(beyond.body, last.body);

    // Someone listened on before a song was chosen.
    let Some(Row::Select {
        action, choices, ..
    }) = second.rows.get(1)
    else {
        panic!("no menu: {second:?}");
    };
    assert!(choices[0].label.contains("song 15"), "{}", choices[0].label);
    add(26).await;
    let value = choices[0].value.clone();
    let queued = rig.app.component(caller(ALICE), action, &[value]).await;
    assert_eq!(queued.tone, Tone::Success, "{}", queued.body);
    let gone = rig
        .app
        .component(caller(ALICE), action, &["999999".into()])
        .await;
    assert_eq!(gone.tone, Tone::Warning);
}
