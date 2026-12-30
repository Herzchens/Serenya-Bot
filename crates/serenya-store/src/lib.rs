//! Configuration and persistence of Serenya.
//!
//! - [`config`]: the host YAML file, validated, with secrets kept out of `Debug`.
//! - [`Store`]: SQLite behind one dedicated thread, with an async handle.
//!
//! The crate has no dependency on Discord. Discord identifiers are plain `u64`
//! snowflakes. Authorization beyond content ownership and visibility belongs to
//! the host.

pub mod config;
mod db;
mod entry;
mod error;
mod export;
mod guild;
mod history;
mod known;
mod log;
mod playlist;
mod schema;
mod segments;
#[cfg(test)]
mod storm;
mod types;
mod user;

pub use config::{
    AccountWebhooks, CREDENTIAL_KEYS, Config, ConfigError, Instance, LogLevel, LoggingConfig,
    Overrides, PublicInstance, SearchSelect, Secret, UI_EMOJIS, active_overrides, credential_env,
    credential_names, set_application_emojis, set_credentials, set_overrides,
};
pub use db::{Store, StoreLimits};
pub use entry::Entry;
pub use error::{Error, LimitKind, Result};
pub use export::{
    EXPORT_FORMAT, EXPORT_VERSION, Export, ExportFormat, ImportGuard, MAX_IMPORT_BYTES,
    PlaylistDocument, parse_playlist_json,
};
pub use guild::{GuildSettings, GuildStats, Station, Stay};
pub use history::HistoryItem;
pub use playlist::{Playlist, PlaylistId, PlaylistKind, PlaylistRef, Visibility};
pub use segments::KnownSegments;
pub use types::{LyricsFormat, Page, Quality};
pub use user::UserSettings;

pub use resonare::{MatchMode, ProviderId, TrackInfo};
