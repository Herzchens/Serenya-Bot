//! Pure renderers for queue, track and help views.

use std::time::Duration;

use resonare::TrackInfo;

use super::reply::{Reply, escape, truncate};
use crate::commands::registry::{COMMANDS, Group};
use resonare::ProviderId;

use crate::domain::input::format_time;

pub const PAGE_SIZE: usize = 10;

/// The title, or who has the track while only its link is known.
pub fn name(track: &TrackInfo) -> &str {
    if track.title.is_empty() {
        track.provider.display_name()
    } else {
        &track.title
    }
}

/// What Discord takes for an emoji, besides everything from U+1F000 on. A few of
/// them are only one with U+FE0F behind them, or next to other symbols.
const EMOJIS: &str = "©®‼⁉™ℹ↔↕↖↗↘↙↩↪⌚⌛⌨⏏⏩⏪⏫⏬⏭⏮⏯⏰⏱⏲⏳⏸⏹⏺Ⓜ▪▫▶◀◻◼◽◾☀☁☂☃☄☎☑☔☕☘☝☠☢☣☦☪☮☯☸☹☺♀♂♈♉♊♋♌♍♎♏♐♑♒♓♟♠♣♥♦♨♻♾♿⚒⚓⚔⚕⚖⚗⚙⚛⚜⚠⚡⚧⚪⚫⚰⚱⚽⚾⛄⛅⛈⛎⛏⛑⛓⛔⛩⛪⛰⛱⛲⛳⛴⛵⛷⛸⛹⛺⛽✂✅✈✉✊✋✌✍✏✒✔✖✝✡✨✳✴❄❇❌❎❓❔❕❗❣❤➕➖➗➡➰➿⤴⤵⬅⬆⬇⬛⬜⭐⭕〰〽㊗㊙";

fn is_emoji(c: char) -> bool {
    match c {
        '\0'..='\u{a8}' => false,
        // Joins emojis, makes one of a digit, or chooses how one looks.
        '\u{200d}' | '\u{20e3}' | '\u{fe0e}' | '\u{fe0f}' => true,
        '\u{1f000}'..='\u{1faff}' | '\u{e0020}'..='\u{e007f}' => true,
        c => EMOJIS.contains(c),
    }
}

/// `text` without what may not be in the label of a link. In a usual message
/// Discord then shows the whole link as raw text: for an emoji, for an address
/// and for a mention, escaped or not.
fn linkable(text: &str) -> String {
    let text: String = text.chars().filter(|c| !is_emoji(*c)).collect();
    let words = text.split_whitespace().map(|word| {
        let mut word = word.to_owned();
        for (refused, instead) in [
            ("//", "/"),
            ("www.", ""),
            ("discord.", "discord ."),
            ("@everyone", "everyone"),
            ("@here", "here"),
        ] {
            while let Some(at) = word.to_ascii_lowercase().find(refused) {
                word.replace_range(at..at + refused.len(), instead);
            }
        }
        // `:heart:` is an emoji too.
        let names = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+');
        let named = word.char_indices().find_map(|(at, c)| {
            let rest = word[at..].strip_prefix(':').filter(|_| c == ':')?;
            let end = rest.find(|c| !names(c))?;
            let is_name = rest[end..].starts_with(':')
                && rest[..end].contains(|c: char| c.is_ascii_alphabetic());
            is_name.then_some(at + 1 + end)
        });
        if let Some(at) = named {
            word.insert(at, ' ');
        }
        word
    });
    let text = words.collect::<Vec<_>>().join(" ");
    if text.is_empty() { "…".into() } else { text }
}

