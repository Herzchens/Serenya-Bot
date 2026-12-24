use crate::constants::*;
use opus2::{Channels, Decoder as Opus2Decoder, ErrorCode};
use symphonia_core::{
    audio::{
        layouts::CHANNEL_LAYOUT_STEREO,
        AsGenericAudioBufferRef,
        AudioBuffer,
        AudioMut,
        AudioSpec,
        GenericAudioBufferRef,
    },
    codecs::{
        audio::{
            well_known::CODEC_ID_OPUS,
            AudioCodecParameters,
            AudioDecoder,
            AudioDecoderOptions,
            FinalizeResult,
        },
        registry::{RegisterableAudioDecoder, SupportedAudioCodec},
        CodecInfo,
    },
    errors::{decode_error, Result as SymphResult},
    packet::PacketRef,
};

/// Opus decoder for symphonia, based on libopus v1.5 (via [`opus2`]).
///
/// It takes its memory (about 40 KiB) when it decodes its first packet: a track
/// that only passes through never does.
pub struct OpusDecoder {
    inner: Option<Opus2Decoder>,
    params: AudioCodecParameters,
    buf: AudioBuffer<f32>,
    rawbuf: Vec<f32>,
}

/// # SAFETY
/// The underlying Opus decoder (currently) requires only a `&self` parameter
/// to decode given packets, which is likely a mistaken decision.
///
/// This struct makes stronger assumptions and only touches FFI decoder state with a
/// `&mut self`, preventing data races via `&OpusDecoder` as required by `impl Sync`.
/// No access to other internal state relies on unsafety or crosses FFI.
unsafe impl Sync for OpusDecoder {}

impl OpusDecoder {
    fn new(params: &AudioCodecParameters) -> Self {
        let mut params = params.clone();
        params.with_sample_rate(SAMPLE_RATE_RAW as u32);

        Self {
            inner: None,
            params,
            buf: AudioBuffer::default(),
            rawbuf: Vec::new(),
        }
    }

    fn decode_inner(&mut self, packet: &PacketRef<'_>) -> SymphResult<()> {
        let inner = if let Some(inner) = &mut self.inner {
            inner
        } else {
            let decoder = match Opus2Decoder::new(SAMPLE_RATE, Channels::Stereo) {
                Ok(decoder) => decoder,
                Err(e) => {
                    tracing::error!("Opus decoder could not be made: {:?}", e);
                    return decode_error("Opus decoder error: see 'tracing' logs.");
                },
            };
            self.rawbuf = vec![0.0f32; STEREO_FRAME_SIZE];
            self.buf = AudioBuffer::new(stereo(), MONO_FRAME_SIZE);
            self.inner.insert(decoder)
        };

        let s_ct = loop {
            if packet.data.len() > i32::MAX as usize {
                return decode_error("Opus packet was too large (greater than i32::MAX bytes).");
            }

            match inner.decode_float(packet.data, &mut self.rawbuf, false) {
                Ok(v) => break v,
                Err(e) if e.code() == ErrorCode::BufferTooSmall => {
                    // double the buffer size
                    // correct behav would be to mirror the decoder logic in the udp_rx set.
                    let new_size = (self.rawbuf.len() * 2).min(i32::MAX as usize);
                    if new_size == self.rawbuf.len() {
                        return decode_error("Opus frame too big: cannot expand opus frame decode buffer any further.");
                    }

                    self.rawbuf.resize(new_size, 0.0);
                    self.buf = AudioBuffer::new(stereo(), self.rawbuf.len() / 2);
                },
                Err(e) => {
                    tracing::error!("Opus decode error: {:?}", e);
                    return decode_error("Opus decode error: see 'tracing' logs.");
                },
            }
        };

        self.buf.clear();
        self.buf.render_uninit(Some(s_ct));

        // Forcibly assuming stereo, for now.
        for (ch, plane) in self.buf.iter_planes_mut().enumerate() {
            let iter = self.rawbuf.chunks_exact(2).map(|chunk| chunk[ch]);
            for (tgt, src) in plane.iter_mut().zip(iter) {
                *tgt = src;
            }
        }

        Ok(())
    }
}

fn stereo() -> AudioSpec {
    AudioSpec::new(SAMPLE_RATE_RAW as u32, CHANNEL_LAYOUT_STEREO)
}

impl RegisterableAudioDecoder for OpusDecoder {
    fn try_registry_new(
        params: &AudioCodecParameters,
        _options: &AudioDecoderOptions,
    ) -> SymphResult<Box<dyn AudioDecoder>> {
        Ok(Box::new(Self::new(params)))
    }

    fn supported_codecs() -> &'static [SupportedAudioCodec] {
        &[symphonia_core::support_audio_codec!(
            CODEC_ID_OPUS,
            "opus",
            "libopus (1.5+, opus2)"
        )]
    }
}

impl AudioDecoder for OpusDecoder {
    fn codec_info(&self) -> &CodecInfo {
        &Self::supported_codecs()[0].info
    }

    fn codec_params(&self) -> &AudioCodecParameters {
        &self.params
    }

    fn decode_ref(&mut self, packet: &PacketRef<'_>) -> SymphResult<GenericAudioBufferRef<'_>> {
        if let Err(e) = self.decode_inner(packet) {
            self.buf.clear();
            Err(e)
        } else {
            Ok(self.buf.as_generic_audio_buffer_ref())
        }
    }

    fn reset(&mut self) {
        if let Some(inner) = &mut self.inner {
            _ = inner.reset_state();
        }
    }

    fn finalize(&mut self) -> FinalizeResult {
        FinalizeResult::default()
    }

    fn last_decoded(&self) -> GenericAudioBufferRef<'_> {
        self.buf.as_generic_audio_buffer_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        constants::test_data::FILE_WEBM_TARGET,
        input::{input_tests::*, File},
    };

    #[test]
    fn memory_is_taken_for_the_first_packet() {
        let mut params = AudioCodecParameters::new();
        params.for_codec(CODEC_ID_OPUS);
        let mut decoder = OpusDecoder::new(&params);
        decoder.reset();
        assert!(decoder.inner.is_none() && decoder.rawbuf.is_empty());
        assert_eq!(decoder.last_decoded().frames(), 0);

        let packet = PacketRef::new(0, 0.into(), 0u32.into(), &SILENT_FRAME);
        let audio = decoder.decode_ref(&packet).unwrap();
        assert_eq!(audio.frames(), MONO_FRAME_SIZE);
        assert_eq!(audio.spec().rate(), SAMPLE_RATE_RAW as u32);
    }

    // NOTE: this covers youtube audio in a non-copyright-violating way, since
    // those depend on an HttpRequest internally anyhow.
    #[tokio::test]
    #[ntest::timeout(10_000)]
    async fn webm_track_plays() {
        track_plays_passthrough(|| File::new(FILE_WEBM_TARGET)).await;
    }

    #[tokio::test]
    #[ntest::timeout(10_000)]
    async fn webm_forward_seek_correct() {
        forward_seek_correct(|| File::new(FILE_WEBM_TARGET)).await;
    }

    #[tokio::test]
    #[ntest::timeout(10_000)]
    async fn webm_backward_seek_correct() {
        backward_seek_correct(|| File::new(FILE_WEBM_TARGET)).await;
    }
}
