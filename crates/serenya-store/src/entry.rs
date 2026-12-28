//! A persisted reference to one recording. Never a stream.

use std::fmt;
use std::time::Duration;

use resonare::matching::Identity;
use resonare::{MatchMode, ProviderId, TrackInfo};
use rusqlite::Row;
use rusqlite::types::Value;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use url::Url;

use crate::error::{Error, Result};
use crate::types::{db_i64, db_u64};

const SEARCH_PREFIX: &str = "search:";
const MAX_URL: usize = 2048;
const MAX_TITLE: usize = 1000;
const MAX_NAME: usize = 500;
const MAX_ARTISTS: usize = 64;

/// Query parameters that carry a signature, token or credential.
const SIGNED_PARAMETERS: &[&str] = &[
    "access_token",
    "api_key",
    "apikey",
    "auth",
    "auth_token",
    "client_secret",
    "expire",
    "expires",
    "hdnea",
    "hdnts",
    "hm",
    "key-pair-id",
    "lsig",
    "oauth_token",
    "policy",
    "sig",
    "signature",
    "token",
    "x-amz-credential",
    "x-amz-security-token",
    "x-amz-signature",
    "x-goog-credential",
    "x-goog-signature",
];

/// One stored track reference.
///
/// `url` is the canonical public page URL. Two exceptions:
/// - [`ProviderId::Direct`] entries keep the link exactly as given. Discord
///   attachment links are signed and expire (about 24 hours), after which the
///   entry no longer plays. Signed links are left out of exports.
/// - `search:<query>` marks an entry with no page URL, brought over from 1.x; resolve
///   it by searching, see [`Entry::search_query`].
///
/// A [`ProviderId::Spotify`] entry is stored as its link alone: Spotify's terms
/// rule out keeping titles and the like. What comes back from the database
/// [needs a name](Entry::is_unnamed), which the host looks up when it is shown
/// or played.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entry {
    #[serde(serialize_with = "ser_provider", deserialize_with = "de_provider")]
    pub provider: ProviderId,
    pub provider_item_id: String,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub isrc: Option<String>,
    #[serde(default)]
    pub match_mode: MatchMode,
    /// See [`TrackInfo::excerpt`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub excerpt: bool,
}

fn ser_provider<S: Serializer>(provider: &ProviderId, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(provider.key())
}

fn de_provider<'de, D: Deserializer<'de>>(d: D) -> Result<ProviderId, D::Error> {
    String::deserialize(d)?
        .parse()
        .map_err(|()| serde::de::Error::custom("unknown provider"))
}

pub(crate) const fn match_mode_key(mode: MatchMode) -> &'static str {
    match mode {
        MatchMode::Strict => "strict",
        MatchMode::Exact => "exact",
        MatchMode::Best => "best",
    }
}

pub(crate) fn match_mode_from_key(key: &str) -> Result<MatchMode> {
    match key {
        "strict" => Ok(MatchMode::Strict),
        "exact" => Ok(MatchMode::Exact),
        "best" => Ok(MatchMode::Best),
        _ => Err(Error::Corrupt("unknown match mode".into())),
    }
}

pub(crate) fn provider_from_key(key: &str) -> Result<ProviderId> {
    key.parse()
        .map_err(|()| Error::Corrupt("unknown provider".into()))
}

/// Temporary stream delivery hosts, never stored for any provider.
fn url_is_stream(url: &Url) -> bool {
    url.host_str()
        .is_some_and(|host| host == "googlevideo.com" || host.ends_with(".googlevideo.com"))
}

/// True for links that carry a signature or credential, or are known stream
/// delivery addresses.
fn url_is_signed(url: &Url) -> bool {
    if !url.username().is_empty() || url.password().is_some() || url_is_stream(url) {
        return true;
    }
    url.query_pairs().any(|(name, _)| {
        SIGNED_PARAMETERS
            .iter()
            .any(|signed| name.eq_ignore_ascii_case(signed))
    })
}

/// An [`Entry`] prepared for being compared with many others.
pub(crate) struct Recording {
    identity: Identity,
    item: (ProviderId, String),
    /// Only its link is known, so there is nothing else to compare.
    unnamed: bool,
}

impl Recording {
    pub fn new(entry: &Entry) -> Self {
        Self {
            identity: Identity::new(&entry.to_track_info()),
            item: (entry.provider, entry.provider_item_id.clone()),
            unnamed: entry.is_unnamed(),
        }
    }

    pub fn is_same(&self, other: &Self) -> bool {
        let named = !self.unnamed && !other.unnamed;
        self.item == other.item || (named && self.identity.is_same(&other.identity))
    }
}

