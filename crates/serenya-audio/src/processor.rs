//! Host-supplied DSP hook.

/// A streaming effect over interleaved stereo `f32` at 48 kHz.
///
/// Frame counters are per instance and start at zero when the pipeline installs
/// it: input frames are those passed to [`process`](Self::process), output frames
/// are those appended by `process` and [`flush`](Self::flush).
pub trait Processor: Send {
    /// The next input frame is `source_frame` of the track. Called before the
    /// first input and again after every jump.
    fn begin(&mut self, _source_frame: u64) {}

    /// `frames` of the track were left out before the next input frame, which
    /// is to be heard as if it followed the last one.
    fn skipped(&mut self, _frames: u64) {}

    /// Consumes `input` and appends any produced samples to `output`.
    fn process(&mut self, input: &[f32], output: &mut Vec<f32>);

    /// A change that was held back until now takes effect with the next block.
    fn release(&mut self) {}

    /// Appends buffered latency and tail. Called when the processor is replaced,
    /// at the end of the stream, and on seek (output discarded); the instance
    /// must accept further input afterwards.
    fn flush(&mut self, output: &mut Vec<f32>);

    /// Algorithmic delay in frames.
    fn latency_frames(&self) -> u64;

    /// Input frame audible at `output_frame` (latency already compensated).
    /// Used for position reporting; must be non-decreasing.
    fn source_frame(&self, output_frame: u64) -> u64;
}
