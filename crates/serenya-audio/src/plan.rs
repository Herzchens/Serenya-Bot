//! Choosing between Opus passthrough and transcoding.

use resonare::{Codec, Container, Delivery, MediaSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Opus packets are forwarded unchanged (DCA1 into songbird).
    Passthrough,
    /// Decode, resample to 48 kHz stereo, optionally process, hand PCM to songbird.
    #[default]
    Transcode,
    /// Like `Transcode`, but encoded before it is queued, which takes a small
    /// part of the memory. Such a pipeline cannot be blended into another.
    Encode,
}

/// Target bitrate (bits per second) from which any Opus source is passed through.
const ALWAYS_PASSTHROUGH_BPS: u32 = 128_000;

/// A source up to this many percent of the target is not worth re-encoding.
const TOLERANCE: u64 = 115;

/// The largest source bitrate that is passed through at `target_bitrate`, for
/// targets below the one from which every bitrate is.
fn budget(target_bitrate: u32) -> u32 {
    u32::try_from(u64::from(target_bitrate) * TOLERANCE / 100).unwrap_or(u32::MAX)
}

/// A smaller rendition of `source` that can be passed through where `source`
/// itself would have to be decoded and encoded again.
pub fn lighter(source: &MediaSource, target_bitrate: u32) -> Option<MediaSource> {
    if plan(source, target_bitrate, false) == Mode::Passthrough {
        return None;
    }
    let lighter = source.within(budget(target_bitrate))?;
    (plan(&lighter, target_bitrate, false) == Mode::Passthrough).then_some(lighter)
}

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
            .is_none_or(|bps| bps <= budget(target_bitrate));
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
    fn a_lighter_rendition_replaces_an_encoder() {
        let mut source = opus(Some(130_000));
        source.lighter = [70_000, 50_000]
            .map(|bitrate_bps| resonare::Rendition {
                url: "https://example.com/b".into(),
                bitrate_bps,
                content_length: None,
            })
            .into();
        let chosen = |target| lighter(&source, target).and_then(|s| s.bitrate_bps);
        // Passed through as it is.
        assert_eq!(chosen(128_000), None);
        assert_eq!(chosen(64_000), Some(70_000));
        assert_eq!(chosen(48_000), Some(50_000));
        // Nothing is small enough: the best source is the one to encode.
        assert_eq!(chosen(32_000), None);
        source.codec = Codec::Aac;
        assert_eq!(lighter(&source, 64_000), None);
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
