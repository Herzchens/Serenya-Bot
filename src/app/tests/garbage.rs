//! Commands, options and buttons nobody would think of. Each is answered, with
//! something that Discord takes, and the bot still works afterwards.
//!
//! `GARBAGE` sets how many are tried.

use std::collections::BTreeSet;

use super::unruly::Dice;
use super::*;
use crate::commands::invocation::{Attachment, Invocation, Value};
use crate::commands::registry::{COMMANDS, Kind};
use crate::gateway::broken;
use crate::ui::reply::Row;

const STUCK: Duration = Duration::from_secs(60);

fn junk(dice: &mut Dice, base: &str) -> String {
    const PARTS: &[&str] = &[
        "",
        " ",
        "0",
        "-1",
        "1",
        "2",
        "3",
        "1-3",
        "3-1",
        "2,2,2",
        "1-999999999",
        "0x10",
        "4294967296",
        "18446744073709551616",
        "-9223372036854775808",
        "1e999",
        "NaN",
        "inf",
        "1:99:99",
        ":",
        "::",
        "5m5m",
        "99999999999h",
        "now",
        "next",
        "all",
        "on",
        "status",
        "a",
        "mix",
        "\u{0}",
        "\u{7f}",
        "\u{200b}",
        "\u{202e}abc",
        "\u{1f468}\u{200d}\u{1f469}",
        "\u{301}\u{301}\u{301}",
        "\u{fdfa}",
        "\u{130}",
        "\u{df}",
        "ngã",
        "`",
        "```",
        "**",
        "||",
        "@everyone",
        "<@1>",
        "<@&5>",
        "<#2>",
        "<:x:1>",
        "<",
        ">",
        "](",
        "[a](b)",
        "\\",
        "\"",
        "--",
        "--provider",
        "--select=",
        "--=",
        "'; drop table playlists; --",
        "%s%n",
        "%00",
        "../../etc/passwd",
        "file:///etc/passwd",
        "http://",
        "https://",
        "http://[::1",
        "ftp://a",
        "https://user:pw@example.invalid/",
        "http://127.0.0.1:1/",
        "javascript:alert(1)",
        "https://open.spotify.com/track/",
        "https://youtu.be/",
        "data:audio/wav;base64,AAAA",
        "\r\n",
        "\n\n-# x",
        "\t",
    ];
    match dice.below(12) {
        0 => PARTS[dice.below(PARTS.len() as u64) as usize].repeat(700),
        1 => {
            let end = [".wav", ""][dice.below(2) as usize];
            let name = PARTS[dice.below(PARTS.len() as u64) as usize];
            format!("{base}/{name}{end}")
        }
        2 => format!("{base}/{}.wav", "W".repeat(dice.below(400) as usize + 1)),
        3 => (0..dice.below(40))
            .filter_map(|_| char::from_u32(dice.below(0x11_0000) as u32))
            .collect(),
        4..=7 => {
            let part = |dice: &mut Dice| PARTS[dice.below(PARTS.len() as u64) as usize];
            format!("{}{}{}", part(dice), part(dice), part(dice))
        }
        _ => PARTS[dice.below(PARTS.len() as u64) as usize].to_owned(),
    }
}

/// As from a slash command, whose options come with their types.
fn invocation(dice: &mut Dice, base: &str) -> Option<Invocation> {
    let command = &COMMANDS[dice.below(COMMANDS.len() as u64) as usize];
    // These read the configuration of this machine, ask the internet, measure
    // for as long as they are told to, or end in the stand-in for Discord.
    const NOT_HERE: [&str; 5] = [
        "admin reload",
        "admin provider-test",
        "radio",
        "benchmark",
        "cleanup",
    ];
    if NOT_HERE.contains(&command.path) {
        return None;
    }
    let mut made = Invocation::new(command);
    for option in command.options {
        if !option.required && dice.below(3) == 0 {
            continue;
        }
        let number = |dice: &mut Dice| match dice.below(4) {
            0 => i64::MAX - dice.below(2) as i64,
            1 => 1 << dice.below(63),
            _ => dice.below(5) as i64,
        };
        let value = match option.kind {
            Kind::Text if !option.choices.is_empty() && dice.below(8) > 0 => {
                let which = dice.below(option.choices.len() as u64) as usize;
                Value::Text(option.choices[which].into())
            }
            Kind::Text => Value::Text(junk(dice, base)),
            Kind::Integer => Value::Integer(number(dice)),
            Kind::Boolean => Value::Boolean(dice.below(2) == 0),
            Kind::User => Value::User([0, ALICE, u64::MAX][dice.below(3) as usize]),
            Kind::Attachment => Value::Attachment(Attachment {
                url: junk(dice, base),
                name: junk(dice, base),
                content_type: (dice.below(2) == 0).then(|| junk(dice, base)),
                size: number(dice) as u64,
            }),
        };
        // What does not fit an option is refused before it gets to the bot.
        _ = made.set(option.name, value);
    }
    Some(made)
}

