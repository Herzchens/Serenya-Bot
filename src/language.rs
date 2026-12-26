//! Message catalogs: the text the bot says, kept in `language/<code>.toml`.
//!
//! English and Vietnamese are built in. A catalog found in `bot.language_dir`
//! replaces the messages it defines; the rest stay as built in, or English, so
//! a partial translation works.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use toml_parser::decoder::ScalarKind;
use toml_parser::parser::{Event, EventKind, parse_document};
use toml_parser::{ParseError, Source, Span};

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

fn at_line(source: &str, at: usize, why: &str) -> String {
    let before = source.as_bytes().iter().take(at);
    let line = before.filter(|byte| **byte == b'\n').count() + 1;
    format!("line {line}: {why}")
}

/// Whether `name` was not given yet, neither as a message nor as the table of
/// others, and is in no message either.
fn is_free(messages: &BTreeSet<String>, name: &str) -> bool {
    let inside = format!("{name}.");
    let mut above = name.match_indices('.').map(|(at, _)| &name[..at]);
    let next = messages.range(inside.clone()..).next();
    !messages.contains(name)
        && !above.any(|table| messages.contains(table))
        && !next.is_some_and(|message| message.starts_with(&inside))
}

/// The messages of a file in their order, those in tables by their dotted key.
fn parse(source: &str) -> Result<Vec<(String, String)>, String> {
    let input = Source::new(source);
    let mut events: Vec<Event> = Vec::new();
    let mut fault: Option<ParseError> = None;
    parse_document(&input.lex().into_vec(), &mut events, &mut fault);

    let mut out = Vec::new();
    let (mut messages, mut tables) = (BTreeSet::new(), BTreeSet::new());
    let mut table: Vec<String> = Vec::new();
    let mut key: Vec<String> = Vec::new();
    for event in &events {
        let span = event.span();
        let mut text = String::new();
        let raw = input.get(event);
        match (event.kind(), raw) {
            (EventKind::StdTableOpen, _) => key.clear(),
            (EventKind::StdTableClose, _) => {
                table = std::mem::take(&mut key);
                let name = table.join(".");
                if messages.contains(&name) || !tables.insert(name.clone()) {
                    let why = format!("{name} is there twice");
                    return Err(at_line(source, span.start(), &why));
                }
            }
            (EventKind::SimpleKey, Some(raw)) => {
                raw.decode_key(&mut text, &mut fault);
                key.push(text);
            }
            (EventKind::Scalar, Some(raw)) => {
                let name = [table.as_slice(), &std::mem::take(&mut key)]
                    .concat()
                    .join(".");
                if raw.decode_scalar(&mut text, &mut fault) != ScalarKind::String {
                    let why = format!("{name} must be text");
                    return Err(at_line(source, span.start(), &why));
                }
                if !is_free(&messages, &name) {
                    let why = format!("{name} is there twice");
                    return Err(at_line(source, span.start(), &why));
                }
                messages.insert(name.clone());
                out.push((name, text));
            }
            (EventKind::Whitespace, Some(raw)) => raw.decode_whitespace(&mut fault),
            (EventKind::Comment, Some(raw)) => raw.decode_comment(&mut fault),
            (EventKind::Newline, Some(raw)) => raw.decode_newline(&mut fault),
            (EventKind::KeySep | EventKind::KeyValSep, _) => {}
            // Said by `fault`.
            (EventKind::Error, _) => {}
            _ => return Err(at_line(source, span.start(), "a message must be text")),
        }
        if let Some(fault) = &fault {
            let place = fault.unexpected().or(fault.context());
            let place = place.map_or(span.start(), |place: Span| place.start());
            return Err(at_line(source, place, fault.description()));
        }
    }
    match fault {
        Some(fault) => Err(fault.description().to_owned()),
        None => Ok(out),
    }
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

    /// Applies a catalog file on top of this one. `given` has the messages as
    /// the code fills them in, which a file applied earlier may have reworded.
    fn apply(&mut self, given: &Self, name: &str, source: &str) -> Result<Loaded, LanguageError> {
        let fail = |why: String| LanguageError(format!("{name}: {why}"));
        let mut loaded = Loaded::default();
        for (key, text) in parse(source).map_err(fail)? {
            let Some(original) = given.messages.get(&key) else {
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

    /// What is built in for `code`, if anything is.
    fn built_in(code: &str) -> Result<Option<Self>, LanguageError> {
        let english = Self::english();
        match code {
            "en" => Ok(Some(english)),
            "vi" => {
                let mut catalog = english.clone();
                catalog.apply(&english, "vi.toml", VIETNAMESE)?;
                Ok(Some(catalog))
            }
            _ => Ok(None),
        }
    }

    /// English, then `<dir>/en.toml` (reworded English), then what is built in
    /// for `code`, then `<dir>/<code>.toml`.
    pub fn load(dir: &Path, code: &str) -> Result<(Self, Vec<Loaded>), LanguageError> {
        let english = Self::english();
        let mut catalog = english.clone();
        let mut loaded = Vec::new();
        let mut files = vec!["en"];
        if code != "en" {
            files.push(code);
        }
        for stem in files {
            let built_in = matches!(stem, "en" | "vi");
            if stem == "vi" {
                catalog.apply(&english, "vi.toml", VIETNAMESE)?;
            }
            let path = dir.join(format!("{stem}.toml"));
            match std::fs::read_to_string(&path) {
                Ok(source) => {
                    loaded.push(catalog.apply(&english, &format!("{stem}.toml"), &source)?)
                }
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

struct InUse {
    /// What everyone sees, and those who chose nothing.
    common: Arc<Catalog>,
    dir: PathBuf,
    /// Those people chose, once somebody was answered in them.
    chosen: BTreeMap<String, Arc<Catalog>>,
}

static ACTIVE: LazyLock<RwLock<InUse>> = LazyLock::new(|| {
    RwLock::new(InUse {
        common: Arc::new(Catalog::english()),
        dir: PathBuf::from("language"),
        chosen: BTreeMap::new(),
    })
});

/// A language to speak in. `None` is the common one.
pub type Tongue = Option<Arc<Catalog>>;

tokio::task_local! {
    /// The language of whoever is being answered.
    static SPOKEN: Tongue;
}

/// Loads and installs the language the configuration asks for.
pub fn use_configured(bot: &serenya_store::config::BotConfig) -> Result<(), LanguageError> {
    let (catalog, loaded) = Catalog::load(Path::new(&bot.language_dir), &bot.language)?;
    for file in &loaded {
        if !file.unknown.is_empty() {
            tracing::warn!(keys = ?file.unknown, "language file has keys the bot does not use");
        }
    }
    let common = Arc::new(catalog);
    let mut active = ACTIVE.write().unwrap_or_else(PoisonError::into_inner);
    *active = InUse {
        chosen: BTreeMap::from([(bot.language.clone(), common.clone())]),
        common,
        dir: PathBuf::from(&bot.language_dir),
    };
    Ok(())
}

fn common() -> Arc<Catalog> {
    let active = ACTIVE.read().unwrap_or_else(PoisonError::into_inner);
    active.common.clone()
}

/// The catalog of `code`. With a mistake in the folder it is the one built in,
/// or the common one for a language that only the folder has.
fn chosen(dir: &Path, code: &str, common: &Arc<Catalog>) -> Arc<Catalog> {
    match Catalog::load(dir, code) {
        Ok((catalog, _)) => Arc::new(catalog),
        Err(error) => {
            tracing::warn!(%error, language = code, "cannot use the language files for a language somebody chose");
            match Catalog::built_in(code) {
                Ok(Some(catalog)) => Arc::new(catalog),
                Ok(None) => common.clone(),
                Err(error) => {
                    tracing::error!(%error, language = code, "a built-in language is broken");
                    common.clone()
                }
            }
        }
    }
}

/// The catalog of a language people can choose. It is kept until
/// the configuration is read again.
pub fn named(code: &str) -> Arc<Catalog> {
    let active = ACTIVE.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = active.chosen.get(code) {
        return known.clone();
    }
    drop(active);
    let mut active = ACTIVE.write().unwrap_or_else(PoisonError::into_inner);
    let catalog = chosen(&active.dir, code, &active.common);
    active.chosen.insert(code.to_owned(), catalog.clone());
    catalog
}

/// Runs `work` with its messages in `catalog`, or in the common language.
/// Tasks it spawns speak the common one.
pub async fn speaking<T>(catalog: Tongue, work: impl Future<Output = T>) -> T {
    SPOKEN.scope(catalog, work).await
}

/// [`speaking`] for work that does not wait.
pub fn spoken_in<T>(catalog: Tongue, work: impl FnOnce() -> T) -> T {
    SPOKEN.sync_scope(catalog, work)
}

/// The language of whoever is being answered, if this is an answer.
pub fn spoken() -> Option<Tongue> {
    SPOKEN.try_with(Clone::clone).ok()
}

/// `work` in the language spoken here, for a task of its own.
pub fn carried<T>(work: impl Future<Output = T>) -> impl Future<Output = T> {
    speaking(spoken().flatten(), work)
}

pub fn text(key: &str, args: &[(&str, String)]) -> String {
    let catalog = spoken().flatten().unwrap_or_else(common);
    catalog.render(key, args)
}

#[cfg(test)]
mod tests;
