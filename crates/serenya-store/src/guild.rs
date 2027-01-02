//! Per-guild settings and play statistics.

use rusqlite::{OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::config::validate_prefix;
use crate::db::{Store, StoreLimits};
use crate::entry::Entry;
use crate::error::{Error, Result};
use crate::types::{Quality, db_i64, db_id, db_u64};

const MAX_CHANNELS: usize = 500;

/// `None` means "use the host default".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuildSettings {
    pub prefix: Option<String>,
    pub announce: bool,
    /// Share of eligible listeners needed to skip, 1..=100.
    pub vote_ratio_percent: Option<u8>,
    /// Empty means every text channel.
    pub allowed_text_channels: Vec<u64>,
    pub queue_limit: Option<u32>,
    pub idle_timeout_seconds: Option<u64>,
    pub empty_hold_seconds: Option<u64>,
    pub default_quality: Option<Quality>,
    pub default_autoplay: bool,
    /// Leaves out what is not music in YouTube videos.
    pub skip_segments: bool,
    /// Tells now and then what else the bot can do.
    pub hints: bool,
    /// The player panel in its short form.
    pub compact_panel: bool,
}

impl Default for GuildSettings {
    fn default() -> Self {
        Self {
            prefix: None,
            announce: true,
            vote_ratio_percent: None,
            allowed_text_channels: Vec::new(),
            queue_limit: None,
            idle_timeout_seconds: None,
            empty_hold_seconds: None,
            default_quality: None,
            default_autoplay: false,
            skip_segments: true,
            hints: true,
            compact_panel: false,
        }
    }
}

impl GuildSettings {
    /// The override, never above the current host bound.
    pub fn effective_queue_limit(&self, limits: &StoreLimits) -> u32 {
        self.queue_limit
            .map_or(limits.max_queue_size, |v| v.min(limits.max_queue_size))
    }

    pub fn effective_idle_timeout_seconds(&self, limits: &StoreLimits) -> u64 {
        let host = limits.idle_timeout_seconds;
        self.idle_timeout_seconds.map_or(host, |v| v.min(host))
    }

    pub fn effective_empty_hold_seconds(&self, limits: &StoreLimits) -> u64 {
        let host = limits.empty_channel_hold_seconds;
        self.empty_hold_seconds.map_or(host, |v| v.min(host))
    }

    /// Validates the fields that differ from `old`, so that a host lowering a
    /// bound does not block unrelated changes.
    fn validate_change(&self, old: &Self, limits: &StoreLimits) -> Result<()> {
        if self.prefix != old.prefix
            && let Some(prefix) = &self.prefix
        {
            validate_prefix(prefix).map_err(Error::invalid)?;
        }
        if self.vote_ratio_percent != old.vote_ratio_percent
            && self
                .vote_ratio_percent
                .is_some_and(|v| !(1..=100).contains(&v))
        {
            return Err(Error::invalid("vote ratio must be within 1..=100 percent"));
        }
        if self.allowed_text_channels != old.allowed_text_channels
            && (self.allowed_text_channels.len() > MAX_CHANNELS
                || self.allowed_text_channels.contains(&0))
        {
            return Err(Error::invalid("too many or invalid text channels"));
        }
        if self.queue_limit != old.queue_limit
            && self
                .queue_limit
                .is_some_and(|v| v == 0 || v > limits.max_queue_size)
        {
            return Err(Error::invalid(format!(
                "queue limit must be within 1..={}",
                limits.max_queue_size
            )));
        }
        for (name, value, previous, max) in [
            (
                "idle timeout",
                self.idle_timeout_seconds,
                old.idle_timeout_seconds,
                limits.idle_timeout_seconds,
            ),
            (
                "empty-channel hold",
                self.empty_hold_seconds,
                old.empty_hold_seconds,
                limits.empty_channel_hold_seconds,
            ),
        ] {
            if value != previous && value.is_some_and(|v| v == 0 || v > max) {
                return Err(Error::invalid(format!("{name} must be within 1..={max}s")));
            }
        }
        Ok(())
    }
}

/// Lifetime counters, kept when settings are reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GuildStats {
    pub songs_played: u64,
    pub listening_seconds: u64,
}

