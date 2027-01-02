//! 24/7 channels outlive the process.

use serenya_testkit::audio::{ICY_INTERVAL, Reply as Answer, Server, fixture, with_title};

use super::library::admin;
use super::*;
use crate::session::state::SessionState;

/// The bot as it is after a restart: the same database and nothing else.
async fn restarted(rig: &Rig) -> Rig {
    rig.app.shutdown().await;
    let new = Rig::with(rig.app.services.clone()).await;
    new.app.return_to_stays().await;
    new
}

async fn channel(rig: &Rig) -> Option<u64> {
    let session = rig.app.session(1).await?;
    session.run(|s, _| s.channel).await.unwrap()
}

async fn act(rig: &Rig, who: Caller, text: &str) -> Reply {
    let invocation = parse_prefix(&prefix_words().unwrap(), text, None)
        .unwrap()
        .unwrap();
    rig.app.dispatch(who, invocation).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_247_channel_is_joined_again_after_a_restart() {
    let rig = Rig::new().await;
    act(&rig, admin(ALICE), "join").await;
    act(&rig, admin(ALICE), "247 on").await;

    let rig = restarted(&rig).await;
    assert_eq!(channel(&rig).await, Some(ROOM));
    assert_eq!(rig.joins.load(Ordering::SeqCst), 1);
    // Another complete gateway start finds it in place.
    rig.app.return_to_stays().await;
    assert_eq!(rig.joins.load(Ordering::SeqCst), 1);

    // It follows a move, also one by an administrator.
    rig.app.bot_voice(1, Some(300)).await;
    let rig = restarted(&rig).await;
    assert_eq!(channel(&rig).await, Some(300));

    // Sent away, it stays away.
    act(&rig, admin(ALICE), "leave").await;
    let rig = restarted(&rig).await;
    assert_eq!(channel(&rig).await, None);
}

/// Regression: a session in 24/7 mode does not end, and went on posting where
/// it had been started, also after the bot was taken to another room.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_plays_is_announced_where_it_was_asked_for() {
    let rig = Rig::new().await;
    act(&rig, admin(ALICE), "join").await;
    act(&rig, admin(ALICE), "247 on").await;
    rig.app.bot_voice(1, Some(300)).await;
    let there = Caller {
        text_channel: 300,
        voice_channel: Some(300),
        ..caller(ALICE)
    };
    act(&rig, there, &format!("play {}/one.wav", rig.base)).await;
    let announced = async || {
        for _ in 0..200 {
            let said = rig.beside.said.lock().unwrap().clone();
            if let Some((channel, _)) = said.iter().find(|(_, text)| text.contains("one")) {
                return *channel;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("nothing was announced");
    };
    assert_eq!(announced().await, 300);
    // Also after a restart.
    let stays = rig.app.services.store.stays(7).await.unwrap();
    assert_eq!((stays[0].channel, stays[0].text_channel), (300, 300));
}

/// What plays in server 1, once something does.
async fn on_now(rig: &Rig) -> Option<(String, bool)> {
    let session = rig.app.session(1).await?;
    for _ in 0..200 {
        let playing = |s: &mut SessionState, _| {
            let track = &s
                .queue
                .current()
                .filter(|_| s.status() == Status::Playing)?
                .track;
            Some((track.url.clone(), track.live))
        };
        if let Some(found) = session.run(playing).await.unwrap() {
            return Some(found);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    None
}

async fn station() -> Server {
    Server::start(|_| {
        let mut answer = Answer::ok(with_title(&fixture("tone.mp3"), "Song"));
        answer.headers = vec![
            ("icy-name".into(), "Some Radio".into()),
            ("icy-metaint".into(), ICY_INTERVAL.to_string()),
        ];
        answer.endless = true;
        answer
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_plays_again_after_a_restart() {
    let server = station().await;
    let link = format!("{}/stream", server.base);
    let rig = Rig::new().await;
    act(&rig, admin(ALICE), "join").await;
    act(&rig, admin(ALICE), &format!("play {link}")).await;
    assert_eq!(on_now(&rig).await, Some((link.clone(), true)));
    // The mode may come after the station.
    act(&rig, admin(ALICE), "247 on").await;

    // Twice, with nobody doing anything.
    let rig = restarted(&rig).await;
    assert_eq!(on_now(&rig).await, Some((link.clone(), true)));
    let rig = restarted(&rig).await;
    assert_eq!(on_now(&rig).await, Some((link, true)));

    act(&rig, admin(ALICE), "stop").await;
    let rig = restarted(&rig).await;
    assert_eq!(channel(&rig).await, Some(ROOM));
    let session = rig.app.session(1).await.unwrap();
    assert!(session.run(|s, _| s.queue.is_empty()).await.unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_volume_is_the_same_after_a_restart() {
    let volume = async |rig: &Rig| act(rig, admin(ALICE), "volume").await.body;
    let rig = Rig::new().await;
    act(&rig, admin(ALICE), "join").await;
    act(&rig, admin(ALICE), "volume 40").await;
    // The mode may come after the volume.
    act(&rig, admin(ALICE), "247 on").await;
    let rig = restarted(&rig).await;
    assert!(volume(&rig).await.contains("40%"));
    act(&rig, admin(ALICE), "volume 250").await;
    let rig = restarted(&rig).await;
    assert!(volume(&rig).await.contains("250%"));

    // Whoever calls the bot next does not get what others had set.
    act(&rig, admin(ALICE), "leave").await;
    act(&rig, admin(ALICE), "join").await;
    assert!(volume(&rig).await.contains("100%"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_247_brings_the_bot_back() {
    let rig = Rig::new().await;
    act(&rig, admin(ALICE), "247 on").await;
    act(&rig, admin(ALICE), "join").await;
    act(&rig, admin(ALICE), "247 off").await;
    let rig = restarted(&rig).await;
    assert_eq!(channel(&rig).await, None);
    assert_eq!(rig.joins.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mode_alone_switches_247_over() {
    let rig = Rig::new().await;
    let stays = async || {
        let status = act(&rig, admin(ALICE), "247 status").await;
        assert!(status.body.contains("on.") || status.body.contains("off."));
        status.body.contains("on.")
    };
    act(&rig, admin(ALICE), "247").await;
    assert!(stays().await);
    act(&rig, admin(ALICE), "247 status").await;
    assert!(stays().await);
    refused(&rig.say(BOB, "247").await, "admin");
    act(&rig, admin(ALICE), "247").await;
    assert!(!stays().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_channel_that_cannot_be_joined_leaves_no_session_behind() {
    let rig = Rig::new().await;
    act(&rig, admin(ALICE), "join").await;
    act(&rig, admin(ALICE), "247 on").await;
    rig.app.bot_voice(1, Some(98)).await;
    let rig = restarted(&rig).await;
    assert!(rig.app.session(1).await.is_none());
}

/// It was tried once, and the channel stayed empty until the next start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_247_channel_that_did_not_answer_is_joined_later() {
    let soon = || std::iter::repeat_n(Duration::from_millis(5), 8);
    let rig = Rig::new().await;
    act(&rig, admin(ALICE), "join").await;
    act(&rig, admin(ALICE), "247 on").await;
    rig.app.bot_voice(1, Some(95)).await;
    rig.app.shutdown().await;

    let rig = Rig::with(rig.app.services.clone()).await;
    let missing = rig.app.return_to_stays().await;
    assert_eq!(missing, Some([1].into()));
    assert_eq!(channel(&rig).await, None);
    rig.app.return_later(missing, soon()).await;
    assert_eq!(channel(&rig).await, Some(95));
    assert_eq!(rig.joins.load(Ordering::SeqCst), 3);

    // Whoever switches 24/7 off meanwhile does not get it back.
    rig.app.shutdown().await;
    let rig = Rig::with(rig.app.services.clone()).await;
    let missing = rig.app.return_to_stays().await;
    act(&rig, admin(ALICE), "247 off").await;
    rig.app.return_later(missing, soon()).await;
    assert_eq!(channel(&rig).await, None);
    assert_eq!(rig.joins.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_return_is_over_once_the_bot_is_in_the_channel() {
    let rig = Rig::new().await;
    act(&rig, admin(ALICE), "join").await;
    act(&rig, admin(ALICE), "247 on").await;
    rig.app.shutdown().await;

    // Somebody's `join` has begun, and may still fail.
    let rig = Rig::with(rig.app.services.clone()).await;
    rig.app.open_session_for(1, 1, None).await.ok().unwrap();
    rig.app.return_to_stays().await;
    assert!(channel(&rig).await.is_some());

    // Nobody knows whether there was a channel.
    rig.app.services.store.close().await.unwrap();
    assert_eq!(rig.app.return_to_stays().await, None);
}

#[test]
fn a_channel_is_tried_for_over_an_hour() {
    let waits: Vec<_> = crate::app::return_waits().collect();
    assert_eq!(waits[0], Duration::from_secs(10));
    assert_eq!(waits.last(), Some(&Duration::from_secs(600)));
    assert!(waits.iter().sum::<Duration>() > Duration::from_secs(3600));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_account_and_server_has_its_own_247() {
    let rig = Rig::new().await;
    let joins = Arc::new(AtomicUsize::new(0));
    let second = rig
        .app
        .sibling(Arc::new(FakePlatform(joins.clone(), 8, Arc::default())));
    let on = async |app: &App, guild: u64, text: &str| {
        let invocation = parse_prefix(&prefix_words().unwrap(), text, None)
            .unwrap()
            .unwrap();
        let who = Caller {
            guild,
            ..admin(ALICE)
        };
        let reply = app.dispatch(who, invocation).await;
        assert!(
            matches!(reply.tone, Tone::Success | Tone::Info),
            "{}",
            reply.body
        );
        reply.body.contains("on.")
    };
    assert!(on(&rig.app, 1, "247").await);
    assert!(!on(&second, 1, "247 status").await);
    assert!(!on(&rig.app, 9, "247 status").await);

    // Its sessions leave when they are done, and it does not come back.
    on(&second, 1, "join").await;
    let session = second.session(1).await.unwrap();
    assert!(!session.run(|state, _| state.stay_247).await.unwrap());
    second.shutdown().await;
    let before = joins.load(Ordering::SeqCst);
    let second = rig
        .app
        .sibling(Arc::new(FakePlatform(joins.clone(), 8, Arc::default())));
    second.return_to_stays().await;
    assert_eq!(joins.load(Ordering::SeqCst), before);

    // Switching one over leaves the other.
    assert!(on(&second, 1, "247").await);
    assert!(!on(&rig.app, 1, "247").await);
    assert!(on(&second, 1, "247 status").await);
    // So does the reset of the settings that they share.
    assert!(on(&rig.app, 1, "247").await);
    on(&second, 1, "settings reset guild").await;
    assert!(!on(&second, 1, "247 status").await);
    assert!(on(&rig.app, 1, "247 status").await);
}

/// A bot that somebody drags away from its 24/7 channel sends another one
/// there, which plays the same station, and may leave when it is done.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_account_takes_the_247_channel_the_bot_was_dragged_from() {
    let server = station().await;
    let link = format!("{}/stream", server.base);
    let rig = Rig::new().await;
    let sibling = |id| {
        let platform = FakePlatform(Arc::default(), id, Arc::default());
        Arc::new(rig.app.sibling(Arc::new(platform)))
    };
    act(&rig, admin(ALICE), "join").await;
    act(&rig, admin(ALICE), &format!("play {link}")).await;
    act(&rig, admin(ALICE), "247 on").await;
    assert_eq!(on_now(&rig).await, Some((link.clone(), true)));
    let stays = async |app: &Arc<App>, id| {
        let noted = app.services.store.stays(id).await.unwrap();
        let noted = noted.first().map(|stay| stay.channel);
        let session = app.session(1).await;
        let around = match session {
            Some(s) => s
                .run(|s, _| s.channel.filter(|_| s.stay_247))
                .await
                .unwrap(),
            None => None,
        };
        assert_eq!(noted, around);
        around
    };

    // Nobody is free: it takes the mode along, as ever.
    rig.app.bot_voice(1, Some(300)).await;
    assert_eq!(stays(&rig.app, 7).await, Some(300));

    // One that cannot enter changes nothing. Channel 98 is closed to all.
    act(&rig, admin(ALICE), "join").await;
    rig.app.bot_voice(1, Some(98)).await;
    let second = sibling(8);
    *rig.beside.spare.lock().unwrap() = Some(Arc::downgrade(&second));
    rig.app.bot_voice(1, Some(300)).await;
    assert_eq!(stays(&rig.app, 7).await, Some(300));
    assert!(second.session(1).await.is_none());
    assert!(!second.services.store.stay_mode(8, 1).await.unwrap());

    rig.app.bot_voice(1, Some(301)).await;
    assert_eq!(stays(&rig.app, 7).await, None);
    assert_eq!(channel(&rig).await, Some(301));
    assert_eq!(stays(&second, 8).await, Some(300));
    let said = rig.beside.said.lock().unwrap().clone();
    assert!(
        said.iter()
            .any(|(_, text)| text.contains("now stays in <#300> 24/7"))
    );

    // Dragged back, it does not start a round of them.
    *rig.beside.spare.lock().unwrap() = Some(Arc::downgrade(&sibling(9)));
    rig.app.bot_voice(1, Some(300)).await;
    assert_eq!(stays(&second, 8).await, Some(300));
}

/// Servers where the bot is out of the channel only once it is leaving all.
pub(super) const PARTY: std::ops::Range<u64> = 701..704;

static LEAVING: std::sync::LazyLock<tokio::sync::Barrier> =
    std::sync::LazyLock::new(|| tokio::sync::Barrier::new(3));

#[derive(Default)]
pub(super) struct LeavesWithTheOthers(FakeVoice);

impl Voice for LeavesWithTheOthers {
    fn play(
        &self,
        input: songbird::input::Input,
        paused: bool,
        bitrate: u32,
    ) -> BoxFuture<'_, Option<Box<dyn crate::player::Playing>>> {
        self.0.play(input, paused, bitrate)
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        self.0.stop()
    }

    fn disconnect(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            LEAVING.wait().await;
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_is_slow_to_leave_does_not_hold_up_the_others() {
    let rig = Rig::new().await;
    for guild in PARTY {
        let who = Caller {
            guild,
            ..admin(ALICE)
        };
        act(&rig, who, "join").await;
        assert!(rig.app.session(guild).await.is_some());
    }
    let stops = tokio::time::timeout(Duration::from_secs(20), rig.app.shutdown());
    stops.await.expect("they leave together");
}
