use super::*;
use crate::commands::registry::{COMMANDS, FILTERS, Group, prefix_words};

fn parse(text: &str) -> Result<Option<Invocation>, ParseError> {
    parse_prefix(&prefix_words().unwrap(), text, None)
}

fn ok(text: &str) -> Invocation {
    parse(text)
        .unwrap_or_else(|e| panic!("{text}: {e}"))
        .unwrap_or_else(|| panic!("{text}: not a command"))
}

#[test]
fn registry_has_every_group_and_command_count() {
    for group in Group::ALL {
        assert!(COMMANDS.iter().any(|c| c.group == group), "{group:?}");
    }
    let count = |g| COMMANDS.iter().filter(|c| c.group == g).count();
    // Counts of COMMAND_SPEC. Playback also has `radio`.
    assert_eq!(count(Group::Playback), 12);
    assert_eq!(count(Group::Voice), 4);
    assert_eq!(count(Group::Queue), 9);
    assert_eq!(count(Group::Discovery), 1);
    // 6 categories + panel + reset + quality + volume = 10 actions.
    assert_eq!(count(Group::Audio), 10);
    assert_eq!(count(Group::Playlist), 16);
    assert_eq!(count(Group::Personal), 7);
    assert_eq!(count(Group::Information), 3);
    assert_eq!(count(Group::Automation), 3);
    assert_eq!(count(Group::Settings), 3);
    assert_eq!(count(Group::Provider), 3);
    assert_eq!(count(Group::System), 6);
    // The 10 of COMMAND_SPEC, and `benchmark` and `server list`, added at the
    // owner's request.
    assert_eq!(count(Group::Administration), 12);
    assert_eq!(FILTERS.iter().map(|(_, e)| e.len()).sum::<usize>(), 50);
}

#[test]
fn registry_respects_discord_limits() {
    let mut roots: Vec<&str> = COMMANDS.iter().map(|c| c.root()).collect();
    roots.sort_unstable();
    roots.dedup();
    assert!(roots.len() <= 100);
    for command in COMMANDS {
        assert!(command.options.len() <= 25, "{}", command.path);
        assert!(command.description.chars().count() <= 100);
        let first_optional = command.options.iter().position(|o| !o.required);
        if let Some(i) = first_optional {
            assert!(
                command.options[i..].iter().all(|o| !o.required),
                "{}: required options must come first",
                command.path
            );
        }
        for option in command.options {
            assert!(option.choices.len() <= 25);
            assert!(option.description.chars().count() <= 100);
        }
        let subs = COMMANDS
            .iter()
            .filter(|c| c.root() == command.root())
            .count();
        assert!(subs <= 25);
    }
}

#[test]
fn every_alias_and_shortcut_is_unique() {
    let words = prefix_words().unwrap();
    assert_eq!(words["p"], Word::Root("play"));
    assert_eq!(words["?"], Word::Root("help"));
    assert_eq!(words["swap"], Word::Root("swap"));
    assert_eq!(words["channelswap"], Word::Effect("stereo", "swap"));
    assert_eq!(words["8d"], Word::Effect("spatial", "8d"));
    assert!(!words.contains_key("admin"), "admin is slash only");
}

