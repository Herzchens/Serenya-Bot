//! Playlist export (JSON and text) and snapshot import.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::db::{Store, StoreLimits};
use crate::entry::Entry;
use crate::error::{Error, LimitKind, Result};
use crate::playlist::{Playlist, PlaylistRef, validate_entries};
use crate::types::now_unix;

pub const EXPORT_FORMAT: &str = "serenya.playlist";
pub const EXPORT_VERSION: u32 = 1;
/// Larger JSON documents are rejected before parsing.
pub const MAX_IMPORT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportFormat {
    #[default]
    Json,
    Txt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub content: String,
    /// Signed links that were withheld. JSON leaves the whole entry out; text
    /// keeps the line without its link.
    pub withheld_links: usize,
}

/// Versioned JSON backup of one playlist. It carries no user identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaylistDocument {
    pub format: String,
    pub version: u32,
    pub name: String,
    /// Unix seconds.
    pub exported_at: i64,
    pub entries: Vec<Entry>,
}

/// Read first, so that a newer version gets a clear error.
#[derive(Deserialize)]
struct Header {
    format: String,
    version: u32,
    /// Counted before anything is kept: a list of nothing allocates nothing.
    #[serde(default)]
    entries: Vec<serde::de::IgnoredAny>,
}

/// Parses and validates an export without storing it.
pub fn parse_playlist_json(bytes: &[u8], limits: &StoreLimits) -> Result<PlaylistDocument> {
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(Error::invalid("playlist file is too large"));
    }
    // serde_json messages can quote the input, so only the location is kept.
    let invalid = |error: serde_json::Error| {
        Error::invalid(format!(
            "not a valid playlist file (line {}, column {})",
            error.line(),
            error.column()
        ))
    };
    let header: Header = serde_json::from_slice(bytes).map_err(invalid)?;
    if header.format != EXPORT_FORMAT {
        return Err(Error::invalid("not a Serenya playlist file"));
    }
    if header.version != EXPORT_VERSION {
        return Err(Error::invalid(format!(
            "unsupported playlist file version {}",
            header.version
        )));
    }
    if header.entries.len() > limits.max_playlist_entries {
        return Err(Error::LimitExceeded {
            kind: LimitKind::PlaylistEntries,
            max: limits.max_playlist_entries,
        });
    }
    let document: PlaylistDocument = serde_json::from_slice(bytes).map_err(invalid)?;
    validate_entries(&document.entries)?;
    Ok(document)
}

fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

fn text_export(name: &str, entries: &[Entry]) -> Export {
    let mut content = format!("{}\n", one_line(name));
    let mut withheld_links = 0;
    for (index, entry) in entries.iter().enumerate() {
        let _ = write!(content, "\n{}. ", index + 1);
        if !entry.artists.is_empty() {
            let _ = write!(content, "{} - ", one_line(&entry.artists.join(", ")));
        }
        content.push_str(&one_line(&entry.title));
        if let Some(ms) = entry.duration_ms {
            let total = ms / 1000;
            let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
            if hours > 0 {
                let _ = write!(content, " [{hours}:{minutes:02}:{seconds:02}]");
            } else {
                let _ = write!(content, " [{minutes}:{seconds:02}]");
            }
        }
        if entry.has_signed_url() {
            withheld_links += 1;
        } else if entry.search_query().is_none() {
            let _ = write!(content, "\n   {}", one_line(&entry.url));
        }
    }
    content.push('\n');
    Export {
        content,
        withheld_links,
    }
}

/// A user's single import slot, released when dropped or committed.
#[derive(Debug)]
pub struct ImportGuard {
    store: Store,
    user_id: u64,
    slots: Arc<Mutex<HashSet<u64>>>,
}

impl ImportGuard {
    /// Stores the snapshot as a new private playlist in one transaction.
    pub async fn commit(self, name: &str, entries: Vec<Entry>) -> Result<Playlist> {
        self.store
            .create_playlist(self.user_id, name, entries)
            .await
    }
}

impl Drop for ImportGuard {
    fn drop(&mut self) {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.user_id);
    }
}

impl Store {
    /// Claims the user's import slot. Hold the guard while resolving a link so
    /// that only one import per user runs at a time.
    pub fn begin_import(&self, user_id: u64) -> Result<ImportGuard> {
        let inserted = self
            .imports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(user_id);
        if !inserted {
            return Err(Error::ImportInProgress);
        }
        Ok(ImportGuard {
            store: self.clone(),
            user_id,
            slots: self.imports.clone(),
        })
    }

    /// Imports a JSON export; `name` overrides the name in the file.
    pub async fn import_playlist_json(
        &self,
        user_id: u64,
        bytes: &[u8],
        name: Option<&str>,
    ) -> Result<Playlist> {
        let guard = self.begin_import(user_id)?;
        let document = parse_playlist_json(bytes, &self.limits)?;
        guard
            .commit(name.unwrap_or(&document.name), document.entries)
            .await
    }

    /// Exports one playlist the viewer may access.
    pub async fn export_playlist(
        &self,
        viewer: u64,
        reference: PlaylistRef,
        format: ExportFormat,
    ) -> Result<Export> {
        let (playlist, mut entries) = self.load_playlist(viewer, reference).await?;
        if format == ExportFormat::Txt {
            return Ok(text_export(&playlist.name, &entries));
        }
        let total = entries.len();
        entries.retain(|entry| !entry.has_signed_url());
        let withheld_links = total - entries.len();
        let document = PlaylistDocument {
            format: EXPORT_FORMAT.into(),
            version: EXPORT_VERSION,
            name: playlist.name,
            exported_at: now_unix(),
            entries,
        };
        let content = serde_json::to_string_pretty(&document)
            .map_err(|_| Error::invalid("playlist cannot be encoded"))?;
        Ok(Export {
            content,
            withheld_links,
        })
    }
}
