//! Container demuxing (symphonia) and decoding to interleaved stereo `f32`.

use std::io::ErrorKind;
use std::time::Duration;

use resonare::Codec;
use symphonia::core::audio::{ChannelLabel, Channels, Position};
use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_AAC, CODEC_ID_ALAC, CODEC_ID_FLAC, CODEC_ID_MP1, CODEC_ID_MP2, CODEC_ID_MP3,
    CODEC_ID_OPUS, CODEC_ID_VORBIS,
};
use symphonia::core::codecs::audio::{
    AudioCodecId, AudioCodecParameters, AudioDecoder, AudioDecoderOptions,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::{FORMAT_ID_MKV, FORMAT_ID_OGG};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, Track, TrackType};
use symphonia::core::io::{
    MediaSource as SymphoniaSource, MediaSourceStream, MediaSourceStreamOptions,
};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
use symphonia::core::units::{Time, TimeBase};

use crate::error::{AudioError, Fault};
use crate::probe::PROBE;

pub(crate) const OUTPUT_RATE: u32 = 48_000;
/// Longest Opus frame: 120 ms at 48 kHz.
const OPUS_MAX_FRAMES: usize = 5_760;
const MAX_BAD_PACKETS: u32 = 64;
/// More speakers than any recording has.
const MAX_CHANNELS: usize = 64;
/// Longer than any packet of a format whose files say how long theirs are.
const MAX_PACKET_FRAMES: u64 = 1 << 17;

#[derive(Debug, Clone)]
pub(crate) struct TrackDetails {
    pub codec: Codec,
    pub sample_rate: u32,
    pub channels: u8,
    pub duration: Option<Duration>,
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
        decoder: Box<dyn AudioDecoder>,
        /// Interleaved samples of a layout that still has to be mixed down.
        surround: Vec<f32>,
        /// Leaves out what the encoder added before and after the audio.
        gapless: bool,
    },
}

/// A track that can be played, with what it takes to play it.
struct Selected {
    id: u32,
    time_base: TimeBase,
    /// Opus priming, in 48 kHz frames, that the container counts as audio.
    priming: u32,
    decoder: TrackDecoder,
    details: TrackDetails,
}

pub(crate) struct Media {
    format: Box<dyn FormatReader>,
    track_id: u32,
    time_base: TimeBase,
    priming: u32,
    gapless: bool,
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

/// Symphonia's name of a codec it can decode.
fn decodable(id: AudioCodecId) -> Option<&'static str> {
    symphonia::default::get_codecs()
        .get_audio_decoder(id)
        .map(|decoder| decoder.codec.info.short_name)
}

fn codec_of(id: AudioCodecId) -> Codec {
    match id {
        CODEC_ID_OPUS => Codec::Opus,
        CODEC_ID_AAC => Codec::Aac,
        // All three MPEG audio layers share one decoder family.
        CODEC_ID_MP1 | CODEC_ID_MP2 | CODEC_ID_MP3 => Codec::Mp3,
        CODEC_ID_ALAC => Codec::Alac,
        CODEC_ID_VORBIS => Codec::Vorbis,
        CODEC_ID_FLAC => Codec::Flac,
        other => match decodable(other) {
            Some(name) if name.contains("pcm") => Codec::Pcm,
            _ => Codec::Unknown,
        },
    }
}

/// The codec parameters of a track that can be played.
fn playable(track: &Track) -> Option<(&Track, &AudioCodecParameters)> {
    let params = track.codec_params.as_ref()?.audio()?;
    (params.codec == CODEC_ID_OPUS || decodable(params.codec).is_some()).then_some((track, params))
}

fn select(format: &dyn FormatReader, gapless: bool) -> Result<Selected, AudioError> {
    let (track, params) = format
        .default_track(TrackType::Audio)
        .and_then(playable)
        .or_else(|| format.tracks().iter().find_map(playable))
        .ok_or_else(|| AudioError::Unsupported("no supported audio track".into()))?;
    let (decoder, pre_skip, mut details) = build_decoder(params, gapless)?;
    // Ogg and Matroska count from the first frame that is heard.
    let primed = [FORMAT_ID_OGG, FORMAT_ID_MKV].contains(&format.format_info().format);
    let priming = if primed { 0 } else { pre_skip };
    details.duration = duration_of(track, format).map(|total| {
        total.saturating_sub(Duration::from_secs_f64(
            f64::from(priming) / f64::from(OUTPUT_RATE),
        ))
    });
    Ok(Selected {
        id: track.id,
        time_base: track
            .time_base
            .or_else(|| TimeBase::try_from_recip(details.sample_rate))
            .unwrap_or_default(),
        priming,
        decoder,
        details,
    })
}

