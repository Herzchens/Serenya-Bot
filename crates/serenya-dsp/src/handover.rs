//! Plays the start of an incoming track at a matched tempo, then goes on as
//! the unchanged source.

use crate::dsp::Frame;
use crate::speed::stretch::TimeStretch;
use crate::speed::{MAX_PUSH, Stretch};

/// Crossfade from the stretched to the plain signal.
const FADE: u64 = 2_048;
/// Latest the stretcher can lag behind its input, with room to spare.
const MAX_LAG: usize = 48_000;

/// Pitch-preserving playback at `speed` until `boundary` source frames, then
/// the source itself. Works on interleaved 48 kHz stereo.
pub struct BeatStretch {
    speed: f64,
    boundary: u64,
    /// Output frame at which the source itself takes over.
    switch: u64,
    /// Dropped after the switch.
    engine: Option<TimeStretch>,
    /// Source frames kept from `raw_start` for the crossfade and after it.
    raw: Vec<Frame>,
    raw_start: u64,
    fed: u64,
    produced: u64,
    block: Vec<Frame>,
    stretched: Vec<Frame>,
}

impl BeatStretch {
    pub fn new(speed: f64, boundary: u64) -> Self {
        let speed = if speed.is_finite() {
            speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        let boundary = boundary.max(2 * FADE);
        let switch = (boundary as f64 / speed).ceil() as u64;
        Self {
            speed,
            boundary,
            switch: switch.max(FADE),
            engine: Some(TimeStretch::new(speed)),
            raw: Vec::with_capacity(MAX_LAG),
            raw_start: boundary - FADE,
            fed: 0,
            produced: 0,
            block: Vec::with_capacity(MAX_PUSH),
            stretched: Vec::with_capacity(16 * MAX_PUSH),
        }
    }

    /// Whether the tempo is still being changed.
    pub fn is_stretching(&self) -> bool {
        self.engine.is_some()
    }

    /// Source frame heard at `output_frame`, both counted from the start.
    pub fn source_frame(&self, output_frame: u64) -> u64 {
        if output_frame < self.switch {
            (output_frame as f64 * self.speed).round() as u64
        } else {
            self.boundary + (output_frame - self.switch)
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for chunk in input.as_chunks::<2>().0.chunks(MAX_PUSH) {
            if self.engine.is_none() {
                out.extend(chunk.iter().flatten());
                self.produced += chunk.len() as u64;
                continue;
            }
            for (offset, &frame) in chunk.iter().enumerate() {
                if self.fed + offset as u64 >= self.raw_start {
                    self.raw.push(frame);
                }
            }
            self.fed += chunk.len() as u64;
            self.block.clear();
            self.block.extend_from_slice(chunk);
            self.stretch(out);
        }
    }

    /// Emits what is still inside the stretcher.
    pub fn flush(&mut self, out: &mut Vec<f32>) {
        let target = if self.fed < self.boundary {
            ((self.fed as f64 / self.speed).round() as u64).min(self.switch)
        } else {
            self.switch + (self.fed - self.boundary)
        };
        let silence = [[0.0; 2]; MAX_PUSH];
        // Bounded: the lag is far below this many blocks.
        for _ in 0..MAX_LAG / MAX_PUSH {
            if self.engine.is_none() || self.produced >= target {
                break;
            }
            self.raw.extend_from_slice(&silence);
            self.block.clear();
            self.block.extend_from_slice(&silence);
            let before = out.len();
            let had = self.produced;
            self.stretch(out);
            if self.produced > target {
                out.truncate(before + 2 * (target - had) as usize);
                self.produced = target;
            }
        }
    }

    fn stretch(&mut self, out: &mut Vec<f32>) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        self.stretched.clear();
        engine.push(&self.block, &mut self.stretched);
        let fade_from = self.switch - FADE;
        for &frame in &self.stretched {
            if self.produced >= self.switch {
                break;
            }
            let mut y = frame;
            if self.produced >= fade_from {
                // The source frame this output frame will continue into.
                let at = (self.produced - fade_from) as usize;
                let plain = self.raw.get(at).copied().unwrap_or(frame);
                let w = (at + 1) as f32 / FADE as f32;
                y = [0, 1].map(|c| (1.0 - w) * frame[c] + w * plain[c]);
            }
            out.extend(y);
            self.produced += 1;
        }
        if self.produced >= self.switch {
            let from = (FADE as usize).min(self.raw.len());
            let rest = &self.raw[from..];
            out.extend(rest.iter().flatten());
            self.produced += rest.len() as u64;
            self.raw = Vec::new();
            self.engine = None;
        }
    }
}
