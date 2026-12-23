//! 1:1 processing nodes (output length equals input length).

pub(crate) mod denoise;
pub(crate) mod enhanced;
pub(crate) mod lofi;
pub(crate) mod orbit;
pub(crate) mod spatial;
pub(crate) mod stereo;
pub(crate) mod surround;

use crate::dsp::Frame;

pub(crate) trait Node: Send {
    /// Processes frames in place. Any block length is accepted.
    fn process(&mut self, frames: &mut [Frame]);

    /// Presentation latency of the direct path in frames.
    fn latency(&self) -> usize {
        0
    }

    /// Frames of audible output that may follow the end of the input.
    fn tail(&self) -> usize {
        0
    }

    /// The track has ended; only the tail is rendered from here on.
    fn end_of_input(&mut self) {}
}
