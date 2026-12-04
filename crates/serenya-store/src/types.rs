use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Output quality preset (target Opus bitrate).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    Performance,
    Turbo,
    Balanced,
    #[default]
    Quality,
    Premium,
    Max,
}

impl Quality {
    pub const ALL: [Self; 6] = [
        Self::Performance,
        Self::Turbo,
        Self::Balanced,
        Self::Quality,
        Self::Premium,
        Self::Max,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Performance => "performance",
            Self::Turbo => "turbo",
            Self::Balanced => "balanced",
            Self::Quality => "quality",
            Self::Premium => "premium",
            Self::Max => "max",
        }
    }

    pub const fn bitrate_kbps(self) -> u32 {
        match self {
            Self::Performance => 32,
            Self::Turbo => 48,
            Self::Balanced => 64,
            Self::Quality => 128,
            Self::Premium => 256,
            Self::Max => 320,
        }
    }
}

/// Accepts preset names and the aliases `perf` and `bal`.
impl FromStr for Quality {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let s = s.trim().to_ascii_lowercase();
        match s.as_str() {
            "perf" => return Ok(Self::Performance),
            "bal" => return Ok(Self::Balanced),
            _ => {}
        }
        Self::ALL
            .into_iter()
            .find(|q| q.key() == s)
            .ok_or_else(|| Error::invalid("unknown quality preset"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LyricsFormat {
    #[default]
    Auto,
    Synced,
    Plain,
}

impl LyricsFormat {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Synced => "synced",
            Self::Plain => "plain",
        }
    }

    pub(crate) fn from_key(key: &str) -> Result<Self> {
        match key {
            "auto" => Ok(Self::Auto),
            "synced" => Ok(Self::Synced),
            "plain" => Ok(Self::Plain),
            _ => Err(Error::Corrupt("unknown lyrics format".into())),
        }
    }
}

/// One page of a 1-based paginated listing.
#[derive(Debug, Clone, PartialEq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub page: usize,
    pub per_page: usize,
    pub total_items: usize,
    /// At least 1, also for an empty listing.
    pub total_pages: usize,
}

/// Offset and page count for a request, rejecting out-of-range pages.
pub(crate) fn page_bounds(total: usize, page: usize, per_page: usize) -> Result<(usize, usize)> {
    if per_page == 0 || per_page > 1000 {
        return Err(Error::invalid("page size must be within 1..=1000"));
    }
    let total_pages = total.div_ceil(per_page).max(1);
    if page == 0 || page > total_pages {
        return Err(Error::InvalidPosition {
            position: page,
            len: total_pages,
        });
    }
    Ok(((page - 1) * per_page, total_pages))
}

/// SQLite integers are signed; snowflakes round-trip bit for bit.
pub(crate) fn db_id(id: u64) -> i64 {
    id.cast_signed()
}

pub(crate) fn db_u64(value: i64, what: &str) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::Corrupt(format!("negative {what}")))
}

pub(crate) fn db_i64(value: u64, what: &str) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::invalid(format!("{what} is too large")))
}

pub(crate) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}
