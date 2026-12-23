//! Offering the public bots of an operator.

use super::*;
use crate::ui::reply::ButtonStyle;

const LISTED: &str = "  public-instances:
    - name: Here
      invite-url: https://discord.com/oauth2/authorize?client_id=7
    - name: Elsewhere
      invite-url: https://discord.com/oauth2/authorize?client_id=8
";

/// Where /about leads besides.
const ABOUT: [&str; 3] = ["👤 Herzchens", "📦 Source code", "📊 Benchmarks"];

/// The labels of the link buttons of a reply.
fn offered(reply: &Reply) -> Vec<&str> {
    let buttons = reply.rows.iter().flat_map(|row| match row {
        Row::Buttons(buttons) => buttons.as_slice(),
        Row::Select { .. } | Row::Toggles { .. } => &[],
    });
    buttons
        .filter(|b| b.style == ButtonStyle::Link)
        .map(|b| b.label.as_str())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_listed_bots_can_be_invited_from_invite_about_and_help() {
    let rig = Rig::configured(services().await, LISTED).await;
    for command in ["invite", "about", "help"] {
        let reply = rig.say(ALICE, command).await;
        let own: &[&str] = if command == "about" { &ABOUT } else { &[] };
        let expected = [own, &["Here", "Elsewhere"]].concat();
        assert_eq!(offered(&reply), expected, "{command}");
        assert_eq!(reply.expires_in(), None, "{command}: links keep working");
    }
    assert!(offered(&rig.say(ALICE, "help play").await).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_invite_link_is_shown_as_before() {
    let link = "https://example.com/add";
    let rig = Rig::configured(services().await, &format!("  invite-url: {link}\n")).await;
    let reply = rig.say(ALICE, "invite").await;
    assert_eq!(reply.body, format!("<{link}>"));
    for command in ["invite", "help"] {
        assert!(offered(&rig.say(ALICE, command).await).is_empty());
    }
    assert_eq!(offered(&rig.say(ALICE, "about").await), ABOUT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_finds_the_bot_taken_is_offered_one_that_is_not_here_yet() {
    for (config, expected) in [(LISTED, vec!["Elsewhere"]), ("", vec![])] {
        let rig = Rig::configured(services().await, config).await;
        rig.queue_paused(ALICE, &["one"]).await;
        // 99: every bot is taken. 101: the only bot is with somebody else.
        for channel in [99, 101] {
            for line in ["play something", "join"] {
                let invocation = parse_prefix(&prefix_words().unwrap(), line, None);
                let caller = Caller {
                    voice_channel: Some(channel),
                    ..caller(BOB)
                };
                let reply = rig.app.dispatch(caller, invocation.unwrap().unwrap()).await;
                assert_eq!(
                    offered(&reply),
                    expected,
                    "{line} from {channel}: {reply:?}"
                );
                assert_eq!(reply.body.contains("another bot"), !expected.is_empty());
            }
        }
        // Being in the wrong channel for a control is no lack of bots.
        let mut away = caller(BOB);
        away.voice_channel = Some(101);
        let skip = parse_prefix(&prefix_words().unwrap(), "skip", None);
        let reply = rig.app.dispatch(away, skip.unwrap().unwrap()).await;
        assert!(offered(&reply).is_empty(), "{reply:?}");
    }
}
