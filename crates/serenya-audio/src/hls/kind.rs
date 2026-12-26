//! What a segment holds, as far as a demuxer and its decoder depend on it.

use std::sync::Arc;

use super::playlist::Init;

/// Segments of one kind can be read as one stream.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Kind {
    Mp4(Arc<Init>),
    /// Profile, sample rate and channels.
    Adts(u8, u8),
    /// Version and layer, sample rate, and whether it is mono.
    Mpeg(u8, u8, bool),
}

impl Kind {
    /// `None` when `audio` does not begin with a frame, as after a cut through
    /// the middle of one.
    pub fn of(audio: &[u8]) -> Option<Self> {
        let (kind, length) = Self::frame(audio)?;
        // Twelve bits are not much of a proof.
        match audio.get(length..) {
            Some(next) if next.len() >= 4 => (Self::frame(next)?.0 == kind).then_some(kind),
            _ => Some(kind),
        }
    }

    /// The first frame, and how long it is.
    fn frame(audio: &[u8]) -> Option<(Self, usize)> {
        let head = audio.first_chunk::<6>()?.map(usize::from);
        let byte = |at: usize, mask: usize| (head[at] & mask) as u8;
        if head[0] != 0xff || head[1] & 0xe0 != 0xe0 {
            return None;
        }
        if head[1] & 0xf6 == 0xf0 {
            let length = (head[3] & 3) << 11 | head[4] << 3 | head[5] >> 5;
            return (length >= 7).then_some((Self::Adts(byte(2, 0xfd), byte(3, 0xc0)), length));
        }
        const FIRST: [usize; 14] = [
            32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ];
        const FIRST_LAYER_2: [usize; 14] = [
            32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
        ];
        const SECOND: [usize; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
        let (version, layer) = (head[1] >> 3 & 3, head[1] >> 1 & 3);
        let (rates, slots, divisor) = match (version, layer) {
            (3, 1) => (FIRST, 144, 1),
            (3, 2) => (FIRST_LAYER_2, 144, 1),
            (2, 1) => (SECOND, 72, 2),
            (2, 2) => (SECOND, 144, 2),
            (0, 1) => (SECOND, 72, 4),
            (0, 2) => (SECOND, 144, 4),
            // Reserved, or the first layer, which nobody sends.
            _ => return None,
        };
        let kbps = rates.get((head[2] >> 4).checked_sub(1)?)?;
        let hz = [44_100, 48_000, 32_000].get(head[2] >> 2 & 3)? / divisor;
        let length = slots * kbps * 1000 / hz + (head[2] >> 1 & 1);
        let mono = head[3] >> 6 == 3;
        Some((Self::Mpeg(byte(1, 0x1e), byte(2, 0x0c), mono), length))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_frame_of_a_segment_is_of_its_kind() {
        for (name, frames) in [("hls_aac/seg0.aac", 44), ("hls_mp3/seg0.mp3", 40)] {
            let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
            let file = std::fs::read(path).unwrap();
            let audio = crate::hls::ts::strip_id3(&file);
            let kind = Kind::of(audio);
            assert!(kind.is_some(), "{name}");
            let (mut at, mut count) = (0, 0);
            while at < audio.len() {
                assert_eq!(Kind::of(&audio[at..]), kind, "{name} at {at}");
                at += Kind::frame(&audio[at..]).unwrap().1;
                count += 1;
            }
            assert_eq!((at, count), (audio.len(), frames), "{name}");
            // From the middle of a frame on, nothing is known.
            let known = (1..90).filter(|&at| Kind::of(&audio[at..]).is_some());
            assert_eq!(known.count(), 0, "{name}");
        }
        assert_eq!(Kind::of(&[]), None);
        assert_eq!(Kind::of(&[0xff; 64]), None);
    }
}