const COLUMNS: &str = "prefix, announce, vote_ratio_percent, \
    allowed_text_channels, queue_limit, idle_timeout_seconds, empty_hold_seconds, \
    default_quality, default_autoplay, skip_segments, hints, compact_panel";

fn from_row(row: &Row<'_>) -> Result<GuildSettings> {
    let channels: String = row.get(3)?;
    let quality: Option<String> = row.get(7)?;
    let seconds = |index: usize| -> Result<Option<u64>> {
        row.get::<_, Option<i64>>(index)?
            .map(|v| db_u64(v, "timeout"))
            .transpose()
    };
    Ok(GuildSettings {
        prefix: row.get(0)?,
        announce: row.get(1)?,
        vote_ratio_percent: row.get(2)?,
        allowed_text_channels: serde_json::from_str(&channels)
            .map_err(|_| Error::Corrupt("text channel list".into()))?,
        queue_limit: row.get(4)?,
        idle_timeout_seconds: seconds(5)?,
        empty_hold_seconds: seconds(6)?,
        default_quality: quality
            .map(|q| {
                q.parse()
                    .map_err(|_| Error::Corrupt("quality preset".into()))
            })
            .transpose()?,
        default_autoplay: row.get(8)?,
        skip_segments: row.get(9)?,
        hints: row.get(10)?,
        compact_panel: row.get(11)?,
    })
}

pub(crate) fn load(tx: &Transaction<'_>, guild_id: u64) -> Result<Option<GuildSettings>> {
    let sql = format!("SELECT {COLUMNS} FROM guild_settings WHERE guild_id = ?1");
    tx.query_row(&sql, [db_id(guild_id)], |row| Ok(from_row(row)))
        .optional()?
        .transpose()
}

/// An upsert, so the statistics columns are kept.
pub(crate) fn save(tx: &Transaction<'_>, guild_id: u64, s: &GuildSettings) -> Result<()> {
    let channels = serde_json::to_string(&s.allowed_text_channels)
        .map_err(|_| Error::invalid("text channel list cannot be encoded"))?;
    let idle = s
        .idle_timeout_seconds
        .map(|v| db_i64(v, "idle timeout"))
        .transpose()?;
    let hold = s
        .empty_hold_seconds
        .map(|v| db_i64(v, "empty-channel hold"))
        .transpose()?;
    tx.execute(
        &format!(
            "INSERT INTO guild_settings (guild_id, {COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT (guild_id) DO UPDATE SET
                 prefix = ?2, announce = ?3, vote_ratio_percent = ?4,
                 allowed_text_channels = ?5, queue_limit = ?6, idle_timeout_seconds = ?7,
                 empty_hold_seconds = ?8, default_quality = ?9, default_autoplay = ?10,
                 skip_segments = ?11, hints = ?12, compact_panel = ?13"
        ),
        params![
            db_id(guild_id),
            s.prefix,
            s.announce,
            s.vote_ratio_percent,
            channels,
            s.queue_limit,
            idle,
            hold,
            s.default_quality.map(Quality::key),
            s.default_autoplay,
            s.skip_segments,
            s.hints,
            s.compact_panel,
        ],
    )?;
    Ok(())
}

/// Whether 24/7 mode is on from when it was a setting of the whole server, and
/// no account has taken it over.
fn is_unclaimed(tx: &Transaction<'_>, guild: i64) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM guild_settings WHERE guild_id = ?1 AND stay_247 = 1)";
    Ok(tx.query_row(sql, [guild], |row| row.get(0))?)
}

/// `key` is the account and the server.
fn save_stay_mode(tx: &Transaction<'_>, key: (i64, i64), on: bool) -> Result<()> {
    tx.execute(
        "UPDATE guild_settings SET stay_247 = 0 WHERE guild_id = ?1 AND stay_247 = 1",
        [key.1],
    )?;
    let sql = if on {
        "INSERT OR IGNORE INTO stay_modes (application_id, guild_id) VALUES (?1, ?2)"
    } else {
        "DELETE FROM stay_modes WHERE application_id = ?1 AND guild_id = ?2"
    };
    tx.execute(sql, key)?;
    Ok(())
}

/// A broadcast that goes on after a restart, and who asked for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Station {
    pub user: u64,
    pub entry: Entry,
}

