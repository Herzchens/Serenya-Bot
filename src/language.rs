//! Message catalogs: the text the bot says, kept in `language/<code>.toml`.
//!
//! English and Vietnamese are built in. A catalog found in `bot.language_dir`
//! replaces the messages it defines; the rest stay as built in, or English, so
//! a partial translation works.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, LazyLock, RwLock};

use toml_edit::{DocumentMut, Item};

const ENGLISH: &str = include_str!("../language/en.toml");
const VIETNAMESE: &str = include_str!("../language/vi.toml");

/// Looks a message up and fills in its `{placeholders}`.
#[macro_export]
macro_rules! tr {
    ($key:literal) => {
        $crate::language::text($key, &[])
    };
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::language::text($key, &[$((stringify!($name), $value.to_string())),+])
    };
}

#[derive(Debug, PartialEq, Eq)]
pub struct LanguageError(String);

impl fmt::Display for LanguageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LanguageError {}

/// The messages in force, by key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog {
    messages: BTreeMap<String, String>,
}

/// What a catalog file changed, for the log.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    pub replaced: usize,
    /// Keys the bot does not use.
    pub unknown: Vec<String>,
}

fn flatten(
    prefix: &str,
    table: &toml_edit::Table,
    out: &mut Vec<(String, String)>,
) -> Result<(), String> {
    for (name, item) in table {
        let key = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}.{name}")
        };
        match item {
            Item::Value(value) => match value.as_str() {
                Some(text) => out.push((key, text.to_owned())),
                None => return Err(format!("{key} must be text")),
            },
            Item::Table(inner) => flatten(&key, inner, out)?,
            _ => return Err(format!("{key} must be text")),
        }
    }
    Ok(())
}

fn parse(source: &str) -> Result<Vec<(String, String)>, String> {
    let document: DocumentMut = source.parse().map_err(|e| format!("{e}"))?;
    let mut out = Vec::new();
    flatten("", document.as_table(), &mut out)?;
    Ok(out)
}

/// The `{names}` in a template; `{{` and `}}` are literal braces.
fn placeholders(template: &str) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
            }
            '{' => {
                let name: String = chars.by_ref().take_while(|&c| c != '}').collect();
                if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    return Err(format!("bad placeholder in \"{template}\""));
                }
                names.insert(name);
            }
            '}' => return Err(format!("unmatched }} in \"{template}\"")),
            _ => {}
        }
    }
    Ok(names)
}

impl Catalog {
    /// The built-in English catalog.
    pub fn english() -> Self {
        let messages = parse(ENGLISH)
            .expect("the built-in catalog parses")
            .into_iter()
            .collect();
        Self { messages }
    }

    /// Applies a catalog file on top of this one.
    pub fn apply(&mut self, name: &str, source: &str) -> Result<Loaded, LanguageError> {
        let fail = |why: String| LanguageError(format!("{name}: {why}"));
        let mut loaded = Loaded::default();
        for (key, text) in parse(source).map_err(fail)? {
            let Some(original) = self.messages.get(&key) else {
                loaded.unknown.push(key);
                continue;
            };
            let wanted = placeholders(original).map_err(fail)?;
            let found = placeholders(&text).map_err(|why| fail(format!("{key}: {why}")))?;
            if let Some(extra) = found.difference(&wanted).next() {
                return Err(fail(format!(
                    "{key} uses {{{extra}}}, which the message does not provide"
                )));
            }
            self.messages.insert(key, text);
            loaded.replaced += 1;
        }
        Ok(loaded)
    }

    /// English, then `<dir>/en.toml` (reworded English), then what is built in
    /// for `code`, then `<dir>/<code>.toml`.
    pub fn load(dir: &Path, code: &str) -> Result<(Self, Vec<Loaded>), LanguageError> {
        let mut catalog = Self::english();
        let mut loaded = Vec::new();
        let mut files = vec!["en"];
        if code != "en" {
            files.push(code);
        }
        for stem in files {
            let built_in = matches!(stem, "en" | "vi");
            if stem == "vi" {
                catalog.apply("vi.toml", VIETNAMESE)?;
            }
            let path = dir.join(format!("{stem}.toml"));
            match std::fs::read_to_string(&path) {
                Ok(source) => loaded.push(catalog.apply(&format!("{stem}.toml"), &source)?),
                Err(e) if built_in && e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(LanguageError(format!(
                        "cannot read {}: {e}",
                        path.display()
                    )));
                }
            }
        }
        Ok((catalog, loaded))
    }

    pub fn contains(&self, key: &str) -> bool {
        self.messages.contains_key(key)
    }

    pub fn render(&self, key: &str, args: &[(&str, String)]) -> String {
        let Some(template) = self.messages.get(key) else {
            return key.to_owned();
        };
        let mut out = String::with_capacity(template.len() + 16);
        let mut chars = template.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' if chars.peek() == Some(&'{') => {
                    chars.next();
                    out.push('{');
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                    out.push('}');
                }
                '{' => {
                    let name: String = chars.by_ref().take_while(|&c| c != '}').collect();
                    match args.iter().find(|(n, _)| *n == name) {
                        Some((_, value)) => out.push_str(value),
                        None => out.push_str(&format!("{{{name}}}")),
                    }
                }
                _ => out.push(c),
            }
        }
        out
    }
}

static ACTIVE: LazyLock<RwLock<Arc<Catalog>>> =
    LazyLock::new(|| RwLock::new(Arc::new(Catalog::english())));

/// Loads and installs the language the configuration asks for.
pub fn use_configured(bot: &serenya_store::config::BotConfig) -> Result<(), LanguageError> {
    let (catalog, loaded) = Catalog::load(Path::new(&bot.language_dir), &bot.language)?;
    for file in &loaded {
        if !file.unknown.is_empty() {
            tracing::warn!(keys = ?file.unknown, "language file has keys the bot does not use");
        }
    }
    install(catalog);
    Ok(())
}

/// Makes a catalog the one every message comes from.
pub fn install(catalog: Catalog) {
    *ACTIVE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(catalog);
}

pub fn text(key: &str, args: &[(&str, String)]) -> String {
    let catalog = ACTIVE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    catalog.render(key, args)
}

#[cfg(test)]
mod tests;
