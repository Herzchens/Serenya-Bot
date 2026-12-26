use symphonia_core::{codecs::audio::AudioDecoder, formats::FormatReader, units::TimeBase};

/// An audio file which has had its headers parsed and decoder state built.
pub struct Parsed {
    /// Audio packet, seeking, and state access for all tracks in a file.
    ///
    /// This may be used to access packets one at a time from the input file.
    /// Additionally, this exposes container-level and per track metadata which
    /// have been extracted.
    pub format: Box<dyn FormatReader>,

    /// Decoder state for the chosen track.
    pub decoder: Box<dyn AudioDecoder>,

    /// The chosen track's ID.
    ///
    /// This is required to identify the correct packet stream inside the container.
    pub track_id: u32,

    /// Whether the contained format supports arbitrary seeking.
    ///
    /// If set to false, Songbird will attempt to recreate the input if
    /// it must seek backwards.
    pub supports_backseek: bool,
}

impl Parsed {
    /// The unit of the chosen track's timestamps.
    pub(crate) fn time_base(&self) -> Option<TimeBase> {
        let mut tracks = self.format.tracks().iter();
        tracks.find(|track| track.id == self.track_id)?.time_base
    }
}
