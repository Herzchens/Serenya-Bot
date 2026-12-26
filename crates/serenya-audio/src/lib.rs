//! FFmpeg-free audio engine: guarded streaming delivery, demuxing, decoding,
//! resampling and Opus passthrough, producing a `songbird` input.
//!
//! ```no_run
//! # async fn demo(source: resonare::MediaSource) -> Result<(), serenya_audio::AudioError> {
//! use serenya_audio::{Engine, EngineConfig, OpenOptions, plan};
//!
//! let engine = Engine::new(EngineConfig::default())?;
//! let options = OpenOptions {
//!     mode: plan(&source, 128_000, false),
//!     ..OpenOptions::default()
//! };
//! let pipeline = engine.open(source, options).await?;
//! // driver.play_only_input(pipeline.input);
//! # Ok(())
//! # }
//! ```
//!
//! Seek with [`PipelineHandle::seek`], not songbird's track handle: the input is
//! deliberately forward-only.

mod check;
mod cuts;
mod demux;
mod engine;
mod error;
mod hls;
mod http;
mod icy;
mod pipeline;
mod plan;
mod pool;
mod probe;
mod processor;
mod resample;
mod source;
mod supply;
mod worker;

pub use check::{DeliveryReport, SelfTestReport, self_test};
pub use cuts::Cuts;
pub use engine::{Engine, EngineConfig, OpenOptions, Pipeline, Prepared};
pub use error::AudioError;
pub use pipeline::{Mixer, PipelineEvent, PipelineHandle, StreamInfo};
pub use plan::{Mode, lighter, plan};
pub use processor::Processor;
