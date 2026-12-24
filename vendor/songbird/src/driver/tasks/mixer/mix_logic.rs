use super::*;
#[cfg(not(feature = "resample"))]
use symphonia_core::errors::Error as SymphoniaError;

/// Mix a track's audio stream into either the shared mixing buffer, or directly into the output
/// packet ("passthrough") when possible.
///
/// Passthrough is highest performance, but the source MUST be opus, have 20ms frames, and be the only
/// live track. In this case we copy the opus-encoded data with no changes. Otherwise, we fall back to
/// below.
///
/// There are a few functional requirements here for non-passthrough mixing that make it tricky:
/// * Input frame lengths are not congruent with what we need to send (i.e., 26.12ms in MP3 vs
///   needed 20ms).
/// * Input audio arrives at a different sample rate from required (i.e., 44.1 vs needed 48 kHz).
/// * Input data may not be `f32`s.
/// * Input data may not match stereo/mono of desired output.
///
/// All of the above challenges often happen at once. The rough pipeline in processing is:
///
/// until source end or 20 ms taken:
///   (use previous frame 'til empty / get new frame) -> \[resample\] -> \[audio += vol * (sample as f32)\]
///
/// Typically, we mix between a subset of the input packet and the output buf because the 20ms window
/// straddles packet boundaries. If there's enough space AND 48kHz AND receive f32s, then we use a fast
/// path.
///
/// In the mono -> stereo case, we duplicate across all target channels. In stereo -> mono, we average
/// the samples from each channel.
///
/// To avoid needing to hold onto resampled data longer than one mix cycle, we take enough input samples
/// to fill a chunk of the mixer (e.g., 10ms == 20ms / 2) so that they will all be used.
///
/// Without the `resample` feature, a track which is not already at 48 kHz ends with an error.
///
/// This is a fairly annoying piece of code to reason about, mainly because you need to hold so many
/// internal positions into: the mix buffer, resample buffers, and previous/current packets
/// for a stream.
#[inline]
pub fn mix_symph_indiv(
    // what to mix in, built here once there is something to mix.
    buffers: &mut Option<Box<MixBuffers>>,
    mix_mode: MixMode,
    // the input stream to use
    input: &mut Parsed,
    // resampler state and positions into partially read packets
    local_state: &mut DecodeState,
    // volume of this source
    volume: f32,
    // window into the output UDP buffer to copy opus frames into.
    // This is set to `Some` IF passthrough is possible (i.e., one live source).
    mut opus_slot: Option<&mut [u8]>,
) -> (MixType, MixStatus) {
    let mut samples_written = 0;
    #[cfg(feature = "resample")]
    let mut resample_in_progress = false;
    let mut track_status = MixStatus::Live;
    let codec_type = input.decoder.codec_params().codec;

    if let Some(buffers) = buffers {
        buffers.scratch.clear();
    }

    while samples_written != MONO_FRAME_SIZE {
        // fetch a packet: either in progress, passthrough (early exit), or
        let source_packet = if local_state.inner_pos != 0 {
            Some(input.decoder.last_decoded())
        } else if let Ok(Some(pkt)) = input.format.next_packet() {
            if pkt.track_id != input.track_id {
                continue;
            }

            let buf = &pkt.data[..];

            // Opus packet passthrough special case.
            if codec_type == CODEC_ID_OPUS && local_state.passthrough != Passthrough::Block {
                if let Some(slot) = opus_slot.as_mut() {
                    let sample_ct = if buf.is_empty() || buf.len() > i32::MAX as usize {
                        None
                    } else {
                        Some(opus2::packet::get_nb_samples(buf, SAMPLE_RATE))
                    };

                    // We don't actually block passthrough until a few violations are
                    // seen. The main one is that most Opus tracks end on a sub-20ms
                    // frame, particularly on Youtube.
                    // However, a frame that's bigger than the target buffer is an instant block.
                    let buf_size_fatal = buf.len() >= slot.len();

                    if match sample_ct {
                        Some(Ok(MONO_FRAME_SIZE)) => true,
                        _ => !local_state.record_and_check_passthrough_strike_final(buf_size_fatal),
                    } {
                        slot.write_all(buf)
                            .expect("Bounds check performed, and failure will block passthrough.");

                        return (MixType::Passthrough(buf.len()), MixStatus::Live);
                    }
                }
            }

            input
                .decoder
                .decode(&pkt)
                .map_err(|e| {
                    track_status = e.into();
                })
                .ok()
        } else {
            track_status = MixStatus::Ended;
            None
        };

        // Cleanup: failed to get the next packet, but still have to convert and mix scratch.
        if source_packet.is_none() {
            #[cfg(feature = "resample")]
            if resample_in_progress {
                let MixBuffers { mix, scratch, .. } =
                    &mut **buffers.get_or_insert_with(|| Box::new(MixBuffers::new(mix_mode)));
                // fill up remainder of buf with zeroes, resample, mix
                let resampler = local_state.resampler.as_mut().unwrap();
                let in_len = scratch.frames();
                let to_render = resampler.needed().saturating_sub(in_len);

                if to_render != 0 {
                    scratch.render_silence(Some(to_render));
                }

                // Luckily, we make use of the WHOLE input buffer here.
                resampler.run(&planes(scratch, resampler.output.len()));

                // Calculate true end position using sample rate math
                let ratio = (resampler.output[0].len() as f32) / (scratch.frames() as f32);
                let out_samples = (ratio * (in_len as f32)).round() as usize;

                mix_resampled(&resampler.output, mix, samples_written, volume);

                samples_written += out_samples;
            }

            break;
        }

        let source_packet = source_packet.unwrap();

        let in_rate = source_packet.spec().rate();
        let pkt_frames = source_packet.frames();

        if pkt_frames == 0 {
            continue;
        }

        let buffers = &mut **buffers.get_or_insert_with(|| Box::new(MixBuffers::new(mix_mode)));
        let symph_mix = &mut buffers.mix;
        #[cfg(feature = "resample")]
        let resample_scratch = &mut buffers.scratch;

        if in_rate == SAMPLE_RATE_RAW as u32 {
            // No need to resample: mix as standard.
            let samples_marched = mix_over_ref(
                &source_packet,
                symph_mix,
                local_state.inner_pos,
                samples_written,
                volume,
            );

            samples_written += samples_marched;

            local_state.inner_pos += samples_marched;
            local_state.inner_pos %= pkt_frames;
            continue;
        }

        #[cfg(not(feature = "resample"))]
        {
            track_status = MixStatus::Errored(SymphoniaError::Unsupported(
                "only 48 kHz audio plays without the `resample` feature",
            ));
            break;
        }

        #[cfg(feature = "resample")]
        {
            // NOTE: this should NEVER change in one stream.
            let chan_c = source_packet.spec().channels().count();
            let resampler = local_state
                .resampler
                .get_or_insert_with(|| ToOutputRate::new(in_rate as usize, chan_c));

            let inner_pos = local_state.inner_pos;

            let needed_in_frames = resampler.needed();
            let available_frames = pkt_frames - inner_pos;

            let force_copy = resample_in_progress || needed_in_frames > available_frames;
            if (!force_copy) && matches!(source_packet, GenericAudioBufferRef::F32(_)) {
                // This is the only case where we can pull off a straight resample...
                // I would really like if this could be a slice of slices,
                // but the technology just isn't there yet. And I don't feel like
                // writing unsafe transformations to do so.

                // NOTE: if let needed as if-let && {bool} is nightly only.
                if let GenericAudioBufferRef::F32(s_pkt) = source_packet {
                    let refs: Vec<&[f32]> = s_pkt
                        .iter_planes()
                        .map(|s| &s[inner_pos..][..needed_in_frames])
                        .collect();

                    local_state.inner_pos += needed_in_frames;
                    local_state.inner_pos %= pkt_frames;

                    resampler.run(&refs);
                } else {
                    unreachable!()
                }
            } else {
                // We either lack enough samples, or have the wrong data format, forcing
                // a conversion/copy into the buffer.
                let old_scratch_len = resample_scratch.frames();
                let missing_frames = needed_in_frames - old_scratch_len;
                let frames_to_take = available_frames.min(missing_frames);

                resample_scratch.render_uninit(Some(frames_to_take));
                copy_into_resampler(
                    &source_packet,
                    resample_scratch,
                    inner_pos,
                    old_scratch_len,
                    frames_to_take,
                );

                local_state.inner_pos += frames_to_take;
                local_state.inner_pos %= pkt_frames;

                if resample_scratch.frames() == needed_in_frames {
                    resampler.run(&planes(resample_scratch, chan_c));
                    resample_scratch.clear();
                    resample_in_progress = false;
                } else {
                    // Not enough data to fill the resampler: fetch more.
                    resample_in_progress = true;
                    continue;
                }
            }

            let samples_marched = mix_resampled(&resampler.output, symph_mix, samples_written, volume);

            samples_written += samples_marched;
        }
    }

    (MixType::MixedPcm(samples_written), track_status)
}

