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
//! Preset constants are in the `calibration` module. An empty graph is a
//! bit-exact bypass for finite input. A non-empty graph ends in a lookahead
//! limiter, which is part of the presentation latency.
//!
//! # How the effects work
//!
//! * Speed and pitch: `nightcore` and `daycore` resample. `slowed`,
//!   `super-slowed`, `sped-up`, `tempo` (0.1x to 3x, 1.10x where no speed is
//!   given) and `pitch` (+2 semitones) use a phase vocoder in three bands that
//!   turns both channels alike and starts anew at every attack.
//! * Reverbs, except `plate`, `spring`, `gated` and `reverse`: three steps of
//!   diffusion over sixteen channels into a feedback delay network whose lines
//!   drift. Bass does not go in. A preset names the level of the wet signal, and
//!   the sum is as loud as the input.
//! * `3d` and `surround` treat only what differs between the channels, so what
//!   is in the middle keeps its colour. `surround` uses the MIT KEMAR responses
//!   (see `data/NOTICE`), equalised to the near ear of the front speaker.
//! * `autopan`, `left` and `right` move the far channel over instead of turning
//!   it down.
//! * `16d` keeps the bass where it is and lets the middle and the sides circle
//!   the listener on paths of their own. `8d` is a native port of
//!   `apulsator=hz=0.08:amount=0.85,aecho=0.8:0.88:40:0.4`.
//! * `vocalboost` clears room for the voice only while something sounds in the
//!   middle. `denoise` follows the noise floor and takes away what stays near it.
//! * `infinite` has no user control, so it cycles capture, freeze, release.
//! * `fade-in`, `fade-out`: raised-cosine gains on source time. `crossfade`:
//!   equal power. `smooth`: equal power compensated for correlation.
//!
//! `smart-mix` overlaps two tracks on their beats. The host drives it with
//! [`TrackAnalyzer`], [`smart_plan`], [`BeatStretch`] and [`SmartMixer`].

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
pub use analysis::{Analysis, Bar, SmartPlan, TrackAnalyzer, smart_plan};
pub use effect::{BEAT_STRETCH_UNITS, Category, Claim, Effect};
pub use handover::BeatStretch;
pub use processor::Processor;
pub use profile::{MAX_VOLUME, Profile, ProfileError, TEMPO_RANGE, Toggle};
pub use smart::SmartMixer;
pub use transition::TransitionMixer;

/// Sample rate of all audio, in Hz.
pub const SAMPLE_RATE: u32 = 48_000;