/// How long a track is, or else the whole file. A stream says zero.
fn duration_of(track: &Track, format: &dyn FormatReader) -> Option<Duration> {
    let media = format.media_info();
    let known = |base: Option<TimeBase>, ticks: Option<symphonia::core::units::Duration>| {
        let time = base?.calc_duration(ticks?)?;
        u64::try_from(time.as_nanos())
            .ok()
            .filter(|nanos| *nanos > 0)
            .map(Duration::from_nanos)
    };
    known(track.time_base, track.duration).or_else(|| known(media.time_base, media.duration))
}

/// The decoder of a track, its Opus priming at 48 kHz and what it sounds like.
fn build_decoder(
    params: &AudioCodecParameters,
    gapless: bool,
) -> Result<(TrackDecoder, u32, TrackDetails), AudioError> {
    let mut details = TrackDetails {
        codec: codec_of(params.codec),
        sample_rate: params.sample_rate.unwrap_or(0),
        channels: params.channels.as_ref().map_or(0, |c| c.count() as u8),
        duration: None,
        opus_gain_db: 0.0,
        exact_seek: !decodable(params.codec).is_some_and(|name| name.starts_with("adpcm")),
    };
    if params.codec == CODEC_ID_OPUS {
        let mut pre_skip = 0;
        let head = params
            .extra_data
            .as_deref()
            .filter(|h| h.len() >= 19 && h.starts_with(b"OpusHead"));
        if let Some(head) = head {
            details.channels = head[9];
            pre_skip = u32::from(u16::from_le_bytes([head[10], head[11]]));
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
        return Ok((decoder, pre_skip, details));
    }
    // A decoder makes room for what the file claims before it has seen any of it.
    let speakers = params.channels.as_ref().map_or(0, Channels::count);
    let frames = params.max_frames_per_packet.unwrap_or(0);
    if speakers > MAX_CHANNELS || frames > MAX_PACKET_FRAMES {
        return Err(AudioError::Unsupported(format!(
            "{speakers} channels, {frames} frames in a packet"
        )));
    }
    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default().gapless(gapless))
        .map_err(decode_error)?;
    let decoder = TrackDecoder::Native {
        decoder,
        surround: Vec::new(),
        gapless,
    };
    Ok((decoder, 0, details))
}

/// Ticks of `base` in 48 kHz frames.
fn frames48(base: TimeBase, ticks: i128) -> i128 {
    let (numer, denom) = (i128::from(base.numer.get()), i128::from(base.denom.get()));
    (ticks * numer * i128::from(OUTPUT_RATE) + denom / 2).div_euclid(denom)
}

/// How much of one speaker goes to the left and right output.
fn stereo_gains(speaker: Position) -> (f32, f32) {
    const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let left = Position::REAR_LEFT | Position::SIDE_LEFT | Position::FRONT_LEFT_CENTER;
    let right = Position::REAR_RIGHT | Position::SIDE_RIGHT | Position::FRONT_RIGHT_CENTER;
    match speaker {
        s if s == Position::FRONT_LEFT => (1.0, 0.0),
        s if s == Position::FRONT_RIGHT => (0.0, 1.0),
        s if s == Position::FRONT_CENTER => (SIDE, SIDE),
        s if s == Position::REAR_CENTER => (0.5, 0.5),
        s if left.contains(s) => (SIDE, 0.0),
        s if right.contains(s) => (0.0, SIDE),
        // LFE and height speakers are dropped.
        _ => (0.0, 0.0),
    }
}

