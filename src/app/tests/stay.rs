//! 24/7 channels outlive the process.

use super::library::admin;
use super::*;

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
        let settings = rig.app.services.store.guild_settings(1).await;
        settings.unwrap().stay_247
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
