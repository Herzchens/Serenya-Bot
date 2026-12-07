//! Changes `providers.credentials` in a configuration file, keeping the rest of
//! the file and its comments. Anything the line editor cannot change exactly is
//! refused rather than rewritten.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use super::{ConfigError, parse};

/// Names of the credentials that have a value.
pub fn credential_names(text: &str) -> Result<BTreeSet<String>, ConfigError> {
    let document = parse(text)?;
    Ok(document["providers"]["credentials"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, value)| value.as_str().is_some_and(|s| !s.is_empty()))
        .map(|(key, _)| key.clone())
        .collect())
}

fn by_hand() -> ConfigError {
    ConfigError::Invalid(vec![
        "that part of the file is written in a form that cannot be edited safely; edit it by hand"
            .into(),
    ])
}

/// A mapping key as it is written in a file.
fn written(key: &str) -> String {
    // A bare number would not be read back as a string.
    if key.bytes().all(|b| b.is_ascii_digit()) {
        format!("\"{key}\"")
    } else {
        key.to_owned()
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_content(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && !line.starts_with('#')
}

/// The index after the last line nested under the key at `head`.
fn block_end(lines: &[String], head: usize) -> usize {
    let depth = indent(&lines[head]);
    lines
        .iter()
        .enumerate()
        .skip(head + 1)
        .find(|(_, line)| is_content(line) && indent(line) <= depth)
        .map_or(lines.len(), |(at, _)| at)
}

/// A `key:` line with nothing but a comment after the colon.
fn opens(line: &str, key: &str) -> bool {
    line.trim_start()
        .strip_prefix(key)
        .and_then(|rest| rest.strip_prefix(':'))
        .is_some_and(|rest| !is_content(rest))
}

/// The comment after a one-line value, with the space before it.
fn trailing_comment(value: &str) -> &str {
    let text = value.trim_start();
    let after = match text.chars().next() {
        Some(quote @ ('"' | '\'')) => {
            let mut escaped = false;
            let end = text.char_indices().skip(1).find(|&(_, c)| {
                let closes = c == quote && !escaped;
                escaped = quote == '"' && c == '\\' && !escaped;
                closes
            });
            end.map_or("", |(at, _)| &text[at + 1..])
        }
        _ => text,
    };
    match after.find(" #") {
        Some(at) => &after[at..],
        None => "",
    }
}

/// Sets credentials in `text` and returns the new file.
pub fn set_credentials(text: &str, values: &[(&str, String)]) -> Result<String, ConfigError> {
    set_values(text, &["providers", "credentials"], values)
}

/// Records the emojis one application owns, as `name` to `<:name:id>`.
pub fn set_application_emojis(
    text: &str,
    application: u64,
    values: &[(&str, String)],
) -> Result<String, ConfigError> {
    let application = application.to_string();
    set_values(text, &["application-emojis", &application], values)
}

/// Sets string values in the mapping at `path`, creating it where missing.
fn set_values(text: &str, path: &[&str], values: &[(&str, String)]) -> Result<String, ConfigError> {
    let mut expected = parse(text)?;
    if expected.is_null() {
        expected = Value::Object(Map::new());
    }
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();

    // The line that opens the mapping found so far.
    let mut head: Option<usize> = None;
    for segment in path {
        let key = written(segment);
        let (from, end) = match head {
            Some(at) => (at + 1, block_end(&lines, at)),
            None => (0, lines.len()),
        };
        let depth = (from..end)
            .find(|&at| is_content(&lines[at]))
            .map(|at| indent(&lines[at]))
            .filter(|_| head.is_some())
            .unwrap_or_else(|| head.map_or(0, |at| indent(&lines[at]) + 2));
        let found = (from..end).find(|&at| {
            indent(&lines[at]) == depth
                && lines[at]
                    .trim_start()
                    .strip_prefix(&key)
                    .is_some_and(|rest| rest.starts_with(':'))
        });
        head = Some(match found {
            Some(at) if opens(&lines[at], &key) => at,
            Some(_) => return Err(by_hand()),
            None => {
                let at = head.map_or(lines.len(), |at| at + 1);
                lines.insert(at, format!("{}{key}:", " ".repeat(depth)));
                at
            }
        });
    }
    let Some(credentials) = head else {
        return Err(by_hand());
    };
    let depth = (credentials + 1..block_end(&lines, credentials))
        .find(|&at| is_content(&lines[at]))
        .map_or(indent(&lines[credentials]) + 2, |at| indent(&lines[at]));

    for (key, secret) in values {
        // A JSON string is a YAML double-quoted scalar.
        let quoted = Value::String(secret.clone()).to_string();
        let line = format!("{}{key}: {quoted}", " ".repeat(depth));
        let existing = (credentials + 1..block_end(&lines, credentials)).find(|&at| {
            indent(&lines[at]) == depth
                && lines[at]
                    .trim_start()
                    .strip_prefix(key)
                    .is_some_and(|rest| rest.starts_with(':'))
        });
        match existing {
            Some(at) => {
                let value = lines[at].trim_start()[key.len() + 1..].to_owned();
                let more = block_end(&lines, at);
                // Continuation lines of a long value go with it.
                for extra in (at + 1..more).rev() {
                    if is_content(&lines[extra]) {
                        lines.remove(extra);
                    }
                }
                lines[at] = line + trailing_comment(&value);
            }
            None => lines.insert(credentials + 1, line),
        }
        let mut target = &mut expected;
        for segment in path {
            let map = target.as_object_mut().ok_or_else(by_hand)?;
            let entry = map.entry(*segment).or_insert(Value::Null);
            if entry.is_null() {
                *entry = Value::Object(Map::new());
            }
            target = entry;
        }
        target
            .as_object_mut()
            .ok_or_else(by_hand)?
            .insert((*key).to_owned(), Value::String(secret.clone()));
    }

    let mut updated = lines.join(newline);
    updated.push_str(newline);
    // The result must mean exactly the old file plus the new values.
    match parse(&updated) {
        Ok(actual) if actual == expected => Ok(updated),
        _ => Err(by_hand()),
    }
}
