//! Per-user preferences.

use resonare::{MatchMode, ProviderId};
use rusqlite::{OptionalExtension, Row, Transaction, params};

use crate::db::Store;
use crate::entry::{match_mode_from_key, match_mode_key, provider_from_key};
use crate::error::{Error, Result};
use crate::types::{LyricsFormat, Quality, db_id};

const MAX_PROFILE_BYTES: usize = 16 * 1024;

/// `None` means "no preference".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSettings {
    pub ui_language: Option<String>,
    /// Preferred original vocal language, e.g. `ja` or `yue`.
    pub vocal_language: Option<String>,
    pub provider: Option<ProviderId>,
    pub match_mode: MatchMode,
    /// Opaque JSON owned by the DSP layer.
    pub filter_profile: Option<String>,
    pub history_enabled: bool,
    pub lyrics_format: LyricsFormat,
    pub quality: Option<Quality>,
    pub autoplay: Option<bool>,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            ui_language: None,
            vocal_language: None,
            provider: None,
            match_mode: MatchMode::default(),
            filter_profile: None,
            history_enabled: true,
            lyrics_format: LyricsFormat::default(),
            quality: None,
            autoplay: None,
        }
    }
}

impl UserSettings {
    fn validate(&self) -> Result<()> {
        for language in [&self.ui_language, &self.vocal_language]
            .into_iter()
            .flatten()
        {
            if !(2..=35).contains(&language.len())
                || !language
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Err(Error::invalid("language must be a language code"));
            }
        }
        if let Some(profile) = &self.filter_profile {
            if profile.len() > MAX_PROFILE_BYTES {
                return Err(Error::invalid("filter profile is too large"));
            }
            serde_json::from_str::<serde::de::IgnoredAny>(profile)
                .map_err(|_| Error::invalid("filter profile is not valid JSON"))?;
        }
        Ok(())
    }
}

const COLUMNS: &str = "ui_language, vocal_language, provider, match_mode, filter_profile, \
    history_enabled, lyrics_format, quality, autoplay";

fn from_row(row: &Row<'_>) -> Result<UserSettings> {
    let provider: Option<String> = row.get(2)?;
    let quality: Option<String> = row.get(7)?;
    Ok(UserSettings {
        ui_language: row.get(0)?,
        vocal_language: row.get(1)?,
        provider: provider.map(|p| provider_from_key(&p)).transpose()?,
        match_mode: match_mode_from_key(&row.get::<_, String>(3)?)?,
        filter_profile: row.get(4)?,
        history_enabled: row.get(5)?,
        lyrics_format: LyricsFormat::from_key(&row.get::<_, String>(6)?)?,
        quality: quality
            .map(|q| {
                q.parse()
                    .map_err(|_| Error::Corrupt("quality preset".into()))
            })
            .transpose()?,
        autoplay: row.get(8)?,
    })
}

pub(crate) fn load(tx: &Transaction<'_>, user_id: u64) -> Result<Option<UserSettings>> {
    let sql = format!("SELECT {COLUMNS} FROM user_settings WHERE user_id = ?1");
    tx.query_row(&sql, [db_id(user_id)], |row| Ok(from_row(row)))
        .optional()?
        .transpose()
}

pub(crate) fn save(tx: &Transaction<'_>, user_id: u64, s: &UserSettings) -> Result<()> {
    tx.execute(
        &format!(
            "INSERT OR REPLACE INTO user_settings (user_id, {COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
        ),
        params![
            db_id(user_id),
            s.ui_language,
            s.vocal_language,
            s.provider.map(ProviderId::key),
            match_mode_key(s.match_mode),
            s.filter_profile,
            s.history_enabled,
            s.lyrics_format.key(),
            s.quality.map(Quality::key),
            s.autoplay,
        ],
    )?;
    Ok(())
}

impl Store {
    /// Defaults when the user has saved nothing.
    pub async fn user_settings(&self, user_id: u64) -> Result<UserSettings> {
        self.read(move |tx| Ok(load(tx, user_id)?.unwrap_or_default()))
            .await
    }

    /// Atomic read-modify-write.
    pub async fn update_user_settings<F>(&self, user_id: u64, change: F) -> Result<UserSettings>
    where
        F: FnOnce(&mut UserSettings) + Send + 'static,
    {
        self.write(move |tx| {
            let mut settings = load(tx, user_id)?.unwrap_or_default();
            change(&mut settings);
            settings.validate()?;
            save(tx, user_id, &settings)?;
            Ok(settings)
        })
        .await
    }

    /// Restores defaults, including the filter profile. Playlists, favorites
    /// and history are not touched.
    pub async fn reset_user_settings(&self, user_id: u64) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "DELETE FROM user_settings WHERE user_id = ?1",
                [db_id(user_id)],
            )?;
            Ok(())
        })
        .await
    }
}
