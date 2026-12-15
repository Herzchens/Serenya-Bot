//! Container demuxing (symphonia) and decoding to interleaved stereo `f32`.

use std::io::ErrorKind;
use std::time::Duration;

use resonare::Codec;
use symphonia::core::audio::Channels;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CODEC_TYPE_AAC, CODEC_TYPE_ALAC, CODEC_TYPE_FLAC, CODEC_TYPE_MP1, CODEC_TYPE_MP2,
    CODEC_TYPE_MP3, CODEC_TYPE_NULL, CODEC_TYPE_OPUS, CODEC_TYPE_VORBIS, CodecParameters,
    CodecType, Decoder, DecoderOptions,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, Packet, SeekMode, SeekTo, Track};
use symphonia::core::io::{
    MediaSource as SymphoniaSource, MediaSourceStream, MediaSourceStreamOptions,
};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

use crate::error::{AudioError, Fault};

pub(crate) const OUTPUT_RATE: u32 = 48_000;
/// Longest Opus frame: 120 ms at 48 kHz.
const OPUS_MAX_FRAMES: usize = 5_760;
const MAX_BAD_PACKETS: u32 = 64;

#[derive(Debug, Clone)]
pub(crate) struct TrackDetails {
    pub codec: Codec,
    pub sample_rate: u32,
    pub channels: u8,
    pub duration: Option<Duration>,
    /// Opus priming samples at 48 kHz.
    pub pre_skip: u32,
    /// Non-zero Opus header gain cannot be forwarded as raw packets.
    pub opus_gain_db: f32,
    /// Symphonia cannot seek ADPCM blocks; such a stream is read forward.
    pub exact_seek: bool,
}

enum TrackDecoder {
    Opus {
        decoder: opus2::Decoder,
        gain: f32,
        buffer: Vec<f32>,
    },
    Native {
        decoder: Box<dyn Decoder>,
        samples: Option<SampleBuffer<f32>>,
    },
}

pub(crate) struct Media {
    format: Box<dyn FormatReader>,
    track_id: u32,
    time_base: TimeBase,
    /// `None` once packets are passed on undecoded.
    decoder: Option<TrackDecoder>,
    pub details: TrackDetails,
    fault: Fault,
}

fn decode_error(error: SymphoniaError) -> AudioError {
    match error {
        SymphoniaError::Unsupported(what) => AudioError::Unsupported(what.into()),
        other => AudioError::Decode(other.to_string()),
    }
}

fn codec_of(kind: CodecType) -> Codec {
    match kind {
        CODEC_TYPE_OPUS => Codec::Opus,
        CODEC_TYPE_AAC => Codec::Aac,
        // All three MPEG audio layers share one decoder family.
        CODEC_TYPE_MP1 | CODEC_TYPE_MP2 | CODEC_TYPE_MP3 => Codec::Mp3,
        CODEC_TYPE_ALAC => Codec::Alac,
        CODEC_TYPE_VORBIS => Codec::Vorbis,
        CODEC_TYPE_FLAC => Codec::Flac,
        other => match symphonia::default::get_codecs().get_codec(other) {
            Some(d) if d.short_name.contains("pcm") => Codec::Pcm,
            _ => Codec::Unknown,
        },
    }
}

fn is_playable(params: &CodecParameters) -> bool {
    params.codec == CODEC_TYPE_OPUS
        || (params.codec != CODEC_TYPE_NULL
            && symphonia::default::get_codecs()
                .get_codec(params.codec)
                .is_some())
}

fn select(format: &dyn FormatReader) -> Result<&Track, AudioError> {
    format
        .default_track()
        .filter(|t| is_playable(&t.codec_params))
        .or_else(|| {
            format
                .tracks()
                .iter()
                .find(|t| is_playable(&t.codec_params))
        })
        .ok_or_else(|| AudioError::Unsupported("no supported audio track".into()))
}

