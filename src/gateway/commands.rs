//! Slash command registration and input, both derived from the registry.

use serenity::all::{
    CommandDataOptionValue, CommandInteraction, CommandOptionType, CreateCommand,
    CreateCommandOption, ResolvedOption, ResolvedValue,
};

use crate::commands::invocation::{Attachment, Invocation, ParseError, Value};
use crate::commands::registry::{COMMANDS, Command, FILTERS, Kind, LANGUAGES, Opt, find};

/// Discord's limit for command and option descriptions.
const DESCRIPTION: usize = 100;

fn described(text: &str) -> String {
    crate::ui::reply::truncate(text, DESCRIPTION)
}

/// The choices offered for `option`. Filter effects depend on the category.
fn choices(command: &Command, option: &Opt) -> &'static [&'static str] {
    if option.name == "effect" && command.root() == "filter" {
        return FILTERS
            .iter()
            .find(|(category, _)| command.sub() == Some(*category))
            .map_or(&[], |(_, effects)| *effects);
    }
    option.choices
}

/// Options completed from local data while being typed.
fn suggested(command: &Command, option: &Opt) -> bool {
    option.name == "playlist"
        || matches!(
            (command.path, option.name),
            ("help", "command") | ("steer", "position")
        )
}

fn option(command: &Command, option: &Opt) -> CreateCommandOption {
    let kind = match option.kind {
        Kind::Text => CommandOptionType::String,
        Kind::Integer => CommandOptionType::Integer,
        Kind::Boolean => CommandOptionType::Boolean,
        Kind::User => CommandOptionType::User,
        Kind::Attachment => CommandOptionType::Attachment,
    };
    let mut built = CreateCommandOption::new(kind, option.name, described(option.description))
        .required(option.required);
    for choice in choices(command, option) {
        let shown = LANGUAGES
            .iter()
            .find(|(code, _)| option.name == "language" && code == choice)
            .map_or(*choice, |(_, name)| *name);
        built = built.add_string_choice(shown, *choice);
    }
    built.set_autocomplete(suggested(command, option))
}

/// Discord requires required options first.
fn options(command: &Command) -> impl Iterator<Item = CreateCommandOption> {
    let required = command.options.iter().filter(|o| o.required);
    let optional = command.options.iter().filter(|o| !o.required);
    required.chain(optional).map(|o| option(command, o))
}

/// One Discord command per root; paths with a second word become subcommands.
pub fn registrations() -> Vec<CreateCommand> {
    let mut roots: Vec<&str> = Vec::new();
    for command in COMMANDS {
        if !roots.contains(&command.root()) {
            roots.push(command.root());
        }
    }
    roots
        .into_iter()
        .map(|root| {
            let members: Vec<&Command> = COMMANDS.iter().filter(|c| c.root() == root).collect();
            let mut built = CreateCommand::new(root).dm_permission(false);
            if let [only] = members.as_slice()
                && only.sub().is_none()
            {
                built = built.description(described(only.description));
                for option in options(only) {
                    built = built.add_option(option);
                }
                return built;
            }
            built = built.description(described(&format!("{} commands", members[0].group.title())));
            for member in members {
                let mut sub = CreateCommandOption::new(
                    CommandOptionType::SubCommand,
                    member.sub().unwrap_or_default(),
                    described(member.description),
                );
                for option in options(member) {
                    sub = sub.add_sub_option(option);
                }
                built = built.add_option(sub);
            }
            built
        })
        .collect()
}

fn value(resolved: &ResolvedValue<'_>) -> Option<Value> {
    Some(match resolved {
        ResolvedValue::String(text) => Value::Text((*text).to_owned()),
        ResolvedValue::Integer(number) => Value::Integer(*number),
        ResolvedValue::Boolean(flag) => Value::Boolean(*flag),
        ResolvedValue::User(user, _) => Value::User(user.id.get()),
        ResolvedValue::Attachment(file) => Value::Attachment(Attachment {
            url: file.url.clone(),
            name: file.filename.clone(),
            content_type: file.content_type.clone(),
            size: file.size.into(),
        }),
        _ => return None,
    })
}

/// The command path, option name and text of an option being typed.
pub fn typing(interaction: &CommandInteraction) -> Option<(String, &str, &str)> {
    let focused = interaction.data.autocomplete()?;
    let name = &interaction.data.name;
    let path = match interaction.data.options.first() {
        Some(first) if matches!(first.value, CommandDataOptionValue::SubCommand(_)) => {
            format!("{name} {}", first.name)
        }
        _ => name.clone(),
    };
    Some((path, focused.name, focused.value))
}

