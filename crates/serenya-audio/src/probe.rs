//! What a file is recognised as: Symphonia's containers, and a reader that
//! steps over an ID3v2 tag in front of any of them.
//!
//! Nothing here shows titles or covers, so tags are not read. A cover may be
//! several megabytes that would have to arrive before the first sound.

use std::io::{Seek, SeekFrom};
use std::sync::LazyLock;

use symphonia::core::errors::{Result, decode_error};
use symphonia::core::formats::probe::{
    Probe, ProbeMetadataData, ProbeableMetadata, Score, Scoreable,
};
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes, ScopedStream, SeekBuffered};
use symphonia::core::meta::well_known::METADATA_ID_ID3V2;
use symphonia::core::meta::{
    MetadataBuffer, MetadataBuilder, MetadataInfo, MetadataOptions, MetadataReader,
};
// The path `support_metadata!` writes.
use symphonia::core as symphonia_core;
use symphonia::core::support_metadata;

pub(crate) static PROBE: LazyLock<Probe> = LazyLock::new(|| {
    let mut probe = Probe::new();
    symphonia::default::register_enabled_formats(&mut probe);
    probe.register_metadata::<Id3v2Skipper<'_>>();
    probe
});

const ID3V2: MetadataInfo = MetadataInfo {
    metadata: METADATA_ID_ID3V2,
    short_name: "id3v2",
    long_name: "ID3v2 tag, not read",
};

struct Id3v2Skipper<'s> {
    stream: MediaSourceStream<'s>,
}

impl Scoreable for Id3v2Skipper<'_> {
    fn score(mut stream: ScopedStream<&mut MediaSourceStream<'_>>) -> Result<Score> {
        Ok(match tag_length(&mut stream) {
            Ok(_) => Score::Supported(255),
            Err(_) => Score::Unsupported,
        })
    }
}

impl ProbeableMetadata<'_> for Id3v2Skipper<'_> {
    fn try_probe_new(
        stream: MediaSourceStream<'_>,
        _: MetadataOptions,
    ) -> Result<Box<dyn MetadataReader + '_>> {
        Ok(Box::new(Id3v2Skipper { stream }))
    }

    fn probe_data() -> &'static [ProbeMetadataData] {
        &[support_metadata!(ID3V2, &[], &[], &[b"ID3"])]
    }
}

/// Reads the header of a tag and returns how much follows it.
fn tag_length(stream: &mut impl ReadBytes) -> Result<u64> {
    let mut header = [0; 10];
    stream.read_buf_exact(&mut header)?;
    let [b'I', b'D', b'3', version, _, flags, size @ ..] = header else {
        return decode_error("id3v2: no tag");
    };
    if version == 0xff || size.iter().any(|byte| *byte > 0x7f) {
        return decode_error("id3v2: damaged header");
    }
    let length = size.iter().fold(0, |sum, byte| sum << 7 | u64::from(*byte));
    // A tag of version 2.4 may repeat its header at the end.
    let footer = if version >= 4 && flags & 0x10 != 0 {
        10
    } else {
        0
    };
    Ok(length + footer)
}