fn build_decoder(params: &CodecParameters) -> Result<(TrackDecoder, TrackDetails), AudioError> {
    let mut details = TrackDetails {
        codec: codec_of(params.codec),
        sample_rate: params.sample_rate.unwrap_or(0),
        channels: params.channels.map_or(0, |c| c.count() as u8),
        duration: None,
        pre_skip: 0,
        opus_gain_db: 0.0,
        exact_seek: !symphonia::default::get_codecs()
            .get_codec(params.codec)
            .is_some_and(|d| d.short_name.starts_with("adpcm")),
    };
    if params.codec == CODEC_TYPE_OPUS {
        let head = params
            .extra_data
            .as_deref()
            .filter(|h| h.len() >= 19 && h.starts_with(b"OpusHead"));
        if let Some(head) = head {
            details.channels = head[9];
            details.pre_skip = u32::from(u16::from_le_bytes([head[10], head[11]]));
            details.opus_gain_db = f32::from(i16::from_le_bytes([head[16], head[17]])) / 256.0;
        }
        if details.channels > 2 {
            return Err(AudioError::Unsupported("multichannel Opus".into()));
        }
        details.sample_rate = OUTPUT_RATE;
        let decoder = opus2::Decoder::new(OUTPUT_RATE, opus2::Channels::Stereo)
            .map_err(|e| AudioError::Internal(e.to_string()))?;
        let decoder = TrackDecoder::Opus {
            decoder,
            gain: 10f32.powf(details.opus_gain_db / 20.0),
            buffer: vec![0.0; OPUS_MAX_FRAMES * 2],
        };
        return Ok((decoder, details));
    }
    let decoder = symphonia::default::get_codecs()
        .make(params, &DecoderOptions::default())
        .map_err(decode_error)?;
    Ok((
        TrackDecoder::Native {
            decoder,
            samples: None,
        },
        details,
    ))
}

fn track_duration(params: &CodecParameters, pre_skip: u32) -> Option<Duration> {
    let time = params.time_base?.calc_time(params.n_frames?);
    let total = Duration::try_from_secs_f64(time.seconds as f64 + time.frac).ok()?;
    Some(total.saturating_sub(Duration::from_secs_f64(
        f64::from(pre_skip) / f64::from(OUTPUT_RATE),
    )))
}

/// How much of one speaker goes to the left and right output.
fn stereo_gains(speaker: Channels) -> (f32, f32) {
    const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let left = Channels::REAR_LEFT | Channels::SIDE_LEFT | Channels::FRONT_LEFT_CENTRE;
    let right = Channels::REAR_RIGHT | Channels::SIDE_RIGHT | Channels::FRONT_RIGHT_CENTRE;
    match speaker {
        s if s == Channels::FRONT_LEFT => (1.0, 0.0),
        s if s == Channels::FRONT_RIGHT => (0.0, 1.0),
        s if s == Channels::FRONT_CENTRE => (SIDE, SIDE),
        s if s == Channels::REAR_CENTRE => (0.5, 0.5),
        s if left.contains(s) => (SIDE, 0.0),
        s if right.contains(s) => (0.0, SIDE),
        // LFE and height speakers are dropped.
        _ => (0.0, 0.0),
    }
}

/// Appends interleaved frames of any speaker layout to `out` as stereo.
/// Samples are interleaved in the bit order of `layout`.
fn push_stereo(samples: &[f32], layout: Channels, out: &mut Vec<f32>) {
    match layout.count() {
        0 => {}
        1 => out.extend(samples.iter().flat_map(|&s| [s, s])),
        2 => out.extend_from_slice(samples),
        channels => {
            let mut gains = [(0.0f32, 0.0f32); u32::BITS as usize];
            let speakers = (0..u32::BITS)
                .filter_map(|bit| Channels::from_bits(1 << bit))
                .filter(|speaker| layout.contains(*speaker));
            for (gain, speaker) in gains.iter_mut().zip(speakers) {
                *gain = stereo_gains(speaker);
            }
            let gains = &gains[..channels];
            let (left, right) = gains
                .iter()
                .fold((0.0, 0.0), |sum, g| (sum.0 + g.0, sum.1 + g.1));
            // Never louder than full scale.
            let norm = 1.0 / f32::max(left, right).max(1.0);
            for frame in samples.chunks_exact(channels) {
                let (mut l, mut r) = (0.0, 0.0);
                for (&sample, gain) in frame.iter().zip(gains) {
                    l += sample * gain.0;
                    r += sample * gain.1;
                }
                out.push(l * norm);
                out.push(r * norm);
            }
        }
    }
}

