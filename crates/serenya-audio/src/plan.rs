//! Choosing between Opus passthrough and transcoding.

use resonare::{Codec, Container, Delivery, MediaSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Opus packets are forwarded unchanged (DCA1 into songbird).
    Passthrough,
    /// Decode, resample to 48 kHz stereo, optionally process, hand PCM to songbird.
    #[default]
    Transcode,
}

/// Target bitrate (bits per second) from which any Opus source is passed through.
const ALWAYS_PASSTHROUGH_BPS: u32 = 128_000;

/// Decides how to play `source`. `target_bitrate` is in bits per second.
///
/// Passthrough requires an Opus source, no processing and a source bitrate that
/// is unknown, at most 1.15 x the target, or a target of at least 128 kbit/s.
/// Re-encoding is never chosen merely to upscale. Packet compatibility (20 ms)
/// is verified when the stream is opened; incompatible streams are transcoded.
pub fn plan(source: &MediaSource, target_bitrate: u32, needs_processing: bool) -> Mode {
    let demuxable = source.delivery == Delivery::Progressive
        && matches!(
            source.container,
            Container::WebM | Container::Ogg | Container::Unknown
        );
    let within_budget = target_bitrate >= ALWAYS_PASSTHROUGH_BPS
        || source
            .bitrate_bps
            .is_none_or(|bps| u64::from(bps) * 100 <= u64::from(target_bitrate) * 115);
    if source.codec == Codec::Opus && !needs_processing && demuxable && within_budget {
        Mode::Passthrough
    } else {
        Mode::Transcode
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use resonare::ProviderId;

    fn opus(bitrate: Option<u32>) -> MediaSource {
        let mut s = MediaSource::progressive(ProviderId::YouTube, "https://example.com/a");
        s.codec = Codec::Opus;
        s.container = Container::WebM;
        s.bitrate_bps = bitrate;
        s
    }

    #[test]
    fn passthrough_rules() {
        assert_eq!(plan(&opus(None), 32_000, false), Mode::Passthrough);
        assert_eq!(plan(&opus(Some(73_600)), 64_000, false), Mode::Passthrough);
        assert_eq!(plan(&opus(Some(73_601)), 64_000, false), Mode::Transcode);
        assert_eq!(
            plan(&opus(Some(160_000)), 128_000, false),
            Mode::Passthrough
        );
        // Never upscale by re-encoding.
        assert_eq!(plan(&opus(Some(48_000)), 96_000, false), Mode::Passthrough);
        assert_eq!(plan(&opus(None), 128_000, true), Mode::Transcode);
        let mut aac = opus(None);
        aac.codec = Codec::Aac;
        assert_eq!(plan(&aac, 128_000, false), Mode::Transcode);
        let mut hls = opus(None);
        hls.delivery = Delivery::Hls;
        assert_eq!(plan(&hls, 128_000, false), Mode::Transcode);
    }
}
