mod metadata;
pub use self::metadata::*;

use crate::constants::{SAMPLE_RATE, SAMPLE_RATE_RAW};

use std::{
    io::{ErrorKind as IoErrorKind, Seek, SeekFrom},
    num::NonZeroU32,
    sync::Arc,
};
use symphonia::core::{
    audio::sample::SampleFormat,
    codecs::{
        audio::{well_known::CODEC_ID_OPUS, AudioCodecParameters},
        CodecParameters,
    },
    common::FourCc,
    errors::{self as symph_err, Error as SymphError, Result as SymphResult, SeekErrorKind},
    formats::{
        prelude::*,
        probe::{ProbeFormatData, ProbeableFormat, Score, Scoreable},
    },
    io::{MediaSource, MediaSourceStream, ReadBytes, ScopedStream, SeekBuffered},
    meta::{
        Metadata as SymphMetadata,
        MetadataBuilder,
        MetadataId,
        MetadataInfo,
        MetadataLog,
        StandardTag,
        Tag,
    },
};

const DCA_FORMAT_INFO: FormatInfo = FormatInfo {
    format: FormatId::new(FourCc::new(*b"DCA1")),
    short_name: "dca",
    long_name: "DCA[0/1] Opus Wrapper",
};

const DCA_METADATA_INFO: MetadataInfo = MetadataInfo {
    metadata: MetadataId::new(FourCc::new(*b"DCA1")),
    short_name: "dca",
    long_name: "DCA1 Metadata Block",
};

/// Timestamps count samples at 48 kHz.
const TIME_BASE: TimeBase = TimeBase::from_recip(NonZeroU32::new(SAMPLE_RATE_RAW as u32).unwrap());

impl Scoreable for DcaReader<'_> {
    fn score(_src: ScopedStream<&mut MediaSourceStream<'_>>) -> SymphResult<Score> {
        Ok(Score::Supported(255))
    }
}

impl ProbeableFormat<'_> for DcaReader<'_> {
    fn try_probe_new(
        source: MediaSourceStream<'_>,
        options: FormatOptions,
    ) -> SymphResult<Box<dyn FormatReader + '_>> {
        Ok(Box::new(DcaReader::try_new(source, options)?))
    }

    fn probe_data() -> &'static [ProbeFormatData] {
        &[symphonia_core::support_format!(
            DCA_FORMAT_INFO,
            &["dca"],
            &[],
            &[b"DCA1"]
        )]
    }
}

struct SeekAccel {
    frame_offsets: Vec<(Timestamp, u64)>,
    period: Duration,
    next_ts: Timestamp,
}

impl SeekAccel {
    fn new(options: &FormatOptions, first_frame_byte_pos: u64) -> Self {
        let samples_per_ms = SAMPLE_RATE_RAW as u64 / 1000;
        let period = Duration::new(u64::from(options.seek_index_fill_period_ms) * samples_per_ms);
        let start = Timestamp::new(0);

        Self {
            frame_offsets: vec![(start, first_frame_byte_pos)],
            period,
            next_ts: start.saturating_add(period),
        }
    }

    fn update(&mut self, ts: Timestamp, pos: u64) {
        if ts >= self.next_ts {
            self.next_ts = self.next_ts.saturating_add(self.period);
            self.frame_offsets.push((ts, pos));
        }
    }

    /// The last known frame at or before `ts`, which is never before the start.
    fn get_seek_pos(&self, ts: Timestamp) -> (Timestamp, u64) {
        let index = self.frame_offsets.partition_point(|&(o_ts, _)| o_ts <= ts) - 1;
        self.frame_offsets[index]
    }
}

/// [DCA\[0/1\]](https://github.com/bwmarrin/dca) Format reader for Symphonia.
pub struct DcaReader<'s> {
    source: MediaSourceStream<'s>,
    media_info: MediaInfo,
    track: Track,
    metas: MetadataLog,
    seek_accel: SeekAccel,
    curr_ts: Timestamp,
    max_ts: Option<Timestamp>,
    held_packet: Option<Packet>,
}