/// Symphonia's read-ahead ring, which every demuxer reads through.
pub const RING: usize = 64 * 1024;

/// Ring for Matroska and WebM, whose demuxer never reads back: 8 KiB ahead and
/// 8 KiB behind, against 32 KiB each for the default.
const MATROSKA_RING: usize = 16 * 1024;

/// The ring for a stream that starts with `head`. Other formats read back
/// after a lost sync, some without asking for room first, so they keep the
/// default.
pub fn ring_for(head: &[u8]) -> usize {
    if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        MATROSKA_RING
    } else {
        RING
    }
}

impl Media {
    pub fn open(
        source: Box<dyn SymphoniaSource>,
        extension: Option<&str>,
        fault: Fault,
        gapless: bool,
        buffer_len: usize,
    ) -> Result<Self, AudioError> {
        let stream = MediaSourceStream::new(source, MediaSourceStreamOptions { buffer_len });
        let mut hint = Hint::new();
        if let Some(extension) = extension {
            hint.with_extension(extension);
        }
        let options = FormatOptions {
            // Trims MP3 encoder delay; Opus pre-skip is handled here instead.
            enable_gapless: gapless && extension == Some("mp3"),
            ..Default::default()
        };
        let probed = symphonia::default::get_probe().format(
            &hint,
            stream,
            &options,
            &MetadataOptions::default(),
        );
        // A demuxer may swallow a transport error, so the fault wins.
        fault.check()?;
        let format = probed
            .map_err(|e| match e {
                SymphoniaError::IoError(e) => AudioError::Decode(e.to_string()),
                other => decode_error(other),
            })?
            .format;
        let track = select(format.as_ref())?;
        let (track_id, params) = (track.id, track.codec_params.clone());
        let (decoder, mut details) = build_decoder(&params)?;
        details.duration = track_duration(&params, details.pre_skip);
        let time_base = params
            .time_base
            .unwrap_or_else(|| TimeBase::new(1, details.sample_rate.max(1)));
        Ok(Self {
            format,
            track_id,
            time_base,
            decoder: Some(decoder),
            details,
            fault,
        })
    }

    /// Frees the decoder: the packets are going to be passed on as they are.
    pub fn drop_decoder(&mut self) {
        self.decoder = None;
    }