impl MetadataReader for Id3v2Skipper<'_> {
    fn metadata_info(&self) -> &MetadataInfo {
        &ID3V2
    }

    fn read_all(&mut self) -> Result<MetadataBuffer> {
        let length = tag_length(&mut self.stream)?;
        // The source decides whether to read on or to ask for a later part.
        if self.stream.is_seekable() {
            let end = self.stream.pos() + length;
            if self.stream.seek_buffered(end) != end {
                self.stream.seek(SeekFrom::Start(end))?;
            }
        } else {
            self.stream.ignore_bytes(length)?;
        }
        Ok(MetadataBuffer {
            revision: MetadataBuilder::new(ID3V2).build(),
            side_data: Vec::new(),
        })
    }

    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        self.stream
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::demux::{Media, RING};
    use crate::error::Fault;

    struct Counted {
        data: Cursor<Vec<u8>>,
        seekable: bool,
        read: Arc<AtomicUsize>,
    }

    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let read = self.data.read(buf)?;
            self.read.fetch_add(read, Ordering::Relaxed);
            Ok(read)
        }
    }

    impl Seek for Counted {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.data.seek(to)
        }
    }

    impl MediaSource for Counted {
        fn is_seekable(&self) -> bool {
            self.seekable
        }

        fn byte_len(&self) -> Option<u64> {
            self.seekable.then_some(self.data.get_ref().len() as u64)
        }
    }

    /// Bytes read to open `data`, and the packets in it.
    fn opened(data: Vec<u8>, extension: &str, seekable: bool) -> (usize, usize) {
        let read = Arc::new(AtomicUsize::new(0));
        let source = Box::new(Counted {
            data: Cursor::new(data),
            seekable,
            read: read.clone(),
        });
        let mut media =
            Media::open(source, Some(extension), Fault::default(), true, RING).expect("opens");
        let to_open = read.load(Ordering::Relaxed);
        let mut packets = 0;
        while media.next_packet().expect("reads").is_some() {
            packets += 1;
        }
        (to_open, packets)
    }

    /// `file` behind a tag with a cover of `cover` bytes, which are the start of
    /// other containers over and over.
    fn tagged(file: &[u8], cover: usize, footer: bool) -> Vec<u8> {
        let size = cover as u32;
        let mut data = b"ID3\x04\0".to_vec();
        data.push(if footer { 0x10 } else { 0 });
        data.extend([21, 14, 7, 0].map(|shift| (size >> shift & 0x7f) as u8));
        data.extend(b"OggSfLaCRIFF\xff\xfb\x90\x44".iter().cycle().take(cover));
        if footer {
            data.extend(b"3DI\x04\0\x10\0\0\0\0");
        }
        data.extend(file);
        data
    }

    #[test]
    fn a_large_cover_is_stepped_over_instead_of_read() {
        const COVER: usize = 3 << 20;
        for (file, extension) in [
            ("tone.mp3", "mp3"),
            ("tone.flac", "flac"),
            ("tone.aac", "aac"),
        ] {
            let plain = std::fs::read(format!("tests/fixtures/{file}")).unwrap();
            let (needed, packets) = opened(plain.clone(), extension, true);
            assert!(packets > 30, "{file}: {packets}");
            for footer in [false, true] {
                let data = tagged(&plain, COVER, footer);
                let (read, with_tag) = opened(data.clone(), extension, true);
                assert_eq!(with_tag, packets, "{file}");
                assert!(read <= needed + 2 * RING, "{file}: {read} against {needed}");
                // Reading past it finds the same audio.
                assert_eq!(opened(data, extension, false).1, packets, "{file}");
            }
        }
    }

    #[test]
    fn a_large_picture_inside_a_container_is_stepped_over() {
        const COVER: usize = 3 << 20;
        let sized = |length: usize| (length as u32).to_be_bytes();
        let atom = |kind: &[u8; 4], body: &[u8]| [&sized(body.len() + 8)[..], kind, body].concat();
        let read = |file: &str| std::fs::read(format!("tests/fixtures/{file}")).unwrap();

        // A picture block behind the stream information of a FLAC file.
        let flac = read("tone.flac");
        let info = 4 + 4 + 34;
        assert_eq!(flac[4] & 0x7f, 0, "stream information comes first");
        let picture = [
            &sized(3)[..],
            &sized(9),
            b"image/png",
            &[0; 20],
            &sized(COVER),
            &vec![0; COVER],
        ]
        .concat();
        let block = [&[6][..], &sized(picture.len())[1..], &picture].concat();
        let covered = [&flac[..info], &block, &flac[info..]].concat();
        let plain = [&flac[..info], &flac[info..]].concat();
        compare("flac", plain, covered);

        // A cover in the tags of an MP4 file, whose movie atom comes last.
        let plain = read("tone_moov_end.m4a");
        let moov = plain
            .windows(4)
            .rposition(|kind| kind == b"moov")
            .expect("a movie atom")
            - 4;
        let handler = atom(b"hdlr", b"\0\0\0\0\0\0\0\0mdirappl\0\0\0\0\0\0\0\0\0");
        let data = atom(
            b"data",
            &[&sized(14)[..], &sized(0), &vec![0; COVER]].concat(),
        );
        let items = atom(b"ilst", &atom(b"covr", &data));
        let meta = atom(b"meta", &[&sized(0)[..], &handler, &items].concat());
        let movie = [&plain[moov + 8..], &atom(b"udta", &meta)].concat();
        let covered = [&plain[..moov], &atom(b"moov", &movie)].concat();
        compare("m4a", plain, covered);

        fn compare(extension: &str, plain: Vec<u8>, covered: Vec<u8>) {
            assert!(covered.len() > plain.len() + COVER);
            let (needed, packets) = opened(plain, extension, true);
            assert!(packets > 30, "{extension}: {packets}");
            let (read, with_cover) = opened(covered, extension, true);
            assert_eq!(with_cover, packets, "{extension}");
            assert!(
                read <= needed + 3 * RING,
                "{extension}: {read} against {needed}"
            );
        }
    }

    #[test]
    fn a_damaged_tag_header_does_not_hide_the_audio() {
        let plain = std::fs::read("tests/fixtures/tone.mp3").unwrap();
        let (_, packets) = opened(plain.clone(), "mp3", true);
        let mut data = b"ID3\x04\0\0\xff\xff\xff\xff".to_vec();
        data.extend(plain);
        assert_eq!(opened(data, "mp3", true).1, packets);
    }
}