fn controls(reply: &Reply, into: &mut BTreeSet<(String, Vec<String>)>) {
    for row in &reply.rows {
        match row {
            Row::Buttons(buttons) => {
                into.extend(buttons.iter().map(|b| (b.action.clone(), Vec::new())));
            }
            Row::Select {
                action, choices, ..
            }
            | Row::Toggles {
                action, choices, ..
            } => {
                let values = choices.iter().map(|c| c.value.clone());
                into.insert((action.clone(), values.collect()));
            }
        }
    }
    if let Some(modal) = &reply.modal {
        into.insert((modal.id.clone(), vec!["1".into()]));
    }
}

fn press(dice: &mut Dice, known: &BTreeSet<(String, Vec<String>)>) -> (String, Vec<String>) {
    let Some((action, values)) = known
        .iter()
        .nth(dice.below(known.len().max(1) as u64) as usize)
    else {
        return (junk(dice, ""), Vec::new());
    };
    let mut action = action.clone();
    // Someone may send any id, also one that was never on a button.
    if dice.below(3) == 0 {
        let at = action.rfind(':').map_or(action.len(), |at| at + 1);
        action.truncate(at);
        action.push_str(&junk(dice, ""));
    }
    let mut values: Vec<String> = values
        .iter()
        .filter(|_| dice.below(3) == 0)
        .cloned()
        .collect();
    if dice.below(4) == 0 {
        values.push(junk(dice, ""));
    }
    (action, values)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nonsense_is_answered_with_sense() {
    let rounds = std::env::var("GARBAGE").map_or(1_500, |n| n.parse().unwrap());
    let seed = std::env::var("GARBAGE_SEED").map_or(1, |n| n.parse().unwrap());
    let rig = Rig::new().await;
    let words = prefix_words().unwrap();
    let mut dice = Dice::new(seed);
    let mut known = BTreeSet::new();
    let mut wrong = BTreeSet::new();
    let mut answered = 0;
    rig.say(OWNER, &format!("play {}/first.wav", rig.base))
        .await;
    for round in 0..rounds {
        let user = [ALICE, BOB, OWNER][dice.below(3) as usize];
        let who = Caller {
            voice_channel: (dice.below(6) > 0).then_some(ROOM),
            guild_admin: dice.below(3) == 0,
            ..caller(user)
        };
        let kind = dice.below(4);
        let (what, asked) = match kind {
            0 => {
                let (action, values) = press(&mut dice, &known);
                let what = format!("{action:?} with {values:?}");
                let asked = async { rig.app.component(who, &action, &values).await };
                (what, tokio::time::timeout(STUCK, asked).await)
            }
            1 => {
                let word = words.keys().nth(dice.below(words.len() as u64) as usize);
                let text = format!("{} {}", word.unwrap(), junk(&mut dice, &rig.base));
                let Ok(Some(made)) = parse_prefix(&words, &text, None) else {
                    continue;
                };
                if matches!(made.command.path, "radio" | "cleanup" | "benchmark") {
                    continue;
                }
                let asked = rig.app.dispatch(who, made);
                (text, tokio::time::timeout(STUCK, asked).await)
            }
            _ => {
                let Some(made) = invocation(&mut dice, &rig.base) else {
                    continue;
                };
                let what = format!("{made:?}");
                let asked = rig.app.dispatch(who, made);
                (what, tokio::time::timeout(STUCK, asked).await)
            }
        };
        let what: String = what.chars().take(400).collect();
        let first = asked.unwrap_or_else(|_| panic!("{round}: no answer to {what}"));
        let settled = match &first.then {
            Some(settling) => tokio::time::timeout(STUCK, settling.wait())
                .await
                .unwrap_or_else(|_| panic!("{round}: {what} never settles")),
            None => None,
        };
        for reply in [Some(first), settled].into_iter().flatten() {
            controls(&reply, &mut known);
            answered += 1;
            for rule in broken(reply) {
                let rule: String = rule.chars().take(300).collect();
                wrong.insert(format!("{rule}\n    after {what}"));
            }
        }
        if known.len() > 400 {
            known.clear();
        }
    }
    eprintln!("{answered} answers");
    let list: Vec<_> = wrong.iter().take(25).cloned().collect();
    assert!(
        wrong.is_empty(),
        "{} refused:\n{}",
        wrong.len(),
        list.join("\n")
    );
    // It is not worn out by any of this.
    rig.app.maintenance.store(false, Ordering::Relaxed);
    // Somebody may have moved it to a channel where Alice is not.
    rig.say(OWNER, "leave").await;
    let song = rig.say(ALICE, &format!("play {}/last.wav", rig.base)).await;
    assert!(
        matches!(song.tone, Tone::Success | Tone::Info),
        "{}",
        song.body
    );
}