    /// Next packet of the audio track; `None` only at a genuine end of stream.
    pub fn next_packet(&mut self) -> Result<Option<Packet>, AudioError> {
        let mut bad = 0;
        loop {
            let result = self.format.next_packet();
            self.fault.check()?;
            match result {
                Ok(packet) if packet.track_id() == self.track_id => return Ok(Some(packet)),
                Ok(_) => {}
                Err(SymphoniaError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(SymphoniaError::DecodeError(_)) if bad < MAX_BAD_PACKETS => bad += 1,
                // Chained Ogg: a new logical stream follows.
                Err(SymphoniaError::ResetRequired) => {
                    let track = select(self.format.as_ref())?;
                    let (id, params) = (track.id, track.codec_params.clone());
                    let (decoder, details) = build_decoder(&params)?;
                    self.track_id = id;
                    self.decoder = self.decoder.is_some().then_some(decoder);
                    self.details = TrackDetails {
                        duration: None,
                        ..details
                    };
                }
                Err(e) => return Err(decode_error(e)),
            }
        }
    }

    /// Packet timestamp in 48 kHz frames.
    pub fn timestamp48(&self, packet: &Packet) -> i64 {
        let time = self.time_base.calc_time(packet.ts());
        let seconds = time.seconds as f64 + time.frac;
        (seconds * f64::from(OUTPUT_RATE)).round() as i64
    }

    /// Packet duration in 48 kHz frames according to the container.
    pub fn duration48(&self, packet: &Packet) -> u64 {
        let time = self.time_base.calc_time(packet.dur());
        let seconds = time.seconds as f64 + time.frac;
        (seconds * f64::from(OUTPUT_RATE)).round() as u64
    }

    /// Decodes into `out` (cleared first) and returns the sample rate, or
    /// `None` when the packet is damaged and should be skipped.
    pub fn decode(
        &mut self,
        packet: &Packet,
        out: &mut Vec<f32>,
    ) -> Result<Option<u32>, AudioError> {
        out.clear();
        let Some(decoder) = &mut self.decoder else {
            return Err(AudioError::Internal("the decoder was dropped".into()));
        };
        match decoder {
            TrackDecoder::Opus {
                decoder,
                gain,
                buffer,
            } => {
                let Ok(frames) = decoder.decode_float(packet.buf(), buffer, false) else {
                    return Ok(None);
                };
                out.extend(buffer[..frames * 2].iter().map(|s| s * *gain));
                Ok(Some(OUTPUT_RATE))
            }
            TrackDecoder::Native { decoder, samples } => {
                let audio = match decoder.decode(packet) {
                    Ok(audio) => audio,
                    Err(SymphoniaError::DecodeError(_) | SymphoniaError::IoError(_)) => {
                        return Ok(None);
                    }
                    Err(e) => return Err(decode_error(e)),
                };
                let spec = *audio.spec();
                let channels = spec.channels.count();
                let needed = audio.capacity() * channels;
                if samples.as_ref().is_none_or(|s| s.capacity() < needed) {
                    *samples = Some(SampleBuffer::new(audio.capacity() as u64, spec));
                }
                if let Some(buffer) = samples {
                    buffer.copy_interleaved_ref(audio);
                    push_stereo(buffer.samples(), spec.channels, out);
                }
                self.details.sample_rate = spec.rate;
                self.details.channels = channels as u8;
                Ok(Some(spec.rate))
            }
        }
    }

    /// Container-level seek, returning where the demuxer landed in 48 kHz
    /// frames. The caller falls back to reading forward on failure.
    ///
    /// A demuxer that can only read forward, such as Matroska without Cues,
    /// reports success from past `to` when asked to go back, so the caller
    /// checks the landing against its own target.
    pub fn seek(&mut self, to: Duration) -> Result<i64, AudioError> {
        let time = Time::new(to.as_secs(), f64::from(to.subsec_nanos()) / 1e9);
        let result = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time,
                track_id: Some(self.track_id),
            },
        );
        self.fault.check()?;
        let seeked = result.map_err(decode_error)?;
        let landed = self.time_base.calc_time(seeked.actual_ts);
        let landed48 =
            ((landed.seconds as f64 + landed.frac) * f64::from(OUTPUT_RATE)).round() as i64;
        match &mut self.decoder {
            None => {}
            Some(TrackDecoder::Opus { decoder, .. }) => {
                decoder
                    .reset_state()
                    .map_err(|e| AudioError::Internal(e.to_string()))?;
            }
            Some(TrackDecoder::Native { decoder, .. }) => decoder.reset(),
        }
        Ok(landed48)
    }
}

#[cfg(test)]
mod downmix_tests {
    use super::*;

    fn front() -> Channels {
        Channels::FRONT_LEFT | Channels::FRONT_RIGHT
    }

    #[test]
    fn a_rear_left_speaker_stays_on_the_left() {
        // Quad is FL FR BL BR; only BL sounds.
        let quad = front() | Channels::REAR_LEFT | Channels::REAR_RIGHT;
        let mut out = Vec::new();
        push_stereo(&[0.0, 0.0, 1.0, 0.0], quad, &mut out);
        assert!(out[0] > 0.0 && out[1] == 0.0, "{out:?}");
    }