/// Appends interleaved frames of more than two channels to `out` as stereo.
fn push_stereo(samples: &[f32], layout: &Channels, out: &mut Vec<f32>) {
    let mut gains = [(0.0f32, 0.0f32); u64::BITS as usize];
    match layout {
        Channels::Positioned(speakers) => {
            for (gain, speaker) in gains.iter_mut().zip(speakers.iter()) {
                *gain = stereo_gains(speaker);
            }
        }
        Channels::Custom(labels) => {
            for (gain, label) in gains.iter_mut().zip(labels) {
                if let ChannelLabel::Positioned(speaker) = label {
                    *gain = stereo_gains(*speaker);
                }
            }
        }
        // Nobody says where these belong, so they are heard on both sides.
        _ => gains.fill((1.0, 1.0)),
    }
    match layout.count().min(gains.len()) {
        0 => {}
        channels => {
            let gains = &gains[..channels];
            let (left, right) = gains
                .iter()
                .fold((0.0, 0.0), |sum, g| (sum.0 + g.0, sum.1 + g.1));
            // Never louder than full scale.
            let norm = 1.0 / f32::max(left, right).max(1.0);
            for frame in samples.chunks_exact(layout.count()) {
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
        let probed = PROBE.probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        );
        // A demuxer may swallow a transport error, so the fault wins.
        fault.check()?;
        let format = probed.map_err(|e| match e {
            SymphoniaError::IoError(e) => AudioError::Decode(e.to_string()),
            other => decode_error(other),
        })?;
        let track = select(format.as_ref(), gapless)?;
        Ok(Self {
            format,
            track_id: track.id,
            time_base: track.time_base,
            priming: track.priming,
            gapless,
            decoder: Some(track.decoder),
            details: track.details,
            fault,
        })
    }

    /// Frees the decoder: the packets are going to be passed on as they are.
    pub fn drop_decoder(&mut self) {
        self.decoder = None;
    }

    /// Makes the decoder again that [`drop_decoder`](Self::drop_decoder) freed.
    pub fn restore_decoder(&mut self) -> Result<(), AudioError> {
        if self.decoder.is_none() {
            self.decoder = Some(select(self.format.as_ref(), self.gapless)?.decoder);
        }
        Ok(())
    }

    /// The next packet does not follow the last one.
    pub fn reset_decoder(&mut self) -> Result<(), AudioError> {
        match &mut self.decoder {
            None => {}
            Some(TrackDecoder::Opus { decoder, .. }) => {
                decoder
                    .reset_state()
                    .map_err(|e| AudioError::Internal(e.to_string()))?;
            }
            Some(TrackDecoder::Native { decoder, .. }) => decoder.reset(),
        }
        Ok(())
    }

    /// Next packet of the audio track; `None` only at a genuine end of stream.
    pub fn next_packet(&mut self) -> Result<Option<Packet>, AudioError> {
        let mut bad = 0;
        loop {
            let result = self.format.next_packet();
            self.fault.check()?;
            match result {
                Ok(Some(packet)) if packet.track_id == self.track_id => return Ok(Some(packet)),
                Ok(Some(_)) => {}
                Ok(None) => return Ok(None),
                Err(SymphoniaError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(SymphoniaError::DecodeError(_)) if bad < MAX_BAD_PACKETS => bad += 1,
                // Chained Ogg: a new logical stream follows.
                Err(SymphoniaError::ResetRequired) => {
                    let track = select(self.format.as_ref(), self.gapless)?;
                    self.track_id = track.id;
                    self.time_base = track.time_base;
                    self.priming = track.priming;
                    self.decoder = self.decoder.is_some().then_some(track.decoder);
                    self.details = TrackDetails {
                        duration: None,
                        ..track.details
                    };
                }
                Err(e) => return Err(decode_error(e)),
            }
        }
    }

    /// A demuxer's timestamp in 48 kHz frames after the first one that is heard.
    fn heard48(&self, ticks: i64) -> i64 {
        let frames = frames48(self.time_base, i128::from(ticks)) - i128::from(self.priming);
        i64::try_from(frames).unwrap_or(if frames < 0 { i64::MIN } else { i64::MAX })
    }

    /// Where the first frame [`Self::decode`] makes of `packet` belongs, in
    /// 48 kHz frames. What comes before zero is priming.
    pub fn timestamp48(&self, packet: &Packet) -> i64 {
        let left_out = match &self.decoder {
            Some(TrackDecoder::Native { gapless: true, .. }) => packet.trim_start,
            _ => 0u32.into(),
        };
        self.heard48(packet.pts.saturating_add(left_out).get())
    }

    /// Packet duration in 48 kHz frames according to the container.
    pub fn duration48(&self, packet: &Packet) -> u64 {
        u64::try_from(frames48(self.time_base, i128::from(packet.dur.get()))).unwrap_or(u64::MAX)
    }

    /// Replaces `out` with the decoded audio and returns the sample rate, or
    /// `None` when the packet is damaged and should be skipped.
    pub fn decode(
        &mut self,
        packet: &Packet,
        out: &mut Vec<f32>,
    ) -> Result<Option<u32>, AudioError> {
        let Some(decoder) = &mut self.decoder else {
            return Err(AudioError::Internal("the decoder was dropped".into()));
        };
        match decoder {
            TrackDecoder::Opus {
                decoder,
                gain,
                buffer,
            } => {
                out.clear();
                let Ok(frames) = decoder.decode_float(&packet.data, buffer, false) else {
                    return Ok(None);
                };
                // What follows the last frame that is heard is padding.
                let padding = frames48(self.time_base, i128::from(packet.trim_end.get()));
                let frames = frames.saturating_sub(usize::try_from(padding).unwrap_or(frames));
                out.extend(buffer[..frames * 2].iter().map(|s| s * *gain));
                Ok(Some(OUTPUT_RATE))
            }
            TrackDecoder::Native {
                decoder, surround, ..
            } => {
                let audio = match decoder.decode(packet) {
                    Ok(audio) => audio,
                    Err(SymphoniaError::DecodeError(_) | SymphoniaError::IoError(_)) => {
                        out.clear();
                        return Ok(None);
                    }
                    Err(e) => return Err(decode_error(e)),
                };
                let layout = audio.spec().channels();
                match layout.count() {
                    1 => {
                        audio.copy_to_vec_interleaved(surround);
                        out.clear();
                        out.extend(surround.iter().flat_map(|&s| [s, s]));
                    }
                    2 => audio.copy_to_vec_interleaved(out),
                    _ => {
                        audio.copy_to_vec_interleaved(surround);
                        out.clear();
                        push_stereo(surround, layout, out);
                    }
                }
                self.details.sample_rate = audio.spec().rate();
                self.details.channels = layout.count() as u8;
                Ok(Some(self.details.sample_rate))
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
        let to = to + Duration::from_secs_f64(f64::from(self.priming) / f64::from(OUTPUT_RATE));
        let time = i64::try_from(to.as_secs())
            .ok()
            .and_then(|secs| Time::try_new(secs, to.subsec_nanos()))
            .ok_or(AudioError::NotSeekable)?;
        let result = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time,
                track_id: Some(self.track_id),
            },
        );
        self.fault.check()?;
        let seeked = result.map_err(decode_error)?;
        let landed48 = self.heard48(seeked.actual_ts.get());
        self.reset_decoder()?;
        Ok(landed48)
    }
}

#[cfg(test)]
mod downmix_tests {
    use super::*;

    fn front() -> Position {
        Position::FRONT_LEFT | Position::FRONT_RIGHT
    }

    #[test]
    fn a_rear_left_speaker_stays_on_the_left() {
        // Quad is FL FR BL BR; only BL sounds.
        let quad = front() | Position::REAR_LEFT | Position::REAR_RIGHT;
        let mut out = Vec::new();
        push_stereo(&[0.0, 0.0, 1.0, 0.0], &Channels::Positioned(quad), &mut out);
        assert!(out[0] > 0.0 && out[1] == 0.0, "{out:?}");
    }

    #[test]
    fn surround_keeps_sides_apart_and_drops_lfe() {
        let surround = front()
            | Position::FRONT_CENTER
            | Position::LFE1
            | Position::REAR_LEFT
            | Position::REAR_RIGHT;
        let surround = Channels::Positioned(surround);
        let mut out = Vec::new();
        push_stereo(&[0.0, 0.0, 0.0, 1.0, 0.0, 1.0], &surround, &mut out);
        assert!(out[0] == 0.0 && out[1] > 0.0, "{out:?}");
        out.clear();
        push_stereo(&[1.0; 6], &surround, &mut out);
        assert!((out[0] - 1.0).abs() < 1e-6 && (out[1] - 1.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;
    use symphonia::core::io::{ReadBytes, SeekBuffered};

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

    #[test]
    fn opening_a_matroska_file_does_not_grow_its_ring() {
        let mut data = std::fs::read("tests/fixtures/tone.webm").unwrap();
        data.resize(data.len() + 4 * RING, 0);
        let source = Box::new(std::io::Cursor::new(data));
        let media = Media::open(source, None, Fault::default(), true, MATROSKA_RING).unwrap();
        let mut stream = media.format.into_inner();
        stream.ignore_bytes(2 * RING as u64).unwrap();
        let here = stream.pos();
        // As far back as only a larger ring reaches.
        let back = stream.seek_buffered_rel(-(MATROSKA_RING as isize + 4096));
        assert!(
            back + MATROSKA_RING as u64 >= here,
            "{} bytes behind",
            here - back
        );
    }

    /// Packets and bytes the demuxer reads with a ring of `buffer_len`.
    fn demuxed(data: &[u8], buffer_len: usize) -> (usize, usize) {
        let source = Box::new(std::io::Cursor::new(data.to_vec()));
        let mut media = Media::open(source, None, Fault::default(), true, buffer_len).unwrap();
        let (mut packets, mut bytes) = (0, 0);
        while let Some(packet) = media.next_packet().unwrap() {
            packets += 1;
            bytes += packet.data.len();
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