#[inline]
fn mix_over_ref(
    source: &GenericAudioBufferRef<'_>,
    target: &mut AudioBuffer<f32>,
    source_pos: usize,
    dest_pos: usize,
    volume: f32,
) -> usize {
    match source {
        GenericAudioBufferRef::U8(v) => mix_symph_buffer(v, target, source_pos, dest_pos, volume),
        GenericAudioBufferRef::U16(v) => mix_symph_buffer(v, target, source_pos, dest_pos, volume),
        GenericAudioBufferRef::U24(v) => mix_symph_buffer(v, target, source_pos, dest_pos, volume),
        GenericAudioBufferRef::U32(v) => mix_symph_buffer(v, target, source_pos, dest_pos, volume),
        GenericAudioBufferRef::S8(v) => mix_symph_buffer(v, target, source_pos, dest_pos, volume),
        GenericAudioBufferRef::S16(v) => mix_symph_buffer(v, target, source_pos, dest_pos, volume),
        GenericAudioBufferRef::S24(v) => mix_symph_buffer(v, target, source_pos, dest_pos, volume),
        GenericAudioBufferRef::S32(v) => mix_symph_buffer(v, target, source_pos, dest_pos, volume),
        GenericAudioBufferRef::F32(v) => mix_symph_buffer(v, target, source_pos, dest_pos, volume),
        GenericAudioBufferRef::F64(v) => mix_symph_buffer(v, target, source_pos, dest_pos, volume),
    }
}