#[test]
fn spec_examples_parse() {
    let play = ok("p Ngục Tù --language zh --provider netease");
    assert_eq!(play.command.path, "play");
    assert_eq!(play.text("query"), Some("Ngục Tù"));
    assert_eq!(play.text("language"), Some("zh"));
    assert_eq!(play.text("provider"), Some("netease"));

    assert_eq!(
        ok("p https://example.com/A?B=Cd --mode strict").text("query"),
        Some("https://example.com/A?B=Cd")
    );
    let secs = |t: &str| ok(t).duration(Unit::Second).unwrap().unwrap().as_secs();
    assert_eq!(secs("seek 1m30s"), 90);
    assert_eq!(secs("fw 20s"), 20);
    assert_eq!(secs("rw 2m"), 120);
    assert_eq!(secs("sleep 30m"), 1800);
    assert_eq!(secs("sleep set 30 minute"), 1800);
    assert!(ok("fw").duration(Unit::Second).unwrap().is_none());

    assert_eq!(ok("r 2,5-8,12").text("positions"), Some("2,5-8,12"));
    let steer = ok("steer next one more time");
    assert_eq!(steer.text("position"), Some("next"));
    assert_eq!(steer.text("query"), Some("one more time"));
    let create = ok("pl create \"My Favorites\" --from-queue");
    assert_eq!(create.command.path, "playlist create");
    assert_eq!(create.text("name"), Some("My Favorites"));
    assert_eq!(create.boolean("from_queue"), Some(true));
    let play_list = ok("pl play \"My Favorites\" --shuffle");
    assert_eq!(play_list.text("playlist"), Some("My Favorites"));
    assert_eq!(play_list.boolean("shuffle"), Some(true));
    assert_eq!(ok("lp once").text("mode"), Some("track"));
    assert_eq!(ok("lp A").text("mode"), Some("queue"));
    assert!(ok("lp").is_empty());
    let filter = ok("filter reverb cathedral off");
    assert_eq!(filter.command.path, "filter reverb");
    assert_eq!(filter.text("effect"), Some("cathedral"));
    assert_eq!(filter.text("mode"), Some("off"));
    let direct = ok("NIGHTCORE on");
    assert_eq!(direct.command.path, "filter speed");
    assert_eq!(direct.text("effect"), Some("nightcore"));
    assert_eq!(ok("qual max").text("preset"), Some("max"));
    assert_eq!(ok("qual perf").text("preset"), Some("performance"));
    assert_eq!(ok("history 2").integer("page"), Some(2));
    assert_eq!(ok("hist").command.path, "history show");
    assert_eq!(ok("filter").command.path, "filter panel");
    assert_eq!(ok("24/7 on").text("mode"), Some("on"));
    assert_eq!(ok("r <@123>").user("owner"), Some(123));
}

#[test]
fn invalid_input_is_rejected_not_ignored() {
    for bad in [
        "p song --volume 3",
        "p song --provider nope",
        "p song --mode",
        "p song --mode exact --mode best",
        "p",
        "pause now",
        "skip -1",
        "skip two",
        "move 1",
        "move 1 2 3",
        "seek 1m1h",
        "p \"unterminated",
        "pl nonsense",
        "r 1 --owner <@5>",
    ] {
        assert!(parse(bad).is_err(), "{bad} must fail");
    }
}

#[test]
fn unknown_words_and_slash_only_commands_are_ignored() {
    assert!(parse("hello there").unwrap().is_none());
    assert!(parse("admin reload").unwrap().is_none());
    assert!(parse("diagnostics guild").unwrap().is_none());
}

#[test]
fn quoted_flags_are_literal_text() {
    assert_eq!(ok("p \"--not a flag\"").text("query"), Some("--not a flag"));
}

#[test]
fn slash_time_pairs_validate_order() {
    let mut inv = Invocation::new(registry::find("seek").unwrap());
    inv.set("amount", Value::Integer(1)).unwrap();
    inv.set("unit", Value::Text("minute".into())).unwrap();
    inv.set("amount2", Value::Integer(5)).unwrap();
    assert!(inv.duration(Unit::Second).is_err(), "unit2 is required");
    inv.set("unit2", Value::Text("hour".into())).unwrap();
    assert!(inv.duration(Unit::Second).is_err(), "units must descend");
}

/// "j 114" was meant to jump to a song, and took the bot out of its channel.
#[test]
fn a_channel_is_picked_with_its_sign_and_not_by_a_number() {
    let parse = |line: &str| parse_prefix(&prefix_words().unwrap(), line, None);
    for line in [
        "j 114",
        "join 929418213593342036",
        "join --channel 114",
        "join \"114\"",
    ] {
        assert!(
            matches!(parse(line), Err(ParseError::BareChannel)),
            "{line}"
        );
    }
    let link = "https://discord.com/channels/1/929418213593342036";
    for channel in ["<#929418213593342036>", link] {
        let line = format!("j {channel}");
        let found = parse(&line).unwrap().unwrap();
        assert_eq!(found.text("channel"), Some(channel));
    }
    assert_eq!(parse("j").unwrap().unwrap().text("channel"), None);
}
