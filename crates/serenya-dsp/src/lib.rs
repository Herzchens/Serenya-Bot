//! Realtime 48 kHz stereo effects for Serenya.
//!
//! The crate has no Discord, async or I/O dependencies. Audio is interleaved
//! stereo `f32` at [`SAMPLE_RATE`].
//!
//! ```
//! use serenya_dsp::{Budget, Effect, Processor, Profile};
//!
//! let mut profile = Profile::new();
//! profile.on(Effect::EightD)?;
//! let budget = Budget::new(1000);
//! let mut processor = Processor::new(&profile, &budget)?;
//! let input = vec![0.0_f32; 960 * 2];
//! let mut output = Vec::with_capacity(Processor::output_capacity(960));
//! processor.process(&input, &mut output);
//! processor.flush(&mut output);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Conventions
//!
//! Formulas follow the DSP Formula Specification v1.0; preset constants are in
//! the `calibration` module. Presets are fixed, so every node runs at intensity
//! `I = 1`; `I = 0` means the node is removed from the graph after a crossfade.
//! An empty graph is a bit-exact bypass for finite input. A non-empty graph
//! ends in a lookahead limiter, which is part of the presentation latency.
//!
//! # Deviations from the specification
//!
//! The specification has no formula for the following, which use textbook
//! processing with fixed presets:
//!
//! * `8d`: a native port of the legacy production chain
//!   `apulsator=hz=0.08:amount=0.85,aecho=0.8:0.88:40:0.4`.
//! * `autopan`, `left`, `right`: constant-power balance.
//! * `bassboost`: low shelf. `widener`, `narrower`: mid/side width.
//!   `swap`, `mono`: matrices.
//! * `small`, `medium`, `large`, `bathroom`, `church`, `cathedral`, `vocal`:
//!   image-source reflections, diffusion and the shared FDN-16.
//! * `tempo` (0.1x to 3x, 1.10x where no speed is given, SD05 engine), `pitch` (+2 semitones, RV09 pitch shifter),
//!   `slowed-reverb` (SD03 followed by an FDN reverb).
//! * `fade-in`, `fade-out`: raised-cosine gains on source time.
//!   `crossfade`: equal power. `smooth`: equal power with the specification's
//!   Smart Mix gain `c`, without tempo, band or loudness matching.
//!
//! Choices where the specification is silent or differs:
//!
//! * SoXR is replaced by a Kaiser-windowed sinc resampler.
//! * The FDN output matrix is scaled by `sqrt(1 - mean(g_M^2))` and early
//!   reflections are energy-normalised, so loudness does not depend on RT60.
//! * Image-source reflections are panned by direction in every room, with a
//!   first-order shelf per reflection for `g_j(f)`.
//! * `infinite` has no user control, so it cycles capture, freeze, release.
//! * SD03-SD05 use plain WSOLA (20 ms segments, 15 ms search) instead of
//!   HPSS with a phase vocoder, which audibly coloured music. The owner asked
//!   for the sound of a media player's speed control.
//! * The phase vocoder locks each channel independently.
//! * `surround` embeds MIT KEMAR responses (see `data/NOTICE`).
//!
//! # Not available
//!
//! `smart-mix` is experimental: [`Profile::on`] refuses it, and a host opts in
//! with [`Profile::enable`]. Its parts ([`TrackAnalyzer`], [`smart_plan`],
//! [`BeatStretch`], [`SmartMixer`]) are tested on synthetic signals, not on a
//! labelled music corpus.

mod admission;
mod analysis;
mod calibration;
mod dsp;
mod effect;
mod graph;
mod handover;
mod limiter;
mod nodes;
mod processor;
mod profile;
mod reverb;
mod smart;
mod speed;
mod transition;

pub use admission::{AdmissionError, Budget, Reservation};
pub use analysis::{Analysis, SmartPlan, TrackAnalyzer, smart_plan};
pub use effect::{BEAT_STRETCH_UNITS, Category, Claim, Effect};
pub use handover::BeatStretch;
pub use processor::Processor;
pub use profile::{Profile, ProfileError, TEMPO_RANGE, Toggle};
pub use smart::SmartMixer;
pub use transition::TransitionMixer;

/// Sample rate of all audio, in Hz.
pub const SAMPLE_RATE: u32 = 48_000;
/// Interleaved channels per frame.
pub const CHANNELS: usize = 2;
