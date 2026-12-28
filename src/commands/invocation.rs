//! Normalised invocation shared by every input surface, and the prefix parser.

use std::collections::HashMap;
use std::time::Duration;

use super::registry::{self, Command, Kind, OWN_SWITCH, Positional, Word};
use crate::domain::input::{self, Unit};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub url: String,
    pub name: String,
    pub content_type: Option<String>,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Text(String),
    Integer(i64),
    Boolean(bool),
    User(u64),
    Attachment(Attachment),
}

#[derive(Debug, Clone)]
pub struct Invocation {
    pub command: &'static Command,
    values: HashMap<&'static str, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("{}", crate::tr!("syntax.unknown_flag", flag = .0))]
    UnknownFlag(String),
    #[error("{}", crate::tr!("syntax.twice", option = .0))]
    Duplicate(String),
    #[error("{}", crate::tr!("syntax.needs_value", option = .0))]
    MissingValue(String),
    #[error("{}", crate::tr!("syntax.invalid", value = .value, option = .option))]
    Invalid { option: String, value: String },
    #[error("{}", crate::tr!("syntax.missing", option = .0))]
    Missing(&'static str),
    #[error("{}", either(.0, .1))]
    MissingEither(&'static str, &'static str),
    #[error("{}", crate::tr!("syntax.unexpected", argument = .0))]
    Unexpected(String),
    #[error("{}", crate::tr!("syntax.quote"))]
    Quote,
    #[error("{}", crate::tr!("syntax.subcommand", choices = .0))]
    Subcommand(String),
    #[error("{}", crate::tr!("syntax.bare_channel"))]
    BareChannel,
    #[error("{0}")]
    Input(#[from] input::InputError),
}

fn either(one: &str, other: &str) -> String {
    let option = crate::tr!("syntax.either", one = one, other = other);
    crate::tr!("syntax.missing", option = option)
}

impl Invocation {
    pub fn new(command: &'static Command) -> Self {
        Self {
            command,
            values: HashMap::new(),
        }
    }

    /// Validates and stores one value (used by every input surface).
    pub fn set(&mut self, name: &str, value: Value) -> Result<(), ParseError> {
        let option = self
            .command
            .option(name)
            .ok_or_else(|| ParseError::UnknownFlag(name.to_owned()))?;
        let invalid = |value: &dyn std::fmt::Debug| ParseError::Invalid {
            option: name.to_owned(),
            value: format!("{value:?}"),
        };
        let kind_ok = matches!(
            (option.kind, &value),
            (Kind::Text, Value::Text(_))
                | (Kind::Integer, Value::Integer(_))
                | (Kind::Boolean, Value::Boolean(_))
                | (Kind::User, Value::User(_))
                | (Kind::Attachment, Value::Attachment(_))
        );
        if !kind_ok {
            return Err(invalid(&value));
        }
        let value = match value {
            Value::Text(text) if !option.choices.is_empty() => {
                let lower = text.to_ascii_lowercase();
                if !option.choices.contains(&lower.as_str()) {
                    return Err(invalid(&text));
                }
                Value::Text(lower)
            }
            Value::Integer(n) if n < 0 => return Err(invalid(&n)),
            other => other,
        };
        if self.values.insert(option.name, value).is_some() {
            return Err(ParseError::Duplicate(name.to_owned()));
        }
        Ok(())
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        match self.values.get(name) {
            Some(Value::Text(s)) => Some(s),
            _ => None,
        }
    }

    pub fn integer(&self, name: &str) -> Option<usize> {
        match self.values.get(name) {
            Some(Value::Integer(n)) => usize::try_from(*n).ok(),
            _ => None,
        }
    }

    pub fn boolean(&self, name: &str) -> Option<bool> {
        match self.values.get(name) {
            Some(Value::Boolean(b)) => Some(*b),
            _ => None,
        }
    }

    pub fn user(&self, name: &str) -> Option<u64> {
        match self.values.get(name) {
            Some(Value::User(u)) => Some(*u),
            _ => None,
        }
    }

    pub fn attachment(&self, name: &str) -> Option<&Attachment> {
        match self.values.get(name) {
            Some(Value::Attachment(a)) => Some(a),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Time given either as compact `time` text or as amount/unit pairs.
    pub fn duration(&self, default_unit: Unit) -> Result<Option<Duration>, ParseError> {
        let mut parts = Vec::new();
        for (amount, unit) in [
            ("amount", "unit"),
            ("amount2", "unit2"),
            ("amount3", "unit3"),
        ] {
            let unit_value = self.text(unit);
            match self.integer(amount) {
                Some(n) => {
                    let unit = match unit_value {
                        Some(u) => Unit::parse(u).ok_or_else(|| ParseError::Invalid {
                            option: unit.to_owned(),
                            value: u.to_owned(),
                        })?,
                        // Only the first pair may omit its unit.
                        None if parts.is_empty() && amount == "amount" => default_unit,
                        None => return Err(ParseError::MissingValue(unit.to_owned())),
                    };
                    parts.push((n as u64, unit));
                }
                None if unit_value.is_some() => {
                    return Err(ParseError::MissingValue(amount.to_owned()));
                }
                None => {}
            }
        }
        if parts.is_empty() {
            return Ok(None);
        }
        Ok(Some(input::compose_time(&parts)?))
    }

    /// Checks required options and mutually exclusive alternatives.
    pub fn validate(&self) -> Result<(), ParseError> {
        if let Some(missing) = self
            .command
            .options
            .iter()
            .find(|o| o.required && !self.values.contains_key(o.name))
        {
            return Err(ParseError::Missing(missing.name));
        }
        let one_of = |a: &'static str, b: &'static str| match (
            self.values.contains_key(a),
            self.values.contains_key(b),
        ) {
            (false, false) => Err(ParseError::MissingEither(a, b)),
            (true, true) => Err(ParseError::Unexpected(b.to_owned())),
            _ => Ok(()),
        };
        match self.command.path {
            "play" | "playlist add" => one_of("query", "attachment"),
            "playlist import" => one_of("link", "attachment"),
            "remove" => one_of("positions", "owner"),
            _ => Ok(()),
        }
    }
}

/// Splits on whitespace, honouring double quotes and backslash escapes.
pub fn tokenize(text: &str) -> Result<Vec<(String, bool)>, ParseError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if matches!(chars.peek(), Some('"' | '\\')) => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            // Also accept the curly quotes mobile keyboards insert.
            '"' | '“' | '”' => {
                in_quotes = !in_quotes;
                quoted = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() || quoted {
                    tokens.push((std::mem::take(&mut current), quoted));
                    quoted = false;
                }
            }
            c => current.push(c),
        }
    }
    if in_quotes {
        return Err(ParseError::Quote);
    }
    if !current.is_empty() || quoted {
        tokens.push((current, quoted));
    }
    Ok(tokens)
}

fn parse_user(text: &str) -> Option<u64> {
    text.trim_start_matches("<@")
        .trim_start_matches('!')
        .trim_end_matches('>')
        .parse()
        .ok()
        .filter(|id| *id != 0)
}

fn typed(command: &Command, name: &str, raw: &str) -> Result<Value, ParseError> {
    let invalid = || ParseError::Invalid {
        option: name.to_owned(),
        value: raw.to_owned(),
    };
    let option = command
        .option(name)
        .ok_or_else(|| ParseError::UnknownFlag(name.to_owned()))?;
    Ok(match option.kind {
        Kind::Integer => {
            // People write 150% as well.
            let number = match raw.strip_suffix('%') {
                Some(number) if name.ends_with("percent") => number,
                _ => raw,
            };
            Value::Integer(number.parse().map_err(|_| invalid())?)
        }
        Kind::Boolean => Value::Boolean(switch(&raw.to_ascii_lowercase()).ok_or_else(invalid)?),
        Kind::User => Value::User(parse_user(raw).ok_or_else(invalid)?),
        Kind::Attachment => return Err(invalid()),
        Kind::Text => Value::Text(canonical_alias(command.path, name, raw)),
    })
}

fn switch(word: &str) -> Option<bool> {
    match word {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// Prefix-only argument aliases.
fn canonical_alias(path: &str, option: &str, raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let mapped = match (path, option) {
        ("loop", "mode") => match lower.as_str() {
            "track" | "song" | "single" | "one" | "once" | "t" | "1" => Some("track"),
            "queue" | "all" | "q" | "a" | "2" => Some("queue"),
            "off" | "none" | "0" => Some("off"),
            _ => None,
        },
        (_, "preset" | "quality") => match lower.as_str() {
            "perf" => Some("performance"),
            "bal" => Some("balanced"),
            _ => None,
        },
        ("settings user", "autoplay") => switch(&lower).map(|on| if on { "on" } else { "off" }),
        ("sleep set", "unit") => Unit::parse(&lower).map(|u| match u {
            Unit::Second => "second",
            Unit::Minute => "minute",
            Unit::Hour => "hour",
        }),
        _ => None,
    };
    mapped.map_or_else(|| raw.to_owned(), str::to_owned)
}

/// Resolves the subcommand of a prefix invocation, consuming tokens.
fn select_command(
    root: &'static str,
    tokens: &mut Vec<(String, bool)>,
) -> Result<&'static Command, ParseError> {
    let first = tokens.first().map(|(t, _)| t.to_ascii_lowercase());
    let take = |tokens: &mut Vec<(String, bool)>, path: String| {
        let command = registry::find(&path).filter(|c| !c.slash_only);
        if command.is_some() {
            tokens.remove(0);
        }
        command
    };
    if let Some(word) = &first
        && let Some(command) = take(tokens, format!("{root} {word}"))
    {
        return Ok(command);
    }
    // Short prefix forms.
    let fallback = match (root, first.as_deref()) {
        ("history", None) => Some("history show"),
        ("history", Some(w)) if w.bytes().all(|b| b.is_ascii_digit()) => Some("history show"),
        ("sleep", Some(w)) if w.starts_with(|c: char| c.is_ascii_digit()) => Some("sleep set"),
        ("filter", None) => Some("filter panel"),
        ("settings", None) => Some("settings user"),
        ("provider", None) => Some("provider list"),
        _ => None,
    };
    if let Some(command) = fallback
        .and_then(registry::find)
        .or_else(|| registry::find(root))
    {
        return Ok(command);
    }
    let subs: Vec<&str> = registry::COMMANDS
        .iter()
        .filter(|c| c.root() == root && !c.slash_only)
        .filter_map(Command::sub)
        .collect();
    Err(ParseError::Subcommand(subs.join(", ")))
}

/// Parses the text after the prefix. `Ok(None)` means the first word is not a
/// command, so the message must be ignored.
pub fn parse_prefix(
    words: &HashMap<&'static str, Word>,
    text: &str,
    attachment: Option<Attachment>,
) -> Result<Option<Invocation>, ParseError> {
    let text = text.trim_start();
    let (head, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let Some(word) = words.get(head.to_lowercase().as_str()).copied() else {
        return Ok(None);
    };
    let mut tokens = tokenize(rest)?;

    let (command, mut preset) = match word {
        Word::Root(root) => (select_command(root, &mut tokens)?, None),
        Word::Effect(category, effect) => (
            registry::find(&format!("filter {category}"))
                .ok_or_else(|| ParseError::Subcommand(category.to_owned()))?,
            Some(effect),
        ),
    };
    let mut invocation = Invocation::new(command);
    if let Some(effect) = preset.take() {
        invocation.set("effect", Value::Text(effect.to_owned()))?;
    }

    let mut positionals = Vec::new();
    let mut iter = tokens.into_iter().peekable();
    while let Some((token, quoted)) = iter.next() {
        let Some(flag) = token
            .strip_prefix("--")
            .filter(|f| !quoted && !f.is_empty())
        else {
            positionals.push(token);
            continue;
        };
        let (name, inline) = match flag.split_once('=') {
            Some((n, v)) => (n, Some(v.to_owned())),
            None => (flag, None),
        };
        let name = name.to_ascii_lowercase().replace('-', "_");
        let option = command
            .option(&name)
            .ok_or_else(|| ParseError::UnknownFlag(name.clone()))?;
        let value = match inline {
            Some(v) => Some(v),
            None if option.kind == Kind::Boolean => {
                // A bare boolean flag means true; an explicit word is honoured.
                iter.next_if(|(t, q)| {
                    !q && matches!(t.to_ascii_lowercase().as_str(), "true" | "false")
                })
                .map(|(t, _)| t)
                .or_else(|| Some("true".to_owned()))
            }
            None => iter
                .next_if(|(t, q)| *q || !t.starts_with("--"))
                .map(|(t, _)| t)
                // Bare, it means on like any other switch.
                .or_else(|| (option.choices == OWN_SWITCH).then(|| "on".to_owned())),
        };
        let value = value.ok_or_else(|| ParseError::MissingValue(name.clone()))?;
        invocation.set(&name, typed(command, &name, &value)?)?;
    }

    match command.positional {
        Positional::Time => {
            if !positionals.is_empty() {
                let time = positionals.concat();
                if command.path == "sleep set" && positionals.len() == 2 {
                    let unit = canonical_alias(command.path, "unit", &positionals[1]);
                    invocation.set("amount", typed(command, "amount", &positionals[0])?)?;
                    invocation.set("unit", Value::Text(unit))?;
                } else {
                    set_compact_time(&mut invocation, &time)?;
                }
            }
        }
        Positional::Named { order, greedy_last } => {
            let free: Vec<&str> = order
                .iter()
                .copied()
                .filter(|name| !invocation.values.contains_key(name))
                .collect();
            let mut queue = positionals.into_iter();
            for (index, name) in free.iter().enumerate() {
                let is_last = index + 1 == free.len();
                let value = if greedy_last && is_last {
                    let rest: Vec<String> = queue.by_ref().collect();
                    (!rest.is_empty()).then(|| rest.join(" "))
                } else {
                    queue.next()
                };
                if let Some(value) = value {
                    let kind = command.option(name).map(|o| o.kind);
                    // `remove @user` is the owner form.
                    if command.path == "remove" && value.starts_with("<@") {
                        invocation.set("owner", typed(command, "owner", &value)?)?;
                    } else if kind.is_some() {
                        invocation.set(name, typed(command, name, &value)?)?;
                    }
                }
            }
            if let Some(extra) = queue.next() {
                return Err(ParseError::Unexpected(extra));
            }
        }
    }

    if let Some(attachment) = attachment
        && command.option("attachment").is_some()
    {
        invocation.set("attachment", Value::Attachment(attachment))?;
    }
    // A bare number is more likely a song in the queue than a channel: "j 114".
    let channel = (command.path == "join").then(|| invocation.text("channel"));
    if channel
        .flatten()
        .is_some_and(|c| c.trim().parse::<u64>().is_ok())
    {
        return Err(ParseError::BareChannel);
    }
    invocation.validate()?;
    Ok(Some(invocation))
}

/// Stores a compact time as normalised amount/unit pairs.
fn set_compact_time(invocation: &mut Invocation, text: &str) -> Result<(), ParseError> {
    let default = if invocation.command.path == "sleep set" {
        invocation
            .text("unit")
            .and_then(Unit::parse)
            .unwrap_or(Unit::Second)
    } else {
        Unit::Second
    };
    let total = input::parse_compact_time(text, default)?.as_secs();
    // Express the total in seconds; every time command accepts that pair.
    invocation.set("amount", Value::Integer(total as i64))?;
    invocation.set("unit", Value::Text("second".into()))
}

#[cfg(test)]
mod tests;
