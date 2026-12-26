//! The reference pages under `docs/` say what the program does.
//!
//! `UPDATE_DOCS=1 cargo test --test docs` rewrites the command reference.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serenya::commands::registry::{
    COMMANDS, Command, FILTERS, Group, Kind, LANGUAGES, Opt, PROVIDERS, Positional, Word,
    prefix_words,
};

fn read(path: &str) -> String {
    std::fs::read_to_string(format!("{}/{path}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|error| panic!("{path}: {error}"))
        .replace("\r\n", "\n")
}

fn codes<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let quoted: Vec<String> = names.into_iter().map(|n| format!("`{n}`")).collect();
    quoted.join(", ")
}

fn values(command: &Command, option: &Opt) -> String {
    if option.name == "effect"
        && let Some((_, effects)) = FILTERS
            .iter()
            .find(|(kind, _)| Some(*kind) == command.sub())
    {
        return codes(effects.iter().copied());
    }
    // Long lists that many commands share are given once, at the end.
    let has = |list: &[&str]| list.iter().all(|value| option.choices.contains(value));
    let auto = if option.choices.contains(&"auto") {
        "`auto` or "
    } else {
        ""
    };
    if has(PROVIDERS) {
        return format!("{auto}a [provider](#providers)");
    }
    if has(&LANGUAGES.map(|(code, _)| code)) {
        return format!("{auto}a [vocal language](#vocal-languages)");
    }
    if !option.choices.is_empty() {
        return codes(option.choices.iter().copied());
    }
    match option.kind {
        Kind::Text => "text",
        Kind::Integer => "whole number",
        Kind::Boolean => "`true` or `false`",
        Kind::User => "a user",
        Kind::Attachment => "a file",
    }
    .to_owned()
}

/// What to type after the prefix.
fn as_text(command: &Command) -> String {
    let mut line = format!("s.{}", command.path);
    match command.positional {
        Positional::Time => line.push_str(" <time>"),
        Positional::Named { order, .. } => {
            for name in order {
                let required = command.option(name).is_some_and(|o| o.required);
                let (open, close) = if required { ('<', '>') } else { ('[', ']') };
                write!(line, " {open}{name}{close}").unwrap();
            }
        }
    }
    line
}

fn command_reference() -> String {
    let words = prefix_words().unwrap();
    let mut short: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (word, meaning) in &words {
        let target = match meaning {
            Word::Root(root) if root != word => root,
            Word::Effect(_, effect) => effect,
            Word::Root(_) => continue,
        };
        short.entry(target).or_default().push(word);
    }
    short.values_mut().for_each(|words| words.sort_unstable());

    let mut out = String::from(
        "# Command reference

<!-- Written by `UPDATE_DOCS=1 cargo test --test docs` from src/commands/registry.rs. -->

Every command is a slash command. Those with a text form also work as a message that starts
with the prefix, `s.` unless the server or the host chose another. `<name>` has to be given,
`[name]` may be left out.

In the text form:

- options that are not listed there are written as `--name value`, such as
  `s.play lullaby --provider soundcloud`. A switch needs no value: `s.skip --force`;
- a value with spaces goes in quotes, unless it is the last one;
- a time is written as `90`, `1m30s` or `1h`.

The permission line names who may use a command besides the bot owner. An admin is a member
with the permission to manage the server.

",
    );
    for group in Group::ALL {
        writeln!(out, "## {}\n", group.title()).unwrap();
        let mut root = "";
        for command in COMMANDS.iter().filter(|c| c.group == group) {
            writeln!(out, "### `/{}`\n", command.path).unwrap();
            writeln!(out, "{}.\n", command.description).unwrap();
            writeln!(out, "- Permission: {}", command.permission).unwrap();
            if command.slash_only {
                writeln!(out, "- Slash command only").unwrap();
            } else {
                writeln!(out, "- Text: `{}`", as_text(command)).unwrap();
                if root != command.root()
                    && let Some(aliases) = short.get(command.root())
                {
                    writeln!(
                        out,
                        "- Short for `{}`: {}",
                        command.root(),
                        codes(aliases.iter().copied())
                    )
                    .unwrap();
                }
            }
            root = command.root();
            out.push('\n');
            if !command.options.is_empty() {
                out.push_str("| Option | Value | Meaning |\n| --- | --- | --- |\n");
                for option in command.options {
                    let required = if option.required { " (required)" } else { "" };
                    writeln!(
                        out,
                        "| `{}`{required} | {} | {} |",
                        option.name,
                        values(command, option),
                        option.description
                    )
                    .unwrap();
                }
                out.push('\n');
            }
        }
    }
    out.push_str(
        "## Audio effects

An effect can be switched by its own word, such as `s.nightcore` or `s.tempo 1.2`.

| Category | Effect | Word |
| --- | --- | --- |
",
    );
    for (category, effects) in FILTERS {
        for effect in *effects {
            let word = words
                .iter()
                .find(|(_, meaning)| **meaning == Word::Effect(category, effect))
                .unwrap()
                .0;
            writeln!(out, "| {category} | `{effect}` | `s.{word}` |").unwrap();
        }
    }
    writeln!(
        out,
        "\n## Providers\n\n{}\n\n## Vocal languages\n",
        codes(PROVIDERS.iter().copied())
    )
    .unwrap();
    out.push_str("| Code | Language |\n| --- | --- |\n");
    for (code, name) in LANGUAGES {
        writeln!(out, "| `{code}` | {name} |").unwrap();
    }
    out
}

#[test]
fn the_command_reference_is_what_the_registry_says() {
    let path = "docs/COMMANDS.md";
    let expected = command_reference();
    if std::env::var_os("UPDATE_DOCS").is_some() {
        std::fs::write(format!("{}/{path}", env!("CARGO_MANIFEST_DIR")), &expected).unwrap();
    }
    assert!(
        read(path) == expected,
        "{path} is out of date: run `UPDATE_DOCS=1 cargo test --test docs`"
    );
}

/// The settings of `config.example.yml` and their values, a list as `[...]`.
fn template() -> BTreeMap<String, String> {
    let text = read("config.example.yml");
    let mut path: Vec<(usize, &str)> = Vec::new();
    let mut settings = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let depth = line.len() - trimmed.len();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        path.retain(|(at, _)| *at < depth);
        let key = path.iter().map(|(_, k)| *k).collect::<Vec<_>>().join(".");
        if trimmed.starts_with("- ") {
            settings.insert(key, "[...]".to_owned());
            continue;
        }
        let (name, value) = trimmed.split_once(':').unwrap();
        path.push((depth, name));
        if !value.trim().is_empty() {
            let key = if key.is_empty() {
                name.to_owned()
            } else {
                format!("{key}.{name}")
            };
            let list = value.trim().starts_with("[\"");
            let value = if list { "[...]" } else { value.trim() };
            settings.insert(key, value.to_owned());
        }
    }
    settings
}