#[inline]
fn mix_symph_buffer<S>(
    source: &AudioBuffer<S>,
    target: &mut AudioBuffer<f32>,
    source_pos: usize,
    dest_pos: usize,
    volume: f32,
) -> usize
where
    S: Sample + IntoSample<f32>,
{
    // mix in source_packet[inner_pos..] til end of EITHER buffer.
    let src_usable = source.frames() - source_pos;
    let tgt_usable = target.frames() - dest_pos;

    let mix_ct = src_usable.min(tgt_usable);

    let target_chans = target.spec().channels().count();
    let target_mono = target_chans == 1;
    let source_chans = source.spec().channels().count();
    let source_mono = source_chans == 1;

    if source_mono {
        // mix this signal into *all* output channels at req'd volume.
        let source_plane = &source[0];
        for d_plane in target.iter_planes_mut() {
            for (d, s) in d_plane[dest_pos..dest_pos + mix_ct]
                .iter_mut()
                .zip(source_plane[source_pos..source_pos + mix_ct].iter())
            {
                *d += volume * (*s).into_sample();
            }
        }
    } else if target_mono {
        // mix all signals into the one target channel: reduce aggregate volume
        // by n_channels.
        let vol_adj = 1.0 / (source_chans as f32);
        let d_plane = &mut target[0];
        for s_plane in source.iter_planes() {
            for (d, s) in d_plane[dest_pos..dest_pos + mix_ct]
                .iter_mut()
                .zip(s_plane[source_pos..source_pos + mix_ct].iter())
            {
                *d += volume * vol_adj * (*s).into_sample();
            }
        }
    } else {
        // stereo -> stereo: don't change volume, map input -> output channels w/ no duplication
        for (d_plane, s_plane) in target.iter_planes_mut().zip(source.iter_planes()) {
            for (d, s) in d_plane[dest_pos..dest_pos + mix_ct]
                .iter_mut()
                .zip(s_plane[source_pos..source_pos + mix_ct].iter())
            {
                *d += volume * (*s).into_sample();
            }
        }
    }

    mix_ct
}

