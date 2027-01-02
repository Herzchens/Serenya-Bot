//! Transport-independent response model. The Discord layer renders it for
//! slash, prefix and component interactions alike.

use std::time::Duration;

/// How long menus and buttons stay usable unless a reply says otherwise.
pub const CONTROL_LIFETIME: Duration = Duration::from_secs(300);

/// Splits the body of a card where a divider belongs.
pub const SEPARATOR: char = '\u{1e}';

/// Discord limits applied at construction time.
pub const DESCRIPTION_LIMIT: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
    /// Nothing is wrong and nothing happened: idle, empty, left.
    Neutral,
    Loading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Success,
    Danger,
    /// Opens the page named by the button's action.
    Link,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    /// Action name interpreted by the pending interaction that owns it.
    pub action: String,
    pub label: String,
    pub style: ButtonStyle,
    pub disabled: bool,
    /// A custom emoji, `<:name:id>`. A button that has one shows it alone.
    pub emoji: Option<String>,
}

impl Button {
    pub fn new(action: impl Into<String>, label: impl Into<String>, style: ButtonStyle) -> Self {
        Self {
            action: action.into(),
            label: label.into(),
            style,
            disabled: false,
            emoji: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub selected: bool,
    pub emoji: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Buttons(Vec<Button>),
    Select {
        action: String,
        placeholder: String,
        choices: Vec<Choice>,
    },
    /// Up to `most` of the choices at once, or none.
    Toggles {
        action: String,
        placeholder: String,
        choices: Vec<Choice>,
        most: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOut {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub tone: Tone,
    pub title: Option<String>,
    pub body: String,
    pub fields: Vec<(String, String)>,
    pub footer: Option<String>,
    pub thumbnail: Option<String>,
    pub rows: Vec<Row>,
    pub file: Option<FileOut>,
    /// Visible to the invoking user only, where the surface supports it.
    pub private: bool,
    /// Overrides [`CONTROL_LIFETIME`] for this reply's menus and buttons.
    pub lifetime: Option<Duration>,
    /// Delete the whole message after this long, where it is not already
    /// visible to one person only.
    pub vanish: Option<Duration>,
    /// A dense panel rendered as an embed rather than a card.
    pub embed: bool,
    /// Replaces the message whose control was used.
    pub in_place: bool,
    /// Said to everybody in a message of its own, next to one that is changed
    /// `in_place`.
    pub aside: Option<Box<Reply>>,
    /// The control that was used has done what it was for: it is switched off
    /// at once instead of being left to expire.
    pub spent: bool,
    /// Asks for one line of text instead of answering.
    pub modal: Option<Modal>,
    /// Bring the Now Playing panel below this answer.
    pub summon: bool,
    /// The session's Now Playing panel: kept current and never expired.
    pub panel: bool,
    /// What such a panel was drawn from.
    pub drawn: Option<Drawn>,
    /// Where the title of an embed leads.
    pub url: Option<String>,
    /// What the message becomes once the work it announces is over.
    pub then: Option<Settling>,
    /// Replaces the card that was shown there before.
    pub place: Option<Place>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Modal {
    pub id: String,
    pub title: String,
    pub label: String,
}

/// Where a message is that several cards in turn are shown in: the channel and
/// the message, once the first was sent. Held while one is on its way.
#[derive(Debug, Clone, Default)]
pub struct Place(pub std::sync::Arc<tokio::sync::Mutex<Option<(u64, u64)>>>);

impl PartialEq for Place {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Place {}

/// Tells whether what a panel shows has changed since it was drawn: sending it
/// takes a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drawn {
    /// The queue entry and which play it is.
    pub play: (u64, u64),
    /// How often the session had changed.
    pub changes: u64,
    /// How often a redraw had been asked for, which covers what a session does
    /// not know of.
    pub redraws: u64,
    /// In the short form. One message cannot have both.
    pub compact: bool,
}

/// A loading card that is edited into its outcome.
#[derive(Debug, Clone)]
pub struct Settling(std::sync::Arc<std::sync::Mutex<Option<Pending>>>);

#[derive(Debug)]
struct Pending {
    outcome: tokio::sync::oneshot::Receiver<bool>,
    done: Reply,
    failed: Reply,
    overtaken: Reply,
}

impl PartialEq for Settling {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Settling {}

/// Under the fifteen minutes for which Discord lets an interaction be edited.
const SETTLE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(600);

impl Settling {
    pub fn new(
        outcome: tokio::sync::oneshot::Receiver<bool>,
        done: Reply,
        failed: Reply,
        overtaken: Reply,
    ) -> Self {
        let pending = Pending {
            outcome,
            done,
            failed,
            overtaken,
        };
        Self(std::sync::Arc::new(std::sync::Mutex::new(Some(pending))))
    }

    /// The card to show once the outcome is known. Answers once.
    pub async fn wait(&self) -> Option<Reply> {
        let pending = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()?;
        let outcome = tokio::time::timeout(SETTLE_DEADLINE, pending.outcome).await;
        Some(match outcome {
            Ok(Ok(true)) => pending.done,
            Ok(Ok(false)) => pending.failed,
            // Skipped or stopped before it was heard, or still not heard when
            // the card can no longer wait.
            Ok(Err(_)) | Err(_) => pending.overtaken,
        })
    }
}

impl Reply {
    fn with(tone: Tone, body: impl Into<String>) -> Self {
        Self {
            tone,
            title: None,
            body: truncate(&body.into(), DESCRIPTION_LIMIT),
            fields: Vec::new(),
            footer: None,
            thumbnail: None,
            rows: Vec::new(),
            file: None,
            private: false,
            lifetime: None,
            vanish: None,
            embed: false,
            in_place: false,
            aside: None,
            spent: false,
            then: None,
            place: None,
            url: None,
            modal: None,
            panel: false,
            drawn: None,
            summon: false,
        }
    }

    pub fn info(body: impl Into<String>) -> Self {
        Self::with(Tone::Info, body)
    }

    pub fn ok(body: impl Into<String>) -> Self {
        Self::with(Tone::Success, body)
    }

    pub fn warn(body: impl Into<String>) -> Self {
        Self::with(Tone::Warning, body)
    }

    pub fn error(body: impl Into<String>) -> Self {
        Self::with(Tone::Error, body).private()
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(truncate(&title.into(), 256));
        self
    }

    pub fn field(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        if self.fields.len() < 25 {
            let value = value.into();
            let value = if value.is_empty() { "-".into() } else { value };
            self.fields
                .push((truncate(&name.into(), 256), truncate(&value, 1024)));
        }
        self
    }

    pub fn footer(mut self, footer: impl Into<String>) -> Self {
        self.footer = Some(truncate(&footer.into(), 2048));
        self
    }

    pub fn thumbnail(mut self, url: Option<String>) -> Self {
        self.thumbnail = url.filter(|u| u.starts_with("https://"));
        self
    }

    pub fn embed(mut self) -> Self {
        self.embed = true;
        self
    }

    pub fn then(mut self, settling: Settling) -> Self {
        self.then = Some(settling);
        self
    }

    pub fn at(mut self, place: Place) -> Self {
        self.place = Some(place);
        self
    }

    pub fn in_place(mut self) -> Self {
        self.in_place = true;
        self
    }

    pub fn aside(mut self, said: Self) -> Self {
        self.aside = Some(Box::new(said));
        self
    }

    /// Uses up the control this answers, unless it achieved nothing.
    pub fn spending(mut self) -> Self {
        self.spent = !matches!(self.tone, Tone::Warning | Tone::Error);
        self
    }

    pub fn toned(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn private(mut self) -> Self {
        self.private = true;
        self
    }

    /// How long this reply's menus and buttons stay usable; `None` when it
    /// has none. Links never stop working.
    pub fn expires_in(&self) -> Option<Duration> {
        let links = |row: &Row| {
            matches!(row, Row::Buttons(buttons)
                if buttons.iter().all(|b| b.style == ButtonStyle::Link))
        };
        (!self.rows.iter().all(links) && !self.panel)
            .then(|| self.lifetime.unwrap_or(CONTROL_LIFETIME))
    }

    pub fn vanishing(mut self, after: Duration) -> Self {
        self.vanish = Some(after);
        self
    }

    pub fn lasting(mut self, lifetime: Duration) -> Self {
        self.lifetime = Some(lifetime);
        self
    }

    pub fn row(mut self, row: Row) -> Self {
        if self.rows.len() < 5 {
            self.rows.push(row);
        }
        self
    }
}

/// `1 track`, `2 tracks`.
pub fn counted(n: u64, noun: &str) -> String {
    let form = if n == 1 { "one" } else { "other" };
    crate::language::text(&format!("count.{noun}.{form}"), &[("n", n.to_string())])
}

/// Truncates on a character boundary with an ellipsis.
pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Neutralises Markdown, mentions and masked links in untrusted metadata.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '*' | '_' | '~' | '`' | '|' | '>' | '[' | ']' | '#'
        ) {
            out.push('\\');
        }
        out.push(c);
        // A zero-width space keeps `@everyone` and `<@id>` inert.
        if c == '@' {
            out.push('\u{200b}');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_titles_cannot_mention_or_format() {
        let escaped = escape("@everyone **x** [a](http://b)");
        assert!(!escaped.contains("@everyone"));
        assert!(escaped.contains("\\*\\*x\\*\\*"));
        assert!(escaped.contains("\\[a\\]"));
    }

    #[test]
    fn limits_are_enforced_on_character_boundaries() {
        let long = "ữ".repeat(5000);
        assert_eq!(Reply::info(long).body.chars().count(), DESCRIPTION_LIMIT);
    }
}