/// At most `max` characters of `text` for the label of a link. Discord leaves a
/// link as raw text if a bracket in its label, even an escaped one, has no
/// partner or stands inside another pair, or for what [`linkable`] takes out.
pub fn link_label(text: &str, max: usize) -> String {
    let text = truncate(&linkable(text), max);
    let (mut label, mut depth) = (String::with_capacity(text.len() + 2), 0usize);
    for c in text.chars() {
        match c {
            '[' => {
                depth += 1;
                label.push(if depth == 1 { '[' } else { '(' });
            }
            ']' if depth == 0 => {}
            ']' => {
                label.push(if depth == 1 { ']' } else { ')' });
                depth -= 1;
            }
            c => label.push(c),
        }
    }
    label.extend((1..=depth).rev().map(|d| if d == 1 { ']' } else { ')' }));
    escape(&label)
}

pub fn track_line(track: &TrackInfo) -> String {
    let artists = track.artist_line();
    let title = link_label(name(track), 80);
    let by = if artists.is_empty() {
        String::new()
    } else {
        format!(" · {}", link_label(&artists, 60))
    };
    let length = if track.live {
        crate::tr!("info.live")
    } else {
        track.duration.map_or_else(|| "?".to_owned(), format_time)
    };
    format!("{title}{by} `{length}`")
}

/// [`track_line`] with the name linking to the recording's page. Direct links
/// stay unlinked: their addresses can carry access tokens.
pub fn linked_line(track: &TrackInfo) -> String {
    let line = track_line(track);
    let url = track.url.as_str();
    if track.provider == ProviderId::Direct
        || !url.starts_with("https://")
        || url.contains(['>', ' ', '\n'])
    {
        return line;
    }
    match line.rsplit_once(" `") {
        Some((name, length)) => format!("[{name}](<{url}>) `{length}"),
        None => line,
    }
}

/// A match mode and what it does. `None` for a word that is not one.
pub fn match_mode(key: &str) -> Option<String> {
    match key {
        "strict" => Some(crate::tr!("mode.strict")),
        "exact" => Some(crate::tr!("mode.exact")),
        "best" => Some(crate::tr!("mode.best")),
        _ => None,
    }
}

/// Clamps a requested 1-based page to the available range.
pub fn page_bounds(len: usize, page: usize) -> (usize, usize, usize) {
    let pages = len.div_ceil(PAGE_SIZE).max(1);
    let page = page.clamp(1, pages);
    (page, pages, (page - 1) * PAGE_SIZE)
}

/// `31m 52s`, as the specification writes a total or a wait.
pub fn spoken(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m {seconds}s"),
        _ => format!("{hours}h {minutes}m"),
    }
}

/// `[====>-----]`, the fallback where the segment emojis are missing.
pub fn ascii_bar(at: usize, width: usize) -> String {
    let bar: String = (0..width)
        .map(|i| match i.cmp(&at) {
            std::cmp::Ordering::Less => '=',
            std::cmp::Ordering::Equal => '>',
            std::cmp::Ordering::Greater => '-',
        })
        .collect();
    format!("`[{bar}]`")
}

/// What the catalog says about a part of the registry, by its English name.
fn help_text(kind: &str, name: &str) -> String {
    let words = name.split(|c: char| !c.is_ascii_alphanumeric());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    let key = format!("{kind}.{}", words.join("_").to_ascii_lowercase());
    crate::language::text(&key, &[])
}

