//! Typed engine errors. None of them ever carries a media URL.

use std::sync::{Arc, Mutex, PoisonError};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AudioError {
    /// Usually an expired or rejected signed URL: resolve the track again.
    #[error("media server refused access (HTTP 403)")]
    Forbidden,
    #[error("media is gone (HTTP 410)")]
    Gone,
    #[error("media source has expired")]
    Expired,
    #[error("media server returned HTTP {0}")]
    HttpStatus(u16),
    #[error("network failure: {0}")]
    Network(String),
    /// The transfer ended before the announced length and retries ran out.
    #[error("stream ended early at byte {received} of {expected:?}")]
    Truncated {
        received: u64,
        expected: Option<u64>,
    },
    #[error("destination blocked by URL policy: {0}")]
    Blocked(String),
    #[error("unsupported source: {0}")]
    Unsupported(String),
    #[error("decode failure: {0}")]
    Decode(String),
    /// The running pipeline cannot do this; reopen it in transcode mode.
    #[error("pipeline must be restarted to apply this change")]
    NeedsRestart,
    #[error("source cannot be seeked")]
    NotSeekable,
    #[error("pipeline is stopped")]
    Stopped,
    #[error("internal audio engine failure: {0}")]
    Internal(String),
}

impl AudioError {
    /// True when the host should resolve the track again and reopen it.
    pub fn needs_reresolve(&self) -> bool {
        matches!(self, Self::Forbidden | Self::Gone | Self::Expired)
    }

    /// True for failures of media delivery, as opposed to demuxing or decoding.
    pub fn is_delivery(&self) -> bool {
        matches!(
            self,
            Self::Forbidden
                | Self::Gone
                | Self::Expired
                | Self::HttpStatus(_)
                | Self::Network(_)
                | Self::Truncated { .. }
                | Self::Blocked(_)
        )
    }

    pub(crate) fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Network(_)
                | Self::Truncated { .. }
                | Self::HttpStatus(408 | 425 | 429 | 500..=599)
        )
    }
}

/// First transport error seen by a source. Demuxers may swallow or rewrite I/O
/// errors (a short read looks like end-of-stream), so this slot is authoritative.
#[derive(Debug, Clone, Default)]
pub(crate) struct Fault(Arc<Mutex<Option<AudioError>>>);

impl Fault {
    pub fn set(&self, error: AudioError) -> std::io::Error {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(error);
        std::io::Error::other("media transport failure")
    }

    pub fn get(&self) -> Option<AudioError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn check(&self) -> Result<(), AudioError> {
        match self.get() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}
