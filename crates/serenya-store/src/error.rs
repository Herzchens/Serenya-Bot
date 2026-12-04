use std::fmt;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Which host limit rejected an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    PlaylistsPerUser,
    PlaylistEntries,
}

impl fmt::Display for LimitKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PlaylistsPerUser => "playlists per user",
            Self::PlaylistEntries => "entries per playlist",
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("the store is closed")]
    Closed,
    #[error("database schema {found} is newer than the supported schema {supported}")]
    SchemaTooNew { found: i64, supported: i64 },
    #[error("stored data is invalid: {0}")]
    Corrupt(String),
    /// Also returned when the viewer is not allowed to learn that it exists.
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error("only the owner can change this playlist")]
    Forbidden,
    #[error("the favorites list cannot be deleted, renamed or shared")]
    FavoritesProtected,
    #[error("the playlist changed (current revision {current_revision}); reload and retry")]
    Conflict { current_revision: u64 },
    #[error("a playlist with this name already exists")]
    NameTaken,
    #[error("limit reached: at most {max} {kind}")]
    LimitExceeded { kind: LimitKind, max: usize },
    #[error("position {position} is out of range 1..={len}")]
    InvalidPosition { position: usize, len: usize },
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("another import is already running for this user")]
    ImportInProgress,
}

impl Error {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}
