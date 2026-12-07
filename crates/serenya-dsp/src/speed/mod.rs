//! Speed and pitch engines. Output frame `k` of a [`Stretch`] corresponds to
//! source position `k * rate()`; engines only lag in availability.

pub(crate) mod pitch;
pub(crate) mod resample;
#[cfg(test)]
mod tests;
pub(crate) mod vocoder;
pub(crate) mod wsola;

use crate::dsp::Frame;

/// Largest input block any engine accepts at once.
pub(crate) const MAX_PUSH: usize = 960;

pub(crate) trait Stretch: Send {
    /// Consumes at most [`MAX_PUSH`] frames and appends the frames that
    /// became available.
    fn push(&mut self, input: &[Frame], output: &mut Vec<Frame>);

    /// Source frames per output frame.
    fn rate(&self) -> f64;
}

/// Frames addressed by their absolute position in a stream.
pub(crate) struct Window {
    data: Vec<Frame>,
    base: i64,
}

impl Window {
    /// Starts with `lead` frames of silence before position 0.
    pub(crate) fn new(lead: usize, capacity: usize) -> Self {
        let mut data = Vec::with_capacity(capacity);
        data.resize(lead, [0.0; 2]);
        Self {
            data,
            base: -(lead as i64),
        }
    }

    pub(crate) fn extend(&mut self, frames: &[Frame]) {
        self.data.extend_from_slice(frames);
    }

    /// One past the last available position.
    pub(crate) fn end(&self) -> i64 {
        self.base + self.data.len() as i64
    }

    pub(crate) fn slice(&self, start: i64, len: usize) -> &[Frame] {
        let i = (start - self.base) as usize;
        &self.data[i..i + len]
    }

    pub(crate) fn discard_before(&mut self, position: i64) {
        let n = (position - self.base).clamp(0, self.data.len() as i64);
        self.data.drain(..n as usize);
        self.base += n;
    }
}
