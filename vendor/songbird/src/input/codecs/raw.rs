use std::io::{Seek, SeekFrom};
use symphonia::core::{
    audio::{
        layouts::{CHANNEL_LAYOUT_MONO, CHANNEL_LAYOUT_STEREO},
        sample::SampleFormat,
    },
    codecs::{
        audio::{well_known::CODEC_ID_PCM_F32LE, AudioCodecParameters},
        CodecParameters,
    },
    common::FourCc,
    errors::{self as symph_err, Result as SymphResult, SeekErrorKind},
    formats::{
        prelude::*,
        probe::{ProbeFormatData, ProbeableFormat, Score, Scoreable},
    },
    io::{MediaSource, MediaSourceStream, ReadBytes, ScopedStream, SeekBuffered},
    meta::{Metadata as SymphMetadata, MetadataLog},
};

const RAW_FORMAT_INFO: FormatInfo = FormatInfo {
    format: FormatId::new(FourCc::new(*b"SbRw")),
    short_name: "raw",
    long_name: "Raw arbitrary-length f32 audio container.",
};

impl Scoreable for RawReader<'_> {
    fn score(_src: ScopedStream<&mut MediaSourceStream<'_>>) -> SymphResult<Score> {
        Ok(Score::Supported(255))
    }
}

impl ProbeableFormat<'_> for RawReader<'_> {
    fn try_probe_new(
        source: MediaSourceStream<'_>,
        options: FormatOptions,
    ) -> SymphResult<Box<dyn FormatReader + '_>> {
        Ok(Box::new(RawReader::try_new(source, options)?))
    }

    fn probe_data() -> &'static [ProbeFormatData] {
        &[symphonia_core::support_format!(
            RAW_FORMAT_INFO,
            &["rawf32"],
            &[],
            &[b"SbirdRaw"]
        )]
    }
}

/// Symphonia support for a simple container for raw f32-PCM data of unknown duration.
///
/// Contained files have a simple header:
/// * the 8-byte signature `b"SbirdRaw"`,
/// * the sample rate, as a little-endian `u32`,
/// * the channel count, as a little-endian `u32`.
///
/// The remainder of the file is interleaved little-endian `f32` samples.
pub struct RawReader<'s> {
    source: MediaSourceStream<'s>,
    media_info: MediaInfo,
    track: Track,
    sample_rate: u32,
    chan_count: usize,
    meta: MetadataLog,
    curr_ts: Timestamp,
}

impl<'s> RawReader<'s> {
    /// Reads the header of a raw file.
    pub fn try_new(mut source: MediaSourceStream<'s>, options: FormatOptions) -> SymphResult<Self> {
        let mut magic = [0u8; 8];
        ReadBytes::read_buf_exact(&mut source, &mut magic[..])?;

        if &magic != b"SbirdRaw" {
            source.seek_buffered_rel(-(magic.len() as isize));
            return symph_err::decode_error("rawf32: illegal magic byte sequence.");
        }

        let sample_rate = source.read_u32()?;
        let n_chans = source.read_u32()?;

        let chans = match n_chans {
            1 => CHANNEL_LAYOUT_MONO,
            2 => CHANNEL_LAYOUT_STEREO,
            _ =>
                return symph_err::decode_error(
                    "rawf32: channel layout is not stereo or mono for fmt_pcm",
                ),
        };

        let Some(time_base) = TimeBase::try_from_recip(sample_rate) else {
            return symph_err::decode_error("rawf32: the sample rate is zero");
        };

        let mut codec_params = AudioCodecParameters::new();

        codec_params
            .for_codec(CODEC_ID_PCM_F32LE)
            .with_bits_per_coded_sample((std::mem::size_of::<f32>() as u32) * 8)
            .with_bits_per_sample((std::mem::size_of::<f32>() as u32) * 8)
            .with_sample_rate(sample_rate)
            .with_sample_format(SampleFormat::F32)
            .with_max_frames_per_packet(sample_rate as u64 / 50)
            .with_channels(chans);

        let mut track = Track::new(0);
        track
            .with_time_base(time_base)
            .with_codec_params(CodecParameters::Audio(codec_params));

        Ok(Self {
            source,
            media_info: MediaInfo::from_track(&track),
            track,
            sample_rate,
            chan_count: n_chans as usize,
            meta: options.external_data.metadata.unwrap_or_default(),
            curr_ts: Timestamp::new(0),
        })
    }
}

impl FormatReader for RawReader<'_> {
    fn format_info(&self) -> &FormatInfo {
        &RAW_FORMAT_INFO
    }

    fn media_info(&self) -> &MediaInfo {
        &self.media_info
    }

    fn metadata(&mut self) -> SymphMetadata<'_> {
        self.meta.metadata()
    }

    fn seek(&mut self, _mode: SeekMode, to: SeekTo) -> SymphResult<SeekedTo> {
        let can_backseek = self.source.is_seekable();

        let ts = match to {
            SeekTo::Time { time, .. } => self
                .track
                .time_base
                .and_then(|time_base| time_base.calc_timestamp(time)),
            SeekTo::Timestamp { ts, .. } => Some(ts),
        };
        let Some((ts, frame)) = ts.and_then(|ts| Some((ts, u64::try_from(ts.get()).ok()?))) else {
            return symph_err::seek_error(SeekErrorKind::OutOfRange);
        };

        let backseek_needed = self.curr_ts > ts;

        if backseek_needed && !can_backseek {
            return symph_err::seek_error(SeekErrorKind::ForwardOnly);
        }

        let sample_unit = (std::mem::size_of::<f32>() * self.chan_count) as u64;
        let seek_pos = frame
            .checked_mul(sample_unit)
            .and_then(|pos| pos.checked_add(16));
        let Some(seek_pos) = seek_pos else {
            return symph_err::seek_error(SeekErrorKind::OutOfRange);
        };

        self.source.seek(SeekFrom::Start(seek_pos))?;
        self.curr_ts = ts;

        Ok(SeekedTo {
            track_id: self.track.id,
            required_ts: ts,
            actual_ts: ts,
        })
    }

    fn tracks(&self) -> &[Track] {
        std::slice::from_ref(&self.track)
    }

    fn next_packet(&mut self) -> SymphResult<Option<Packet>> {
        let sample_unit = std::mem::size_of::<f32>() * self.chan_count;

        // Aim for 20ms (50Hz).
        let buf = self
            .source
            .read_boxed_slice((self.sample_rate as usize / 50) * sample_unit)?;
        if buf.is_empty() {
            return Ok(None);
        }

        let dur = Duration::new((buf.len() / sample_unit) as u64);
        let out = Packet::new(self.track.id, self.curr_ts, dur, buf);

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
