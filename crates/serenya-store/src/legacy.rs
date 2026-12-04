//! One-time import of the Serenya 1.x `database.yml`.

use std::collections::BTreeMap;

use resonare::{MatchMode, ProviderId};
use rusqlite::{Transaction, params};
use serde::Deserialize;
use url::Url;

use crate::db::{Store, StoreLimits};
use crate::entry::Entry;
use crate::error::{Error, Result};
use crate::types::{Quality, db_id, now_unix};
use crate::{config, guild, playlist, user};

pub const MAX_LEGACY_BYTES: usize = 64 * 1024 * 1024;
const MAX_WARNINGS: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyReport {
    pub guilds: usize,
    pub users: usize,
    pub playlists: usize,
    pub tracks: usize,
    /// Items imported by an earlier run or already configured in 2.0.
    pub skipped_existing: usize,
    /// Anything dropped or changed. Capped; see `suppressed_warnings`.
    pub warnings: Vec<String>,
    pub suppressed_warnings: usize,
}

impl LegacyReport {
    fn warn(&mut self, message: String) {
        if self.warnings.len() < MAX_WARNINGS {
            self.warnings.push(message);
        } else {
            self.suppressed_warnings += 1;
        }
    }
}

// Unknown keys (such as `bot_instances`) are ignored, as in 1.x. Ordered maps
// keep the import deterministic.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Database {
    guild_settings: BTreeMap<String, LegacyGuild>,
    user_settings: BTreeMap<String, LegacyUser>,
    user_playlists: BTreeMap<String, BTreeMap<String, LegacyPlaylist>>,
}

#[derive(Deserialize)]
#[serde(default)]
struct LegacyGuild {
    announce_track: bool,
    total_songs_played: u64,
    total_listening_seconds: u64,
    quality: String,
    prefix: Option<String>,
}

impl Default for LegacyGuild {
    fn default() -> Self {
        Self {
            announce_track: true,
            total_songs_played: 0,
            total_listening_seconds: 0,
            quality: "auto".into(),
            prefix: None,
        }
    }
}

#[derive(Deserialize)]
struct LegacyUser {
    #[serde(default = "balanced")]
    quality: String,
}

fn balanced() -> String {
    "balanced".into()
}

#[derive(Deserialize)]
struct LegacyPlaylist {
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    tracks: Vec<LegacyTrack>,
}

#[derive(Deserialize)]
struct LegacyTrack {
    title: String,
    url: String,
    #[serde(default)]
    duration_secs: Option<u64>,
}

fn parse(yaml: &str) -> Result<Database> {
    if yaml.len() > MAX_LEGACY_BYTES {
        return Err(Error::invalid("legacy database is too large"));
    }
    if yaml.trim().is_empty() {
        return Ok(Database::default());
    }
    // The size is bounded above; the default node budget is meant for untrusted
    // documents and would reject large installations.
    let options = serde_saphyr::options! { budget: None };
    serde_saphyr::from_str_with_options(yaml, options).map_err(|error| {
        let location = error
            .location()
            .map(|l| format!(" (line {}, column {})", l.line(), l.column()))
            .unwrap_or_default();
        Error::invalid(format!("legacy database is not valid{location}"))
    })
}

fn quality(value: &str, owner: &str, report: &mut LegacyReport) -> Option<Quality> {
    match value.trim().to_ascii_lowercase().as_str() {
        "auto" | "" => None,
        "high" => Some(Quality::Quality),
        "balance" => Some(Quality::Balanced),
        "lossless" => {
            report.warn(format!("{owner}: quality `lossless` was mapped to `max`"));
            Some(Quality::Max)
        }
        other => other.parse().ok().or_else(|| {
            report.warn(format!("{owner}: unknown quality was left unset"));
            None
        }),
    }
}

