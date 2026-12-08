//! Pure renderers for queue, track and help views.

use std::time::Duration;

use resonare::TrackInfo;

use super::reply::{Reply, escape, truncate};
use crate::commands::registry::{COMMANDS, Group};
use resonare::ProviderId;

use crate::domain::input::format_time;
use crate::domain::queue::{Entry, Queue};

pub const PAGE_SIZE: usize = 10;

pub fn track_line(track: &TrackInfo) -> String {
    let artists = track.artist_line();
    let title = escape(&truncate(&track.title, 80));
    let by = if artists.is_empty() {
        String::new()
    } else {
        format!(" · {}", escape(&truncate(&artists, 60)))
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

fn entry_line(entry: &Entry) -> String {
    let who = if entry.autoplay {
        crate::tr!("queue.by_autoplay")
    } else {
        format!("<@{}>", entry.owner)
    };
    format!("{} · {who}", track_line(&entry.track))
}

/// Clamps a requested 1-based page to the available range.
pub fn page_bounds(len: usize, page: usize) -> (usize, usize, usize) {
    let pages = len.div_ceil(PAGE_SIZE).max(1);
    let page = page.clamp(1, pages);
    (page, pages, (page - 1) * PAGE_SIZE)
}

pub fn queue(queue: &Queue, page: usize) -> Reply {
    let (page, pages, skip) = page_bounds(queue.len(), page);
    let mut body = String::new();
    match queue.current() {
        Some(current) => body.push_str(&crate::tr!("queue.now", track = entry_line(current))),
        None => body.push_str(&crate::tr!("queue.nothing_playing")),
    }
    for (index, entry) in queue.waiting().enumerate().skip(skip).take(PAGE_SIZE) {
        body.push_str(&format!("`{}.` {}\n", index + 1, entry_line(entry)));
    }
    let total: Duration = queue.waiting().filter_map(|e| e.track.duration).sum();
    Reply::info(body)
        .title(crate::tr!("queue.title"))
        .footer(crate::tr!(
            "queue.footer",
            page = page,
            pages = pages,
            waiting = queue.len(),
            time = format_time(total),
            mode = queue.loop_mode.label()
        ))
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

pub fn progress_bar(position: Duration, duration: Option<Duration>) -> String {
    const WIDTH: usize = 12;
    let Some(duration) = duration.filter(|d| !d.is_zero()) else {
        return crate::tr!("queue.live_position", time = format_time(position));
    };
    let ratio = (position.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0);
    let at = ((ratio * WIDTH as f64) as usize).min(WIDTH - 1);
    let bar = ascii_bar(at, WIDTH);
    format!(
        "{} {bar} {}",
        format_time(position.min(duration)),
        format_time(duration)
    )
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
            reply = reply.field(group.title(), names.join(" "));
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
            description = command.description,
            permission = command.permission,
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

    #[test]
    fn help_covers_registry_within_discord_limits() {
        let reply = help(None, "s.");
        assert_eq!(reply.fields.len(), 13);
        assert!(reply.fields.iter().all(|(_, v)| !v.ends_with('…')));
        let playlist = help(Some("playlist"), "s.");
        assert!(playlist.body.contains("playlist visibility"));
        assert!(!playlist.body.ends_with('…'), "fits the description");
    }

    #[test]
    fn progress() {
        let bar = progress_bar(Duration::from_secs(30), Some(Duration::from_secs(60)));
        assert!(bar.starts_with("0:30") && bar.ends_with("1:00"));
        assert!(progress_bar(Duration::from_secs(1), None).contains("live"));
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