/// `None` for a command this build does not know, e.g. a stale registration.
fn build<'a>(
    name: &str,
    options: &[(&'a str, &ResolvedValue<'a>)],
) -> Option<Result<Invocation, ParseError>> {
    let (path, options) = match options {
        [(sub, ResolvedValue::SubCommand(inner))] => (format!("{name} {sub}"), pairs(inner)),
        other => (name.to_owned(), other.to_vec()),
    };
    let mut invocation = Invocation::new(find(&path)?);
    for (option, resolved) in options {
        let Some(value) = value(resolved) else {
            continue;
        };
        if let Err(error) = invocation.set(option, value) {
            return Some(Err(error));
        }
    }
    Some(Ok(invocation))
}

fn pairs<'a, 'b>(options: &'b [ResolvedOption<'a>]) -> Vec<(&'a str, &'b ResolvedValue<'a>)> {
    options.iter().map(|o| (o.name, &o.value)).collect()
}

pub fn invocation(command: &CommandInteraction) -> Option<Result<Invocation, ParseError>> {
    // Unresolved references would silently lose an option.
    let unresolved = command
        .data
        .options
        .iter()
        .any(|o| matches!(o.value, CommandDataOptionValue::Unknown(_)));
    if unresolved {
        return None;
    }
    let options = command.data.options();
    build(&command.data.name, &pairs(&options))
}

#[cfg(test)]
mod tests {
    use serde_json::Value as Json;

    use super::*;

    fn registered() -> Vec<Json> {
        registrations()
            .iter()
            .map(|c| serde_json::to_value(c).unwrap())
            .collect()
    }

    #[test]
    fn completed_options_are_registered_as_such() {
        let all = registered();
        let find = |list: &Json, name: &str| -> Json {
            list.as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["name"] == name)
                .unwrap_or_else(|| panic!("{name}"))
                .clone()
        };
        let playlist = find(&Json::Array(all), "playlist");
        let info = find(&playlist["options"], "info");
        assert_eq!(find(&info["options"], "playlist")["autocomplete"], true);
        let create = find(&playlist["options"], "create");
        assert_ne!(find(&create["options"], "name")["autocomplete"], true);
    }

    /// Discord rejects the whole registration if any limit is broken.
    #[test]
    fn registration_stays_within_discord_limits() {
        fn check(node: &Json) {
            let name = node["name"].as_str().unwrap();
            assert!((1..=32).contains(&name.chars().count()), "{name}");
            assert_eq!(name, name.to_lowercase());
            let description = node["description"].as_str().unwrap();
            assert!((1..=100).contains(&description.chars().count()), "{name}");
            let choices = node["choices"].as_array().map_or(0, Vec::len);
            assert!(choices <= 25, "{name}: {choices} choices");
            let Some(options) = node["options"].as_array() else {
                return;
            };
            assert!(options.len() <= 25, "{name}");
            let mut optional_seen = false;
            for option in options {
                // Subcommands (type 1) carry no `required`.
                if option["type"] != 1 {
                    let required = option["required"].as_bool().unwrap_or(false);
                    assert!(!(required && optional_seen), "{name}: order");
                    optional_seen |= !required;
                }
                check(option);
            }
        }
        let commands = registered();
        assert!(commands.len() <= 100);
        commands.iter().for_each(check);
    }

    #[test]
    fn every_command_is_registered() {
        let mut paths = Vec::new();
        for command in registered() {
            let root = command["name"].as_str().unwrap().to_owned();
            let subs: Vec<&Json> = command["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|o| o["type"] == 1)
                .collect();
            if subs.is_empty() {
                paths.push(root);
            } else {
                for sub in subs {
                    paths.push(format!("{root} {}", sub["name"].as_str().unwrap()));
                }
            }
        }
        for command in COMMANDS {
            assert!(paths.iter().any(|p| p == command.path), "{}", command.path);
        }
        assert_eq!(paths.len(), COMMANDS.len());
    }

    #[test]
    fn subcommands_and_values_become_invocations() {
        let sub = ResolvedValue::SubCommand(vec![]);
        let options = [("speed", &sub)];
        let built = build("filter", &options).unwrap().unwrap();
        assert_eq!(built.command.path, "filter speed");
        assert!(build("nothing", &[]).is_none());
    }
}
