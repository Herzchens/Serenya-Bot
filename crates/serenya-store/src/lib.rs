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
mod legacy;
mod playlist;
mod schema;
mod types;
mod user;

pub use config::{
    AccountWebhooks, CREDENTIAL_KEYS, Config, ConfigError, Instance, LogLevel, LoggingConfig,
    Overrides, Secret, UI_EMOJIS, active_overrides, credential_env, credential_names, migrate_toml,
    set_application_emojis, set_credentials, set_overrides,
};
pub use db::{Store, StoreLimits};
pub use entry::Entry;
pub use error::{Error, LimitKind, Result};
pub use export::{
    EXPORT_FORMAT, EXPORT_VERSION, Export, ExportFormat, ImportGuard, MAX_IMPORT_BYTES,
    PlaylistDocument, parse_playlist_json,
};
pub use guild::{GuildSettings, GuildStats};
pub use history::HistoryItem;
pub use legacy::{LegacyReport, MAX_LEGACY_BYTES};
pub use playlist::{Playlist, PlaylistId, PlaylistKind, PlaylistRef, Visibility};
pub use types::{LyricsFormat, Page, Quality};
pub use user::UserSettings;

pub use resonare::{MatchMode, ProviderId, TrackInfo};