#[test]
fn the_configuration_reference_has_every_setting_with_its_default() {
    let documented: BTreeMap<String, String> = read("docs/CONFIGURATION.md")
        .lines()
        .filter_map(|line| {
            let mut cells = line.strip_prefix("| `")?.splitn(3, " | ");
            let key = cells.next()?.strip_suffix('`')?;
            let value = cells.next()?.trim_matches('`');
            // Tables of settings only: not those of flags or exit codes.
            key.contains('.')
                .then(|| (key.to_owned(), value.to_owned()))
        })
        .collect();
    let mut expected = template();
    // Nine alike, described in one row.
    for slot in 2..=9 {
        assert!(expected.remove(&format!("bot.instance-{slot}")).is_some());
    }
    assert_eq!(documented, expected);
}

#[test]
fn the_command_line_is_quoted_as_it_is() {
    assert!(read("docs/CONFIGURATION.md").contains(serenya::cli::HELP));
}

/// Links between files of the repository lead somewhere.
#[test]
fn links_to_files_are_not_broken() {
    for page in ["README.md", "docs/COMMANDS.md", "docs/CONFIGURATION.md"] {
        let folder = page.rsplit_once('/').map_or("", |(folder, _)| folder);
        for link in read(page).split("](").skip(1) {
            let target = link.split([')', '#']).next().unwrap();
            if target.is_empty() || target.contains(':') {
                continue;
            }
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(folder)
                .join(target);
            assert!(path.exists(), "{page} links to {target}");
        }
    }
}