/// Provider and item id from a stored 1.x URL. Only YouTube ids are extracted;
/// other items keep the URL as id and are re-resolved from it.
fn identify(url: &Url) -> (ProviderId, String) {
    use ProviderId as P;
    let host = url.host_str().unwrap_or_default();
    let host = host.strip_prefix("www.").unwrap_or(host);
    let provider = match host {
        "youtube.com" | "m.youtube.com" | "youtu.be" => P::YouTube,
        "music.youtube.com" => P::YouTubeMusic,
        "open.spotify.com" => P::Spotify,
        "soundcloud.com" | "m.soundcloud.com" | "on.soundcloud.com" => P::SoundCloud,
        "music.apple.com" => P::AppleMusic,
        "deezer.com" | "deezer.page.link" | "link.deezer.com" => P::Deezer,
        "music.163.com" => P::NetEase,
        "y.qq.com" => P::QqMusic,
        "bilibili.com" | "m.bilibili.com" | "b23.tv" => P::Bilibili,
        "nicovideo.jp" | "nico.ms" => P::NicoNico,
        "audius.co" => P::Audius,
        "jamendo.com" => P::Jamendo,
        "archive.org" => P::InternetArchive,
        "drive.google.com" => P::GoogleDrive,
        _ => P::Direct,
    };
    let video = match provider {
        P::YouTube | P::YouTubeMusic => {
            let from_query = url
                .query_pairs()
                .find(|(name, _)| name == "v")
                .map(|(_, value)| value.into_owned());
            let from_path = || {
                let mut segments = url.path_segments()?;
                let first = segments.next()?;
                if host == "youtu.be" {
                    Some(first.to_owned())
                } else if matches!(first, "shorts" | "live" | "embed") {
                    segments.next().map(str::to_owned)
                } else {
                    None
                }
            };
            from_query.or_else(from_path).filter(|id| !id.is_empty())
        }
        _ => None,
    };
    (provider, video.unwrap_or_else(|| url.as_str().to_owned()))
}

fn convert(track: LegacyTrack) -> Result<Entry> {
    let LegacyTrack {
        title,
        url,
        duration_secs,
    } = track;
    let search = url
        .strip_prefix("ytsearch1:")
        .or_else(|| url.strip_prefix("ytsearch:"));
    let (provider, item, url, artists) = if let Some(query) = search {
        // 1.x stored Spotify items as "Artist - Title" searches.
        let artists = query
            .strip_suffix(&format!(" - {title}"))
            .map(|artist| vec![artist.to_owned()])
            .unwrap_or_default();
        let url = format!("search:{query}");
        (ProviderId::YouTube, url.clone(), url, artists)
    } else {
        let parsed = Url::parse(&url).map_err(|_| Error::invalid("not a URL"))?;
        let (provider, item) = identify(&parsed);
        (provider, item, url, Vec::new())
    };
    let entry = Entry {
        provider,
        provider_item_id: item,
        url,
        title,
        artists,
        album: None,
        duration_ms: duration_secs.and_then(|s| s.checked_mul(1000)),
        isrc: None,
        match_mode: MatchMode::Exact,
    };
    entry.validate()?;
    Ok(entry)
}