    #[test]
    fn surround_keeps_sides_apart_and_drops_lfe() {
        let surround = front()
            | Channels::FRONT_CENTRE
            | Channels::LFE1
            | Channels::REAR_LEFT
            | Channels::REAR_RIGHT;
        let mut out = Vec::new();
        push_stereo(&[0.0, 0.0, 0.0, 1.0, 0.0, 1.0], surround, &mut out);
        assert!(out[0] == 0.0 && out[1] > 0.0, "{out:?}");
        out.clear();
        push_stereo(&[1.0; 6], surround, &mut out);
        assert!((out[0] - 1.0).abs() < 1e-6 && (out[1] - 1.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;

    #[test]
    fn only_matroska_gets_the_small_ring_and_demuxes_the_same() {
        for (file, ring) in [
            ("tone.webm", MATROSKA_RING),
            ("tone.mka", MATROSKA_RING),
            ("tone_vorbis.webm", MATROSKA_RING),
            ("tone.opus", RING),
            ("tone.flac", RING),
        ] {
            let data = std::fs::read(format!("tests/fixtures/{file}")).unwrap();
            assert_eq!(ring_for(&data), ring, "{file}");
            let small = demuxed(&data, MATROSKA_RING.min(ring));
            assert_eq!(small, demuxed(&data, RING), "{file}");
            assert!(small.0 > 30, "{file}: {small:?}");
        }
    }

    /// Packets and bytes the demuxer reads with a ring of `buffer_len`.
    fn demuxed(data: &[u8], buffer_len: usize) -> (usize, usize) {
        let source = Box::new(std::io::Cursor::new(data.to_vec()));
        let mut media = Media::open(source, None, Fault::default(), true, buffer_len).unwrap();
        let (mut packets, mut bytes) = (0, 0);
        while let Some(packet) = media.next_packet().unwrap() {
            packets += 1;
            bytes += packet.buf().len();
        }
        (packets, bytes)
    }
}

#[cfg(all(test, unix))]
mod hostile_tests {
    use super::*;
    use std::io::Cursor;
    use std::process::Command;

    const INSIDE: &str = "SERENYA_SMALL_HOST";

    /// Runs `test` again in a child limited to 2 GiB of address space, as on a
    /// small server: a host that overcommits would otherwise grant the huge
    /// allocations these files ask for and hide the abort. Only Linux enforces
    /// the limit; elsewhere the test runs as it is.
    fn on_small_host(test: &str, body: impl FnOnce()) {
        if !cfg!(target_os = "linux") || std::env::var_os(INSIDE).is_some() {
            body();
            return;
        }
        let exe = std::env::current_exe().expect("test binary path");
        let status = Command::new("sh")
            .arg("-c")
            .arg("ulimit -v 2097152 && exec \"$0\" --exact \"$1\" --test-threads=1 -q")
            .arg(exe)
            .arg(format!("demux::hostile_tests::{test}"))
            .env(INSIDE, "1")
            .status()
            .expect("run the test under a memory limit");
        assert!(status.success(), "{test} failed on a 2 GiB host: {status}");
    }

    fn open(data: Vec<u8>, extension: &str) -> Result<Media, AudioError> {
        Media::open(
            Box::new(Cursor::new(data)),
            Some(extension),
            Fault::default(),
            true,
            RING,
        )
    }

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(body.len() + 8)
            .expect("small atom")
            .to_be_bytes()
            .to_vec();
        out.extend(kind);
        out.extend(body);
        out
    }

    #[test]
    fn a_matroska_element_claiming_petabytes_is_refused() {
        on_small_host("a_matroska_element_claiming_petabytes_is_refused", || {
            // An EBML header whose DocType claims 2^55 bytes; the file
            // ends right after it.
            let mut data = vec![0x1A, 0x45, 0xDF, 0xA3];
            data.extend([0x01, 0x80, 0, 0, 0, 0, 0, 0x0C]);
            data.extend([0x42, 0x82]);
            data.extend([0x01, 0x80, 0, 0, 0, 0, 0, 0]);
            data.extend(b"webm");
            assert!(open(data, "webm").is_err());
        });
    }

    #[test]
    fn an_mp4_table_claiming_billions_of_entries_is_refused() {
        on_small_host(
            "an_mp4_table_claiming_billions_of_entries_is_refused",
            || {
                // A sample-to-chunk table of 2^32 - 1 entries, 64 GiB, inside a
                // 16-byte atom.
                let mut stsc = vec![0u8; 4];
                stsc.extend(u32::MAX.to_be_bytes());
                let stbl = atom(b"stbl", &atom(b"stsc", &stsc));
                let trak = atom(b"trak", &atom(b"mdia", &atom(b"minf", &stbl)));
                let mut data = atom(b"ftyp", b"isom\0\0\0\0isom");
                data.extend(atom(b"moov", &trak));
                assert!(open(data, "mp4").is_err());
            },
        );
    }
}