/// Help generated from the registry.
pub fn help(filter: Option<&str>, prefix: &str) -> Reply {
    let Some(name) = filter.map(|f| f.trim().trim_start_matches('/').to_ascii_lowercase()) else {
        let mut reply = Reply::info(crate::tr!("help.intro", prefix = escape(prefix)))
            .title(crate::tr!("help.title"));
        for group in Group::ALL {
            let names: Vec<String> = COMMANDS
                .iter()
                .filter(|c| c.group == group)
                .map(|c| format!("`{}`", c.path))
                .collect();
            reply = reply.field(help_text("group", group.title()), names.join(" "));
        }
        return reply;
    };
    let matches: Vec<_> = COMMANDS
        .iter()
        .filter(|c| c.path == name || c.root() == name)
        .collect();
    if matches.is_empty() {
        return Reply::error(crate::tr!("help.unknown", name = escape(&name)));
    }
    let mut body = String::new();
    for command in matches {
        body.push_str(&crate::tr!(
            "help.entry",
            syntax = command.syntax(),
            description = help_text("command", command.path),
            permission = help_text("permission", command.permission),
            slash_only = if command.slash_only {
                crate::tr!("help.slash_only")
            } else {
                String::new()
            }
        ));
    }
    Reply::info(body).title(format!("/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_clamp() {
        assert_eq!(page_bounds(0, 5), (1, 1, 0));
        assert_eq!(page_bounds(21, 99), (3, 3, 20));
        assert_eq!(page_bounds(10, 0), (1, 1, 0));
    }

    /// The descriptions that Discord shows are those that help translates.
    #[test]
    fn help_says_in_english_what_the_registry_says() {
        for command in COMMANDS {
            assert_eq!(help_text("command", command.path), command.description);
            assert_eq!(
                help_text("permission", command.permission),
                command.permission
            );
        }
        for group in Group::ALL {
            assert_eq!(help_text("group", group.title()), group.title());
        }
    }

    #[test]
    fn help_covers_registry_within_discord_limits() {
        let reply = help(None, "s.");
        assert_eq!(reply.fields.len(), 13);
        assert!(reply.fields.iter().all(|(_, v)| !v.ends_with('…')));
        let playlist = help(Some("playlist"), "s.");
        assert!(playlist.body.contains("playlist visibility"));
        assert!(!playlist.body.ends_with('…'), "fits the description");
    }

    /// Discord shows the raw text of a link whose label has a bracket without
    /// its partner, or one inside another, escaped or not.
    #[test]
    fn labels_have_no_stray_brackets() {
        for (text, label) in [
            ("Song [Live]", r"Song \[Live\]"),
            ("[Theme for a long name", r"\[Theme for a lo…\]"),
            ("a] b [c]", r"a b \[c\]"),
            ("[a [b] c] [d]", r"\[a (b) c\] \[d\]"),
            ("]][[", r"\[(…)\]"),
            ("bài hát 夜に駆ける", "bài hát 夜に駆ける"),
        ] {
            assert_eq!(link_label(text, 16), label.replace("(…)", "()"), "{text}");
        }
    }

    /// Taken from Discord's own client, which shows the raw text of a link in
    /// a usual message whose label has an emoji, an address or a mention.
    #[test]
    fn labels_have_nothing_that_discord_refuses() {
        for (text, label) in [
            ("Hot TikTok 🎶 Remix ❤️", "Hot TikTok Remix"),
            ("👨‍👩‍👧 1️⃣ 🇻🇳 Song™ ☕", "1 Song"),
            ("★ Lo-fi ♪ 𝗕𝗼𝗹𝗱 夜に駆ける", "★ Lo-fi ♪ 𝗕𝗼𝗹𝗱 夜に駆ける"),
            (
                "https://a.example/b www.c.example",
                "https:/a.example/b c.example",
            ),
            ("Join discord.gg/abc ///x", "Join discord .gg/abc /x"),
            (
                "@everyone @here @Tomorrowland",
                "everyone here @\u{200b}Tomorrowland",
            ),
            ("my :heart: at 1:02:03 :D", "my :heart : at 1:02:03 :D"),
            ("🎶🎶", "…"),
        ] {
            assert_eq!(link_label(text, 60), label, "{text}");
        }
    }

    #[test]
    fn only_public_pages_are_linked() {
        let mut track = TrackInfo::new(
            ProviderId::YouTube,
            "id",
            "https://www.youtube.com/watch?v=abc",
            "Song [Live]",
        );
        assert_eq!(
            linked_line(&track),
            r"[Song \[Live\]](<https://www.youtube.com/watch?v=abc>) `?`"
        );
        track.provider = ProviderId::Direct;
        track.url = "https://host/file.mp3?token=secret".into();
        assert!(!linked_line(&track).contains("secret"));
    }
}