/// A voice channel the bot does not leave, and where it posts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stay {
    pub guild: u64,
    pub channel: u64,
    pub text_channel: u64,
    pub station: Option<Station>,
    /// Percent.
    pub volume: u16,
}

impl Store {
    /// Defaults when the guild has never been configured.
    pub async fn guild_settings(&self, guild_id: u64) -> Result<GuildSettings> {
        self.known(&self.guilds, guild_id, load).await
    }

    /// Atomic read-modify-write. Only changed fields are validated.
    pub async fn update_guild_settings<F>(&self, guild_id: u64, change: F) -> Result<GuildSettings>
    where
        F: FnOnce(&mut GuildSettings) + Send + 'static,
    {
        let limits = self.limits;
        self.change_known(&self.guilds, guild_id, "FULL", move |tx| {
            let old = load(tx, guild_id)?.unwrap_or_default();
            let mut new = old.clone();
            change(&mut new);
            new.allowed_text_channels.sort_unstable();
            new.allowed_text_channels.dedup();
            new.validate_change(&old, &limits)?;
            save(tx, guild_id, &new)?;
            Ok(new)
        })
        .await
    }

    /// Restores default settings; statistics are kept.
    pub async fn reset_guild_settings(&self, guild_id: u64) -> Result<()> {
        self.change_known(&self.guilds, guild_id, "FULL", move |tx| {
            let settings = GuildSettings::default();
            save(tx, guild_id, &settings)?;
            Ok(settings)
        })
        .await?;
        Ok(())
    }