impl<'s> DcaReader<'s> {
    /// Reads the header of a DCA file.
    pub fn try_new(mut source: MediaSourceStream<'s>, options: FormatOptions) -> SymphResult<Self> {
        // Read in the magic number to verify it's a DCA file.
        let magic = source.read_quad_bytes()?;

        let read_meta = match &magic {
            b"DCA1" => true,
            _ if &magic[..3] == b"DCA" => {
                return symph_err::unsupported_error("unsupported DCA version");
            },
            _ => {
                source.seek_buffered_rel(-4);
                false
            },
        };

        let mut codec_params = AudioCodecParameters::new();

        codec_params
            .for_codec(CODEC_ID_OPUS)
            .with_max_frames_per_packet(1)
            .with_sample_rate(SAMPLE_RATE_RAW as u32)
            .with_sample_format(SampleFormat::F32);

        let seek_options = options.clone();
        let mut metas = options.external_data.metadata.unwrap_or_default();

        if read_meta {
            let size = source.read_u32()?;

            // Sanity check
            if (size as i32) < 2 {
                return symph_err::decode_error("missing DCA1 metadata block");
            }

            let raw_json = source.read_boxed_slice_exact(size as usize)?;

            let metadata: DcaMetadata = serde_json::from_slice::<DcaMetadata>(&raw_json)
                .map_err(|_| SymphError::DecodeError("malformed DCA1 metadata block"))?;

            let mut revision = MetadataBuilder::new(DCA_METADATA_INFO);

            if let Some(info) = metadata.info {
                if let Some(t) = info.title {
                    revision.add_tag(tag("title", t, StandardTag::TrackTitle));
                }
                if let Some(t) = info.album {
                    revision.add_tag(tag("album", t, StandardTag::Album));
                }
                if let Some(t) = info.artist {
                    revision.add_tag(tag("artist", t, StandardTag::Artist));
                }
                if let Some(t) = info.genre {
                    revision.add_tag(tag("genre", t, StandardTag::Genre));
                }
                if let Some(t) = info.comments {
                    revision.add_tag(tag("comments", t, StandardTag::Comment));
                }
                if let Some(_t) = info.cover {
                    // TODO: Add visual, figure out MIME types.
                }
            }

            if let Some(origin) = metadata.origin {
                if let Some(t) = origin.url {
                    revision.add_tag(tag("url", t, StandardTag::Url));
                }
            }

            metas.push(revision.build());
        }

        let bytes_read = source.pos();

        let mut track = Track::new(0);
        track
            .with_time_base(TIME_BASE)
            .with_codec_params(CodecParameters::Audio(codec_params));

        Ok(Self {
            source,
            media_info: MediaInfo::from_track(&track),
            track,
            metas,
            seek_accel: SeekAccel::new(&seek_options, bytes_read),
            curr_ts: Timestamp::new(0),
            max_ts: None,
            held_packet: None,
        })
    }
}

fn tag(key: &str, value: String, standard: fn(Arc<String>) -> StandardTag) -> Tag {
    let value = Arc::new(value);
    Tag::new_from_parts(key, value.clone(), Some(standard(value)))
}

