//! Converts the earlier 2.0 `config.toml` into `config.yml`.

use std::fmt::Write;

use toml::{Table, Value};

use super::{ConfigError, HISTORY_CAP, INSTANCE_SLOTS};

#[derive(Debug)]
pub struct Migrated {
    /// Contains the credentials of the source file: never log it.
    pub yaml: String,
    /// Settings that were dropped, for the operator.
    pub notes: Vec<String>,
}

fn invalid(message: &str) -> ConfigError {
    ConfigError::Invalid(vec![message.into()])
}

/// The conversion only. The caller validates the result with
/// [`super::Config::from_yaml_with`] before writing it.
pub fn from_toml_text(text: &str) -> Result<Migrated, ConfigError> {
    let mut document: Table = toml::from_str(text).map_err(|error: toml::de::Error| {
        // The parser's message may quote the file, which holds secrets.
        let start = error.span().map_or(0, |span| span.start);
        let before = text.get(..start).unwrap_or_default();
        ConfigError::Parse {
            line: before.matches('\n').count() + 1,
            column: before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1,
            message: "not valid TOML".into(),
        }
    })?;
    let mut notes = Vec::new();
    if let Some(Value::Table(bot)) = document.get_mut("bot") {
        if let Some(token) = bot.remove("token") {
            bot.insert("bot_token".into(), token);
        }
        if let Some(extra) = bot.remove("extra_tokens") {
            let Value::Array(extra) = extra else {
                return Err(invalid("bot.extra_tokens must be a list"));
            };
            if extra.len() > usize::from(INSTANCE_SLOTS) {
                return Err(invalid("bot.extra_tokens takes at most 9 tokens"));
            }
            for (slot, token) in (1..).zip(extra) {
                if token.as_str().is_none_or(|t| t.trim().is_empty()) {
                    return Err(invalid("bot.extra_tokens must be non-empty strings"));
                }
                bot.insert(format!("instance_{slot}"), token);
            }
        }
        for (key, why) in [
            ("instance_id", "nothing used it"),
            ("display_name", "/about now uses the bot's Discord name"),
        ] {
            if bot.remove(key).is_some() {
                notes.push(format!("bot.{key} was dropped: {why}"));
            }
        }
    }
    if document.remove("emojis").is_some() {
        notes.push("emojis was dropped: run `serenya sync-emojis` instead".into());
    }
    if let Some(Value::Table(limits)) = document.get_mut("limits")
        && let Some(Value::Integer(kept)) = limits.get_mut("history_per_user")
        && *kept > HISTORY_CAP as i64
    {
        *kept = HISTORY_CAP as i64;
        notes.push(format!(
            "limits.history_per_user was lowered to {HISTORY_CAP}: older entries are removed as new ones are recorded"
        ));
    }
    let mut yaml = String::from(
        "# Converted from config.toml. See config.example.yml for what each key does.\n",
    );
    write_table(&mut yaml, &document, 0)?;
    Ok(Migrated { yaml, notes })
}

fn quoted(text: &str) -> String {
    // A JSON string is a YAML double-quoted scalar.
    serde_json::Value::String(text.to_owned()).to_string()
}

fn scalar(value: &Value) -> Result<String, ConfigError> {
    Ok(match value {
        Value::String(s) => quoted(s),
        Value::Integer(n) => n.to_string(),
        Value::Float(n) => n.to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::Array(items) => {
            let items: Result<Vec<_>, _> = items.iter().map(scalar).collect();
            format!("[{}]", items?.join(", "))
        }
        Value::Datetime(_) | Value::Table(_) => {
            return Err(invalid("the file has a value no setting accepts"));
        }
    })
}

fn write_table(out: &mut String, table: &Table, depth: usize) -> Result<(), ConfigError> {
    let pad = " ".repeat(depth * 2);
    for (key, value) in table {
        let key = key.replace('_', "-");
        let plain = !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let key = if plain { key } else { quoted(&key) };
        match value {
            Value::Table(inner) if inner.is_empty() => {
                let _ = writeln!(out, "{pad}{key}: {{}}");
            }
            Value::Table(inner) => {
                let _ = writeln!(out, "{pad}{key}:");
                write_table(out, inner, depth + 1)?;
            }
            other => {
                let _ = writeln!(out, "{pad}{key}: {}", scalar(other)?);
            }
        }
    }
    Ok(())
}
