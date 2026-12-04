//! Streaming conversion of interleaved stereo to 48 kHz.

use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

use crate::demux::OUTPUT_RATE;
use crate::error::AudioError;

const CHUNK_FRAMES: usize = 1_024;

fn internal(error: impl std::fmt::Display) -> AudioError {
    AudioError::Internal(format!("resampler: {error}"))
}

struct Fixed {
    fft: Fft<f32>,
    input: Vec<f32>,
    output: Vec<f32>,
    /// Leading output frames still to drop (filter delay).
    delay: usize,
    fed: u64,
    produced: u64,
}

impl Fixed {
    /// Processes one chunk; `partial` marks how many input frames are real.
    fn run(
        &mut self,
        partial: Option<usize>,
        limit: u64,
        out: &mut Vec<f32>,
    ) -> Result<(), AudioError> {
        let needed = self.fft.input_frames_next();
        let input = InterleavedSlice::new(&self.input[..], 2, needed).map_err(internal)?;
        let capacity = self.output.len() / 2;
        let mut output =
            InterleavedSlice::new_mut(&mut self.output[..], 2, capacity).map_err(internal)?;
        let indexing = partial.map(|frames| rubato::Indexing::new().partial_len(frames));
        let (_, frames) = self
            .fft
            .process_into_buffer(&input, &mut output, indexing.as_ref())
            .map_err(internal)?;
        let skip = self.delay.min(frames);
        self.delay -= skip;
        let take = ((frames - skip) as u64).min(limit.saturating_sub(self.produced)) as usize;
        out.extend_from_slice(&self.output[skip * 2..(skip + take) * 2]);
        self.produced += take as u64;
        Ok(())
    }
}

pub(crate) struct To48k {
    rate: u32,
    fixed: Option<Fixed>,
}

impl To48k {
    pub fn new(rate: u32) -> Result<Self, AudioError> {
        if rate == OUTPUT_RATE {
            return Ok(Self { rate, fixed: None });
        }
        if !(4_000..=384_000).contains(&rate) {
            return Err(AudioError::Unsupported(format!("sample rate {rate}")));
        }
        let fft = Fft::<f32>::new(
            rate as usize,
            OUTPUT_RATE as usize,
            CHUNK_FRAMES,
            2,
            FixedSync::Input,
        )
        .map_err(internal)?;
        let fixed = Fixed {
            output: vec![0.0; fft.output_frames_max() * 2],
            input: Vec::with_capacity(fft.input_frames_max() * 4),
            delay: fft.output_delay(),
            fed: 0,
            produced: 0,
            fft,
        };
        Ok(Self {
            rate,
            fixed: Some(fixed),
        })
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<(), AudioError> {
        let Some(fixed) = &mut self.fixed else {
            out.extend_from_slice(input);
            return Ok(());
        };
        fixed.input.extend_from_slice(input);
        fixed.fed += input.len() as u64 / 2;
        loop {
            let needed = fixed.fft.input_frames_next() * 2;
            if fixed.input.len() < needed {
                return Ok(());
            }
            fixed.run(None, u64::MAX, out)?;
            fixed.input.drain(..needed);
        }
    }

    /// Drains the filter so the output length matches the input duration.
    pub fn finish(&mut self, out: &mut Vec<f32>) -> Result<(), AudioError> {
        let rate = u64::from(self.rate);
        let Some(fixed) = &mut self.fixed else {
            return Ok(());
        };
        let expected = (fixed.fed * u64::from(OUTPUT_RATE)).div_ceil(rate);
        let mut remaining = fixed.input.len() / 2;
        for _ in 0..16 {
            if fixed.produced >= expected {
                break;
            }
            let needed = fixed.fft.input_frames_next();
            fixed.input.resize(needed * 2, 0.0);
            fixed.run(Some(remaining.min(needed)), expected, out)?;
            fixed.input.clear();
            remaining = 0;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_duration_and_alignment() {
        let mut resampler = To48k::new(44_100).unwrap();
        // One second with an impulse half way through.
        let mut input = vec![0.0f32; 44_100 * 2];
        input[22_050 * 2] = 1.0;
        let mut out = Vec::new();
        for block in input.chunks(1_000) {
            resampler.push(block, &mut out).unwrap();
        }
        resampler.finish(&mut out).unwrap();
        assert_eq!(out.len(), 48_000 * 2);
        let peak = (0..48_000)
            .max_by(|&a, &b| out[a * 2].abs().total_cmp(&out[b * 2].abs()))
            .unwrap();
        assert!(peak.abs_diff(24_000) <= 2, "impulse at {peak}");
    }
}