#[cfg(feature = "resample")]
#[inline]
fn mix_resampled(
    source: &[Vec<f32>],
    target: &mut AudioBuffer<f32>,
    dest_pos: usize,
    volume: f32,
) -> usize {
    let mix_ct = source[0].len();

    let target_chans = target.spec().channels().count();
    let target_mono = target_chans == 1;
    let source_chans = source.len();
    let source_mono = source_chans == 1;

    // see `mix_symph_buffer` for explanations of stereo<->mono logic.
    if source_mono {
        let source_plane = &source[0];
        for d_plane in target.iter_planes_mut() {
            for (d, s) in d_plane[dest_pos..dest_pos + mix_ct]
                .iter_mut()
                .zip(source_plane)
            {
                *d += volume * s;
            }
        }
    } else if target_mono {
        let vol_adj = 1.0 / (source_chans as f32);
        let d_plane = &mut target[0];
        for s_plane in source {
            for (d, s) in d_plane[dest_pos..dest_pos + mix_ct].iter_mut().zip(s_plane) {
                *d += volume * vol_adj * s;
            }
        }
    } else {
        for (d_plane, s_plane) in target.iter_planes_mut().zip(source) {
            for (d, s) in d_plane[dest_pos..dest_pos + mix_ct].iter_mut().zip(s_plane) {
                *d += volume * (*s);
            }
        }
    }

    mix_ct
}

/// A resampler to 48 kHz, with the output of its last run.
#[cfg(feature = "resample")]
pub struct ToOutputRate {
    fft: Fft<f32>,
    pub(crate) output: Vec<Vec<f32>>,
}

#[cfg(feature = "resample")]
impl ToOutputRate {
    pub(crate) fn new(rate: usize, channels: usize) -> Self {
        // TODO: integ. error handling here.
        let fft = Fft::new_custom(
            rate,
            SAMPLE_RATE_RAW,
            RESAMPLE_OUTPUT_FRAME_SIZE,
            4,
            channels,
            WindowFunction::BlackmanHarris2,
            FixedSync::Output,
        )
        .expect("Failed to create resampler.");
        let output = vec![vec![0.0; fft.output_frames_max()]; channels];

        Self { fft, output }
    }

    /// The frames which the next run takes.
    pub(crate) fn needed(&self) -> usize {
        self.fft.input_frames_next()
    }

    pub(crate) fn run(&mut self, input: &[&[f32]]) {
        let channels = self.output.len();
        let frames = self.output[0].len();
        let input = SequentialSliceOfSlices::new(input, channels, self.needed()).unwrap();
        let mut output =
            SequentialSliceOfVecs::new_mut(&mut self.output, channels, frames).unwrap();
        self.fft.process_into_buffer(&input, &mut output, None).unwrap();
    }
}

/// The first `count` channels, the way the resampler takes them.
#[cfg(feature = "resample")]
pub(crate) fn planes(source: &AudioBuffer<f32>, count: usize) -> Vec<&[f32]> {
    source.iter_planes().take(count).collect()
}