impl Entry {
    /// Builds an entry from resolver metadata. Limits are checked when stored.
    pub fn from_track(track: &TrackInfo, match_mode: MatchMode) -> Self {
        Self {
            provider: track.provider,
            provider_item_id: track.id.clone(),
            url: track.url.clone(),
            title: track.title.clone(),
            artists: track.artists.clone(),
            album: track.album.clone(),
            duration_ms: track
                .duration
                .and_then(|d| u64::try_from(d.as_millis()).ok()),
            isrc: track.isrc.clone(),
            match_mode,
            excerpt: track.excerpt,
        }
    }

    /// Metadata for matching and lazy resolution.
    pub fn to_track_info(&self) -> TrackInfo {
        let mut track = TrackInfo::new(
            self.provider,
            self.provider_item_id.clone(),
            self.url.clone(),
            self.title.clone(),
        );
        track.artists = self.artists.clone();
        track.album = self.album.clone();
        track.duration = self.duration_ms.map(Duration::from_millis);
        track.isrc = self.isrc.clone();
        track.excerpt = self.excerpt;
        track
    }

    /// True when only the link of the track is known.
    pub fn is_unnamed(&self) -> bool {
        self.title.is_empty()
    }

    /// The query of a `search:` entry.
    pub fn search_query(&self) -> Option<&str> {
        self.url.strip_prefix(SEARCH_PREFIX)
    }

    /// True only for a verified identical recording.
    pub fn same_recording(&self, other: &Self) -> bool {
        Recording::new(self).is_same(&Recording::new(other))
    }

    /// True when the link must not appear in an export.
    pub(crate) fn has_signed_url(&self) -> bool {
        Url::parse(&self.url).is_ok_and(|url| url_is_signed(&url))
    }

    /// The checks applied before an entry is stored. Messages never echo the
    /// URL, which may be the secret being rejected.
    pub fn validate(&self) -> Result<()> {
        if self.provider_item_id.trim().is_empty() || self.provider_item_id.len() > MAX_URL {
            return Err(Error::invalid("entry item id is empty or too long"));
        }
        let unnamed = self.is_unnamed() && self.provider == ProviderId::Spotify;
        if (self.title.trim().is_empty() && !unnamed) || self.title.chars().count() > MAX_TITLE {
            return Err(Error::invalid("entry title is empty or too long"));
        }
        if self.artists.len() > MAX_ARTISTS
            || self.artists.iter().any(|a| a.chars().count() > MAX_NAME)
            || self
                .album
                .as_ref()
                .is_some_and(|a| a.chars().count() > MAX_NAME)
        {
            return Err(Error::invalid("entry artists or album are too long"));
        }
        if self.isrc.as_ref().is_some_and(|i| i.len() > 32) {
            return Err(Error::invalid("entry ISRC is too long"));
        }
        if self.duration_ms.is_some_and(|d| i64::try_from(d).is_err()) {
            return Err(Error::invalid("entry duration is too large"));
        }
        if self.url.len() > MAX_URL {
            return Err(Error::invalid("entry URL is too long"));
        }
        if let Some(query) = self.search_query() {
            if query.trim().is_empty() {
                return Err(Error::invalid("entry search query is empty"));
            }
            return Ok(());
        }
        let url = Url::parse(&self.url).map_err(|_| Error::invalid("entry URL is not a URL"))?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err(Error::invalid("entry URL must be http or https"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Error::invalid("entry URL must not contain credentials"));
        }
        if url_is_stream(&url) || (self.provider != ProviderId::Direct && url_is_signed(&url)) {
            return Err(Error::invalid(
                "entry URL looks like a signed or temporary stream URL",
            ));
        }
        Ok(())
    }

    /// Values of the shared entry columns, in [`COLUMNS`] order.
    pub(crate) fn column_values(&self) -> Result<[Value; 10]> {
        let text = |s: &str| Value::Text(s.to_owned());
        let optional = |s: &Option<String>| s.as_ref().map_or(Value::Null, |s| text(s));
        if self.provider == ProviderId::Spotify {
            return Ok([
                text(self.provider.key()),
                text(&self.provider_item_id),
                text(&self.url),
                text(""),
                text("[]"),
                Value::Null,
                Value::Null,
                Value::Null,
                text(match_mode_key(self.match_mode)),
                Value::Integer(0),
            ]);
        }
        let artists = serde_json::to_string(&self.artists)
            .map_err(|_| Error::invalid("entry artists cannot be encoded"))?;
        let duration = match self.duration_ms {
            Some(ms) => Value::Integer(db_i64(ms, "duration")?),
            None => Value::Null,
        };
        Ok([
            text(self.provider.key()),
            text(&self.provider_item_id),
            text(&self.url),
            text(&self.title),
            Value::Text(artists),
            optional(&self.album),
            duration,
            optional(&self.isrc),
            text(match_mode_key(self.match_mode)),
            Value::Integer(self.excerpt.into()),
        ])
    }

