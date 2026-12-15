//! Preflight checks: codecs without network, and delivery of one real source.

use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use resonare::{Codec, MediaSource};
use tokio_util::sync::CancellationToken;

use crate::demux::{Media, OUTPUT_RATE, RING};
use crate::engine::Engine;
use crate::error::{AudioError, Fault};
use crate::http::Counters;
use crate::pipeline::CHUNK_FRAMES;
use crate::resample::To48k;

const OPUS_FIXTURE: &[u8] = include_bytes!("../tests/fixtures/selftest.webm");
const MP3_FIXTURE: &[u8] = include_bytes!("../tests/fixtures/selftest.mp3");
const DELIVERY_PACKETS: u32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfTestReport {
    /// 48 kHz frames decoded from the embedded fixtures.
    pub decoded_frames: u64,
    pub encoded_packets: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryReport {
    pub codec: Codec,
    pub sample_rate: u32,
    pub channels: u8,
    pub duration: Option<Duration>,
    /// Range requests work.
    pub seekable: bool,
    pub live: bool,
    pub packets: u32,
    /// Frames decoded, at the source sample rate.
    pub decoded_frames: u64,
    pub bytes_received: u64,
}

fn decode_fixture(data: &'static [u8], extension: &str) -> Result<Vec<f32>, AudioError> {
    let mut media = Media::open(
        Box::new(Cursor::new(data)),
        Some(extension),
        Fault::default(),
        true,
        RING,
    )?;
    let (mut block, mut audio) = (Vec::new(), Vec::new());
    let mut resampler: Option<To48k> = None;
    while let Some(packet) = media.next_packet()? {
        let Some(rate) = media.decode(&packet, &mut block)? else {
            continue;
        };
        if resampler.is_none() {
            resampler = Some(To48k::new(rate)?);
        }
        if let Some(resampler) = &mut resampler {
            resampler.push(&block, &mut audio)?;
        }
    }
    if let Some(resampler) = &mut resampler {
        resampler.finish(&mut audio)?;
    }
    if !audio.iter().any(|s| s.abs() > 0.01) {
        return Err(AudioError::Decode(format!(
            "self-test {extension} decoded to silence"
        )));
    }
    Ok(audio)
}

/// Exercises demuxing, decoding, resampling and Opus encoding without network.
pub fn self_test() -> Result<SelfTestReport, AudioError> {
    let internal = |e: opus2::Error| AudioError::Internal(format!("opus encoder: {e}"));
    let mut report = SelfTestReport {
        decoded_frames: 0,
        encoded_packets: 0,
    };
    let mut encoder = opus2::Encoder::new(
        OUTPUT_RATE,
        opus2::Channels::Stereo,
        opus2::Application::Audio,
    )
    .map_err(internal)?;
    let mut packet = [0u8; 4_000];
    for (data, extension) in [(OPUS_FIXTURE, "webm"), (MP3_FIXTURE, "mp3")] {
        let audio = decode_fixture(data, extension)?;
        report.decoded_frames += audio.len() as u64 / 2;
        for frame in audio.as_chunks::<{ CHUNK_FRAMES * 2 }>().0 {
            encoder.encode_float(frame, &mut packet).map_err(internal)?;
            report.encoded_packets += 1;
        }
    }
    if report.encoded_packets == 0 {
        return Err(AudioError::Internal("self-test encoded nothing".into()));
    }
    Ok(report)
}

impl Engine {
    /// Fetches the beginning of a source and decodes its first packets, without
    /// creating a pipeline. Delivery failures satisfy
    /// [`AudioError::is_delivery`]; demuxing and decoding failures do not.
    pub async fn verify_delivery(
        &self,
        source: &MediaSource,
    ) -> Result<DeliveryReport, AudioError> {
        let cancel = CancellationToken::new();
        let counters = Arc::new(Counters::default());
        let mut spec = self.source(source, cancel.clone(), counters.clone())?;
        let _abandon = cancel.drop_guard();
        let task = tokio::task::spawn_blocking(move || {
            let mut opened = spec.open(Duration::ZERO)?;
            let media = &mut opened.media;
            let mut block = Vec::new();
            let (mut packets, mut decoded_frames) = (0, 0);
            while packets < DELIVERY_PACKETS {
                let Some(packet) = media.next_packet()? else {
                    break;
                };
                packets += 1;
                if media.decode(&packet, &mut block)?.is_some() {
                    decoded_frames += block.len() as u64 / 2;
                }
            }
            if decoded_frames == 0 {
                return Err(AudioError::Decode("no audio could be decoded".into()));
            }
            Ok(DeliveryReport {
                codec: media.details.codec,
                sample_rate: media.details.sample_rate,
                channels: media.details.channels,
                duration: opened.duration,
                seekable: opened.jumpable,
                live: opened.live,
                packets,
                decoded_frames,
                bytes_received: counters.bytes.load(Ordering::Relaxed),
            })
        });
        task.await
            .map_err(|_| AudioError::Internal("delivery check panicked".into()))?
    }
}