fn imported(tx: &Transaction<'_>, item: &str) -> Result<bool> {
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM legacy_imports WHERE item = ?1",
        [item],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn mark(tx: &Transaction<'_>, item: &str) -> Result<()> {
    tx.execute("INSERT INTO legacy_imports (item) VALUES (?1)", [item])?;
    Ok(())
}

fn snowflake(key: &str, section: &str, report: &mut LegacyReport) -> Option<u64> {
    let id = key.parse().ok().filter(|id| *id != 0);
    if id.is_none() {
        report.warn(format!("{section}: skipped an entry with a non-numeric id"));
    }
    id
}

fn import_guilds(
    tx: &Transaction<'_>,
    guilds: BTreeMap<String, LegacyGuild>,
    report: &mut LegacyReport,
) -> Result<()> {
    for (key, legacy) in guilds {
        let Some(id) = snowflake(&key, "guild_settings", report) else {
            continue;
        };
        let item = format!("guild:{id}");
        if imported(tx, &item)? || guild::load(tx, id)?.is_some() {
            report.skipped_existing += 1;
            continue;
        }
        let mut prefix = legacy.prefix;
        if prefix
            .as_deref()
            .is_some_and(|p| config::validate_prefix(p).is_err())
        {
            report.warn(format!("guild {id}: invalid prefix was not imported"));
            prefix = None;
        }
        let settings = guild::GuildSettings {
            prefix,
            announce: legacy.announce_track,
            default_quality: quality(&legacy.quality, &format!("guild {id}"), report),
            ..Default::default()
        };
        guild::save(tx, id, &settings)?;
        tx.execute(
            "UPDATE guild_settings SET songs_played = ?2, listening_seconds = ?3
             WHERE guild_id = ?1",
            params![
                db_id(id),
                i64::try_from(legacy.total_songs_played).unwrap_or(i64::MAX),
                i64::try_from(legacy.total_listening_seconds).unwrap_or(i64::MAX),
            ],
        )?;
        mark(tx, &item)?;
        report.guilds += 1;
    }
    Ok(())
}

fn import_users(
    tx: &Transaction<'_>,
    users: BTreeMap<String, LegacyUser>,
    report: &mut LegacyReport,
) -> Result<()> {
    for (key, legacy) in users {
        let Some(id) = snowflake(&key, "user_settings", report) else {
            continue;
        };
        let item = format!("user:{id}");
        if imported(tx, &item)? || user::load(tx, id)?.is_some() {
            report.skipped_existing += 1;
            continue;
        }
        let settings = user::UserSettings {
            quality: quality(&legacy.quality, &format!("user {id}"), report),
            ..Default::default()
        };
        user::save(tx, id, &settings)?;
        mark(tx, &item)?;
        report.users += 1;
    }
    Ok(())
}

/// 1.x names were case-sensitive; collisions get a numbered suffix.
fn free_name(
    tx: &Transaction<'_>,
    owner: u64,
    name: &str,
    limits: &StoreLimits,
) -> Result<Option<String>> {
    if !playlist::name_taken(tx, owner, name)? {
        return Ok(Some(name.to_owned()));
    }
    for number in 2..100 {
        let suffix = format!(" ({number})");
        let room = limits.playlist_name_max.saturating_sub(suffix.len());
        let base: String = name.chars().take(room).collect();
        let candidate = format!("{}{suffix}", base.trim_end());
        if !playlist::name_taken(tx, owner, &candidate)? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

fn unix_time(tx: &Transaction<'_>, rfc3339: &str) -> Result<Option<i64>> {
    Ok(tx.query_row("SELECT unixepoch(?1)", [rfc3339], |row| row.get(0))?)
}

fn import_playlists(
    tx: &Transaction<'_>,
    limits: &StoreLimits,
    users: BTreeMap<String, BTreeMap<String, LegacyPlaylist>>,
    report: &mut LegacyReport,
) -> Result<()> {
    for (key, playlists) in users {
        let Some(owner) = snowflake(&key, "user_playlists", report) else {
            continue;
        };
        for (name, legacy) in playlists {
            let item = format!("playlist:{owner}:{name}");
            if imported(tx, &item)? {
                report.skipped_existing += 1;
                continue;
            }
            let label = format!("user {owner}, playlist {name:?}");
            // Skipped playlists are not marked, so a later run can take them.
            let Ok(clean) = playlist::clean_name(&name, limits) else {
                report.warn(format!("{label}: skipped, name is not allowed"));
                continue;
            };
            if legacy.tracks.len() > limits.max_playlist_entries {
                report.warn(format!("{label}: skipped, more tracks than the host limit"));
                continue;
            }
            if playlist::normal_count(tx, owner)? >= limits.max_playlists_per_user {
                report.warn(format!("{label}: skipped, playlist limit reached"));
                continue;
            }
            let Some(free) = free_name(tx, owner, &clean, limits)? else {
                report.warn(format!("{label}: skipped, no free name"));
                continue;
            };
            if free != name {
                report.warn(format!("{label}: imported as {free:?}"));
            }
            let mut entries = Vec::with_capacity(legacy.tracks.len());
            for (index, track) in legacy.tracks.into_iter().enumerate() {
                match convert(track) {
                    Ok(entry) => entries.push(entry),
                    Err(error) => {
                        report.warn(format!("{label}: track {} dropped: {error}", index + 1));
                    }
                }
            }
            let created = unix_time(tx, &legacy.created_at)?.unwrap_or_else(now_unix);
            let updated = unix_time(tx, &legacy.updated_at)?.unwrap_or(created);
            playlist::create(tx, limits, owner, &free, &entries, (created, updated))?;
            mark(tx, &item)?;
            report.playlists += 1;
            report.tracks += entries.len();
        }
    }
    Ok(())
}

impl Store {
    /// Imports the text of a 1.x `database.yml` in one transaction. Running it
    /// again imports only what was not imported before, even if an imported
    /// playlist has since been renamed or deleted. Existing 2.0 settings are
    /// never overwritten.
    pub async fn import_legacy_database(&self, yaml: &str) -> Result<LegacyReport> {
        let database = parse(yaml)?;
        let limits = self.limits;
        self.write(move |tx| {
            let mut report = LegacyReport::default();
            import_guilds(tx, database.guild_settings, &mut report)?;
            import_users(tx, database.user_settings, &mut report)?;
            import_playlists(tx, &limits, database.user_playlists, &mut report)?;
            Ok(report)
        })
        .await
    }
}