    /// Reads the [`COLUMNS`] starting at column `first`.
    pub(crate) fn from_row(row: &Row<'_>, first: usize) -> Result<Self> {
        let artists: String = row.get(first + 4)?;
        let duration: Option<i64> = row.get(first + 6)?;
        Ok(Self {
            provider: provider_from_key(&row.get::<_, String>(first)?)?,
            provider_item_id: row.get(first + 1)?,
            url: row.get(first + 2)?,
            title: row.get(first + 3)?,
            artists: serde_json::from_str(&artists)
                .map_err(|_| Error::Corrupt("entry artists".into()))?,
            album: row.get(first + 5)?,
            duration_ms: duration.map(|d| db_u64(d, "duration")).transpose()?,
            isrc: row.get(first + 7)?,
            match_mode: match_mode_from_key(&row.get::<_, String>(first + 8)?)?,
            excerpt: row.get(first + 9)?,
        })
    }
}

pub(crate) const COLUMNS: &str = "provider, provider_item_id, url, title, artists, album, duration_ms, isrc, match_mode, \
     excerpt";

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const REDACTED: &str = "[signed URL redacted]";
        let signed = self.has_signed_url();
        let url = if signed { REDACTED } else { &self.url };
        // Direct links often use the URL itself as the item id.
        let item = if signed && self.provider == ProviderId::Direct {
            REDACTED
        } else {
            &self.provider_item_id
        };
        f.debug_struct("Entry")
            .field("provider", &self.provider)
            .field("provider_item_id", &item)
            .field("url", &url)
            .field("title", &self.title)
            .field("artists", &self.artists)
            .field("duration_ms", &self.duration_ms)
            .field("match_mode", &self.match_mode)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(provider: ProviderId, url: &str) -> Entry {
        Entry::from_track(
            &TrackInfo::new(provider, "id", url, "Song"),
            MatchMode::Exact,
        )
    }

    #[test]
    fn signed_and_non_page_urls_are_rejected_without_echo() {
        for url in [
            "https://rr1.googlevideo.com/videoplayback?id=SECRET",
            "https://cdn.example.com/a.mp3?Signature=SECRET",
            "https://example.com/a?access_token=SECRET",
            "https://user:SECRET@example.com/a",
            "file:///etc/SECRET",
        ] {
            let error = entry(ProviderId::YouTube, url).validate().unwrap_err();
            assert!(!error.to_string().contains("SECRET"), "{error}");
        }
        for url in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://music.apple.com/us/album/x/1?i=2",
            "search:Artist - Song",
        ] {
            entry(ProviderId::YouTube, url).validate().unwrap();
        }
    }

    #[test]
    fn stream_delivery_addresses_are_rejected_even_as_direct_links() {
        let stream = entry(
            ProviderId::Direct,
            "https://rr1.googlevideo.com/videoplayback?sig=SECRET",
        );
        assert!(stream.validate().is_err());
    }

    #[test]
    fn direct_attachment_links_are_kept_but_redacted_in_debug() {
        let url = "https://cdn.discordapp.com/attachments/1/2/a.mp3?ex=1&is=2&hm=SECRET";
        let mut entry = entry(ProviderId::Direct, url);
        entry.provider_item_id = url.into();
        entry.validate().unwrap();
        assert!(entry.has_signed_url());
        assert!(!format!("{entry:?}").contains("SECRET"));
    }

    #[test]
    fn same_recording_is_conservative() {
        let mut a = entry(ProviderId::YouTube, "https://youtube.com/watch?v=a");
        a.provider_item_id = "a".into();
        a.title = "Hello".into();
        a.artists = vec!["Adele".into()];
        a.duration_ms = Some(295_000);
        let mut b = a.clone();
        b.provider = ProviderId::Deezer;
        b.provider_item_id = "b".into();
        assert!(a.same_recording(&b));
        b.title = "Hello (Live)".into();
        assert!(!a.same_recording(&b));
        b.title = "Hello".into();
        b.duration_ms = Some(400_000);
        assert!(!a.same_recording(&b));
    }
}