impl FormatReader for DcaReader<'_> {
    fn format_info(&self) -> &FormatInfo {
        &DCA_FORMAT_INFO
    }

    fn media_info(&self) -> &MediaInfo {
        &self.media_info
    }

    fn metadata(&mut self) -> SymphMetadata<'_> {
        self.metas.metadata()
    }

    fn seek(&mut self, _mode: SeekMode, to: SeekTo) -> SymphResult<SeekedTo> {
        let can_backseek = self.source.is_seekable();

        let ts = match to {
            SeekTo::Time { time, .. } => TIME_BASE.calc_timestamp(time),
            SeekTo::Timestamp { ts, .. } => Some(ts),
        };
        let Some(ts) = ts.filter(|ts| !ts.is_negative()) else {
            return symph_err::seek_error(SeekErrorKind::OutOfRange);
        };

        if let Some(max_ts) = self.max_ts {
            if ts > max_ts {
                return symph_err::seek_error(SeekErrorKind::OutOfRange);
            }
        }

        let backseek_needed = self.curr_ts > ts;

        if backseek_needed && !can_backseek {
            return symph_err::seek_error(SeekErrorKind::ForwardOnly);
        }

        let (accel_seek_ts, accel_seek_pos) = self.seek_accel.get_seek_pos(ts);

        if backseek_needed || accel_seek_pos > self.source.pos() {
            self.source.seek(SeekFrom::Start(accel_seek_pos))?;
            self.curr_ts = accel_seek_ts;
        }

        while let Ok(Some(pkt)) = self.next_packet() {
            let pts = pkt.pts;
            let track_id = pkt.track_id;

            if (pts..pts.saturating_add(pkt.dur)).contains(&ts) {
                self.held_packet = Some(pkt);
                return Ok(SeekedTo {
                    track_id,
                    required_ts: ts,
                    actual_ts: pts,
                });
            }
        }

        symph_err::seek_error(SeekErrorKind::OutOfRange)
    }

    fn tracks(&self) -> &[Track] {
        // DCA files can hold only one track by design.
        std::slice::from_ref(&self.track)
    }

    fn next_packet(&mut self) -> SymphResult<Option<Packet>> {
        if let Some(pkt) = self.held_packet.take() {
            return Ok(Some(pkt));
        }

        let frame_pos = self.source.pos();

        let p_len = match self.source.read_u16() {
            Ok(len) => len as i16,
            Err(eof) if eof.kind() == IoErrorKind::UnexpectedEof => {
                self.max_ts = Some(self.curr_ts);
                return Ok(None);
            },
            Err(e) => return Err(e.into()),
        };

        if p_len < 0 {
            return symph_err::decode_error("DCA frame header had a negative length.");
        }

        let buf = self.source.read_boxed_slice_exact(p_len as usize)?;

        if buf.is_empty() || buf.len() > i32::MAX as usize {
            return symph_err::decode_error(
                "Packet was not a valid Opus packet: too large for opus2.",
            );
        }

        let sample_ct = opus2::packet::get_nb_samples(&buf, SAMPLE_RATE).or_else(|_| {
            symph_err::decode_error(
                "Packet was not a valid Opus packet: couldn't read sample count.",
            )
        })?;

        let dur = Duration::new(sample_ct as u64);
        let out = Packet::new(self.track.id, self.curr_ts, dur, buf);

        self.seek_accel.update(self.curr_ts, frame_pos);

        self.curr_ts = self.curr_ts.saturating_add(dur);

        Ok(Some(out))
    }

    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        self.source
    }
}

#[cfg(test)]
mod tests {
    use crate::input::input_tests::*;
    use crate::{constants::test_data::FILE_DCA_TARGET, input::File};

    // NOTE: this covers youtube audio in a non-copyright-violating way, since
    // those depend on an HttpRequest internally anyhow.
    #[tokio::test]
    #[ntest::timeout(10_000)]
    async fn dca_track_plays() {
        track_plays_passthrough(|| File::new(FILE_DCA_TARGET)).await;
    }

    #[tokio::test]
    #[ntest::timeout(10_000)]
    async fn dca_forward_seek_correct() {
        forward_seek_correct(|| File::new(FILE_DCA_TARGET)).await;
    }

    #[tokio::test]
    #[ntest::timeout(10_000)]
    async fn dca_backward_seek_correct() {
        backward_seek_correct(|| File::new(FILE_DCA_TARGET)).await;
    }

    #[tokio::test]
    #[ntest::timeout(10_000)]
    async fn opus_passthrough_when_other_tracks_paused() {
        track_plays_passthrough_when_is_only_active(|| File::new(FILE_DCA_TARGET)).await;
    }
}