#[cfg(feature = "resample")]
#[inline]
pub(crate) fn copy_into_resampler(
    source: &GenericAudioBufferRef<'_>,
    target: &mut AudioBuffer<f32>,
    source_pos: usize,
    dest_pos: usize,
    len: usize,
) -> usize {
    match source {
        GenericAudioBufferRef::U8(v) => copy_symph_buffer(v, target, source_pos, dest_pos, len),
        GenericAudioBufferRef::U16(v) => copy_symph_buffer(v, target, source_pos, dest_pos, len),
        GenericAudioBufferRef::U24(v) => copy_symph_buffer(v, target, source_pos, dest_pos, len),
        GenericAudioBufferRef::U32(v) => copy_symph_buffer(v, target, source_pos, dest_pos, len),
        GenericAudioBufferRef::S8(v) => copy_symph_buffer(v, target, source_pos, dest_pos, len),
        GenericAudioBufferRef::S16(v) => copy_symph_buffer(v, target, source_pos, dest_pos, len),
        GenericAudioBufferRef::S24(v) => copy_symph_buffer(v, target, source_pos, dest_pos, len),
        GenericAudioBufferRef::S32(v) => copy_symph_buffer(v, target, source_pos, dest_pos, len),
        GenericAudioBufferRef::F32(v) => copy_symph_buffer(v, target, source_pos, dest_pos, len),
        GenericAudioBufferRef::F64(v) => copy_symph_buffer(v, target, source_pos, dest_pos, len),
    }
}

#[cfg(feature = "resample")]
#[inline]
fn copy_symph_buffer<S>(
    source: &AudioBuffer<S>,
    target: &mut AudioBuffer<f32>,
    source_pos: usize,
    dest_pos: usize,
    len: usize,
) -> usize
where
    S: Sample + IntoSample<f32>,
{
    for (d_plane, s_plane) in target.iter_planes_mut().zip(source.iter_planes()) {
        for (d, s) in d_plane[dest_pos..dest_pos + len]
            .iter_mut()
            .zip(s_plane[source_pos..source_pos + len].iter())
        {
            *d = (*s).into_sample();
        }
    }

    len
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        input::{
            codecs::{get_codec_registry, get_probe},
            LiveInput,
            RawAdapter,
        },
        test_utils::make_sine,
    };

    /// Mixes one frame of a stereo sine at the given rate.
    fn mixed(rate: u32) -> (MixType, MixStatus) {
        let sine = std::io::Cursor::new(make_sine(STEREO_FRAME_SIZE * 8, true));
        let Input::Live(input, _) = RawAdapter::new(sine, rate, 2).into() else {
            unreachable!("a raw adapter is live");
        };
        let Ok(LiveInput::Parsed(mut parsed)) = input.promote(get_codec_registry(), get_probe())
        else {
            panic!("a raw adapter always parses");
        };
        let mut state = DecodeState::default();
        mix_symph_indiv(&mut None, MixMode::Stereo, &mut parsed, &mut state, 1.0, None)
    }

    #[test]
    fn audio_at_the_output_rate_is_mixed() {
        let (mixed, status) = mixed(SAMPLE_RATE_RAW as u32);
        assert_eq!(mixed, MixType::MixedPcm(MONO_FRAME_SIZE));
        assert!(matches!(status, MixStatus::Live));
    }

    #[test]
    fn other_rates_are_resampled_or_refused() {
        let (mixed, status) = mixed(44_100);
        if cfg!(feature = "resample") {
            assert_eq!(mixed, MixType::MixedPcm(MONO_FRAME_SIZE));
            assert!(matches!(status, MixStatus::Live));
        } else {
            assert_eq!(mixed, MixType::MixedPcm(0));
            assert!(matches!(status, MixStatus::Errored(_)));
        }
    }
}