    /// Whether the account `application` has 24/7 mode in `guild`.
    pub async fn stay_mode(&self, application: u64, guild: u64) -> Result<bool> {
        let key = (db_id(application), db_id(guild));
        let (own, unclaimed) = self
            .read(move |tx| {
                let own = "SELECT EXISTS (SELECT 1 FROM stay_modes
                           WHERE application_id = ?1 AND guild_id = ?2)";
                Ok((
                    tx.query_row(own, key, |row| row.get(0))?,
                    is_unclaimed(tx, key.1)?,
                ))
            })
            .await?;
        if own || !unclaimed {
            return Ok(own);
        }
        self.write(move |tx| {
            // Another account may have been faster.
            let unclaimed = is_unclaimed(tx, key.1)?;
            if unclaimed {
                save_stay_mode(tx, key, true)?;
            }
            Ok(unclaimed)
        })
        .await
    }

    pub async fn set_stay_mode(&self, application: u64, guild: u64, on: bool) -> Result<()> {
        self.write(move |tx| save_stay_mode(tx, (db_id(application), db_id(guild)), on))
            .await
    }

    /// Remembers where the account `application` stays. Without a text channel
    /// only a place it already has changes.
    pub async fn set_stay(
        &self,
        application: u64,
        guild: u64,
        channel: u64,
        text_channel: Option<u64>,
    ) -> Result<()> {
        self.write(move |tx| {
            let key = (db_id(application), db_id(guild), db_id(channel));
            match text_channel {
                Some(text) => tx.execute(
                    "INSERT INTO stays (application_id, guild_id, channel_id, text_channel_id)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT DO UPDATE SET channel_id = ?3, text_channel_id = ?4",
                    (key.0, key.1, key.2, db_id(text)),
                )?,
                None => tx.execute(
                    "UPDATE stays SET channel_id = ?3
                     WHERE application_id = ?1 AND guild_id = ?2",
                    key,
                )?,
            };
            Ok(())
        })
        .await
    }

    /// Remembers what `application` broadcasts where it stays in `guild`; if it
    /// stays nowhere there, nothing. One that cannot be kept still replaces the
    /// one before.
    pub async fn set_station(
        &self,
        application: u64,
        guild: u64,
        station: Option<Station>,
    ) -> Result<()> {
        let (kept, refused) = match station {
            Some(station) => match station.entry.validate() {
                Ok(()) => (Some(station), Ok(())),
                Err(error) => (None, Err(error)),
            },
            None => (None, Ok(())),
        };
        let kept = kept
            .map(|station| serde_json::to_string(&station))
            .transpose()
            .map_err(|_| Error::invalid("station cannot be encoded"))?;
        self.write(move |tx| {
            tx.execute(
                "UPDATE stays SET station = ?3 WHERE application_id = ?1 AND guild_id = ?2",
                (db_id(application), db_id(guild), kept),
            )?;
            Ok(())
        })
        .await?;
        refused
    }

    /// Remembers how loud `application` plays where it stays in `guild`; if it
    /// stays nowhere there, nothing.
    pub async fn set_stay_volume(&self, application: u64, guild: u64, percent: u16) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "UPDATE stays SET volume = ?3 WHERE application_id = ?1 AND guild_id = ?2",
                (db_id(application), db_id(guild), percent),
            )?;
            Ok(())
        })
        .await
    }

    pub async fn clear_stay(&self, application: u64, guild: u64) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "DELETE FROM stays WHERE application_id = ?1 AND guild_id = ?2",
                (db_id(application), db_id(guild)),
            )?;
            Ok(())
        })
        .await
    }

    /// Where `application` stays, in the guilds where it has 24/7 mode.
    pub async fn stays(&self, application: u64) -> Result<Vec<Stay>> {
        self.read(move |tx| {
            let mut statement = tx.prepare(
                "SELECT guild_id, channel_id, text_channel_id, station, volume
                 FROM stays JOIN stay_modes USING (application_id, guild_id)
                 WHERE application_id = ?1",
            )?;
            let id = |row: &rusqlite::Row<'_>, at| row.get::<_, i64>(at).map(i64::cast_unsigned);
            let mut rows = statement.query([db_id(application)])?;
            let mut stays = Vec::new();
            while let Some(row) = rows.next()? {
                let station: Option<String> = row.get(3)?;
                stays.push(Stay {
                    guild: id(row, 0)?,
                    channel: id(row, 1)?,
                    text_channel: id(row, 2)?,
                    station: station
                        .map(|station| serde_json::from_str(&station))
                        .transpose()
                        .map_err(|_| Error::Corrupt("station".into()))?,
                    volume: row.get(4)?,
                });
            }
            Ok(stays)
        })
        .await
    }

    pub async fn guild_stats(&self, guild_id: u64) -> Result<GuildStats> {
        self.read(move |tx| {
            let row = tx
                .query_row(
                    "SELECT songs_played, listening_seconds FROM guild_settings
                     WHERE guild_id = ?1",
                    [db_id(guild_id)],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()?;
            let (songs, seconds) = row.unwrap_or_default();
            Ok(GuildStats {
                songs_played: db_u64(songs, "song count")?,
                listening_seconds: db_u64(seconds, "listening time")?,
            })
        })
        .await
    }

    /// Adds to the counters, saturating at `i64::MAX`.
    pub async fn add_guild_stats(&self, guild_id: u64, add: GuildStats) -> Result<()> {
        let songs = i64::try_from(add.songs_played).unwrap_or(i64::MAX);
        let seconds = i64::try_from(add.listening_seconds).unwrap_or(i64::MAX);
        self.write_soon(move |tx| {
            tx.execute(
                "INSERT INTO guild_settings (guild_id, songs_played, listening_seconds)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (guild_id) DO UPDATE SET
                     songs_played = songs_played
                         + min(?2, 9223372036854775807 - songs_played),
                     listening_seconds = listening_seconds
                         + min(?3, 9223372036854775807 - listening_seconds)",
                params![db_id(guild_id), songs, seconds],
            )?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StoreLimits;

    #[tokio::test]
    async fn the_first_account_that_looks_takes_over_the_mode_of_a_server() {
        let store = Store::open_in_memory(StoreLimits::default()).await.unwrap();
        store
            .write(|tx| {
                let sql = "INSERT INTO guild_settings (guild_id, stay_247) VALUES (1, 1), (2, 1)";
                Ok(tx.execute(sql, [])?)
            })
            .await
            .unwrap();
        assert!(store.stay_mode(7, 1).await.unwrap());
        assert!(!store.stay_mode(8, 1).await.unwrap());
        assert!(store.stay_mode(7, 1).await.unwrap());
        // Switched off before anybody looked, it is off for all.
        store.set_stay_mode(8, 2, false).await.unwrap();
        assert!(!store.stay_mode(7, 2).await.unwrap());
    }
}
