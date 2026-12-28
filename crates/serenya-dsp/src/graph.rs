//! A processing chain built from a profile.

use crate::calibration::{reverb as rcal, speed as scal, stereo as stcal};
use crate::dsp::Frame;
use crate::limiter::{self, Limiter};
use crate::nodes::Node;
use crate::nodes::denoise::Denoise;
use crate::nodes::enhanced::{BassBoost, Clarity, TrebleBoost, VocalBoost};
use crate::nodes::lofi::Lofi;
use crate::nodes::orbit::Orbit;
use crate::nodes::spatial::{AutoPan, EightD, ThreeD};
use crate::nodes::stereo::{Enhancer, Matrix, Widener};
use crate::nodes::surround::Surround;
use crate::reverb::RoomReverb;
use crate::reverb::plate::{Plate, PlateReverb};
use crate::reverb::special::{Gated, Infinite, Reverse, Shimmer};
use crate::reverb::spring::SpringReverb;
use crate::speed::Stretch;
use crate::speed::pitch::PitchShifter;
use crate::speed::resample::Resampler;
use crate::speed::stretch::TimeStretch;
use crate::{Category, Effect, Profile};

/// Where a 1:1 node belongs in the chain.
fn place(effect: Effect) -> u8 {
    match effect {
        // Noise is told from music before anything is lifted, and lo-fi
        // saturates what it is given.
        Effect::Denoise => 1,
        Effect::Lofi => 2,
        // These carry the sound around the listener, its room with it: after
        // them a room would fill the side they have just left.
        Effect::EightD | Effect::SixteenD => 7,
        _ => match effect.category() {
            Category::Speed => 0,
            Category::Enhanced => 3,
            Category::Stereo => 4,
            Category::Spatial => 5,
            Category::Reverb | Category::Transition => 6,
        },
    }
}

/// The length-changing stage of a speed effect.
fn stretch(effect: Effect) -> Option<Box<dyn Stretch>> {
    let varispeed = |(num, den): (u32, u32)| -> Box<dyn Stretch> {
        Box::new(Resampler::new(num as f64, den as f64))
    };
    let preserve = |speed: f64| -> Box<dyn Stretch> { Box::new(TimeStretch::new(speed)) };
    Some(match effect {
        Effect::Nightcore => varispeed(scal::NIGHTCORE),
        Effect::Daycore => varispeed(scal::DAYCORE),
        Effect::Slowed | Effect::SlowedReverb => preserve(scal::SLOWED),
        Effect::SuperSlowed => preserve(scal::SUPER_SLOWED),
        Effect::SpedUp => preserve(scal::SPED_UP),
        _ => return None,
    })
}

/// The 1:1 node of an effect. Speed engines are stages of their own and
/// transitions are applied by the processor and the mixer.
fn node(effect: Effect) -> Option<Box<dyn Node>> {
    let room = |space: rcal::Space| -> Box<dyn Node> { Box::new(RoomReverb::new(space)) };
    Some(match effect {
        Effect::ThreeD => Box::new(ThreeD::new()),
        Effect::EightD => Box::new(EightD::new()),
        Effect::SixteenD => Box::new(Orbit::new()),
        Effect::Surround => Box::new(Surround::new()),
        Effect::AutoPan => Box::new(AutoPan::new()),
        Effect::BassBoost => Box::new(BassBoost::new()),
        Effect::TrebleBoost => Box::new(TrebleBoost::new()),
        Effect::VocalBoost => Box::new(VocalBoost::new()),
        Effect::Clarity => Box::new(Clarity::new()),
        Effect::Denoise => Box::new(Denoise::new()),
        Effect::Lofi => Box::new(Lofi::new()),
        Effect::SmallRoom => room(rcal::SMALL),
        Effect::MediumRoom => room(rcal::MEDIUM),
        Effect::LargeRoom => room(rcal::LARGE),
        Effect::Bathroom => room(rcal::BATHROOM),
        Effect::Chamber => room(rcal::CHAMBER),
        Effect::ConcertHall => room(rcal::CONCERT),
        Effect::ChurchHall => room(rcal::CHURCH),
        Effect::Cathedral => room(rcal::CATHEDRAL),
        Effect::Arena => room(rcal::ARENA),
        Effect::Cave => room(rcal::CAVE),
        Effect::Plate => Box::new(PlateReverb(Plate::new())),
        Effect::Spring => Box::new(SpringReverb::new()),
        Effect::Gated => Box::new(Gated::new()),
        Effect::Reverse => Box::new(Reverse::new()),
        Effect::Shimmer => Box::new(Shimmer::new()),
        Effect::Ambient => room(rcal::AMBIENT),
        Effect::Modulated => room(rcal::MODULATED),
        Effect::Infinite => Box::new(Infinite::new()),
        Effect::VocalReverb => room(rcal::VOCAL),
        Effect::SlowedReverb => room(rcal::SLOWED_REVERB),
        Effect::Widener => Box::new(Widener::new()),
        Effect::Narrower => Box::new(Matrix::narrower()),
        Effect::Enhancer => Box::new(Enhancer::new()),
        Effect::Swap => Box::new(Matrix::swap()),
        Effect::Mono => Box::new(Matrix::mono()),
        Effect::LeftPan => Box::new(Matrix::pan(-stcal::PAN_POSITION)),
        Effect::RightPan => Box::new(Matrix::pan(stcal::PAN_POSITION)),
        Effect::Pitch => Box::new(PitchShifter::new(scal::PITCH_SEMITONES)),
        Effect::Nightcore
        | Effect::Daycore
        | Effect::Slowed
        | Effect::SuperSlowed
        | Effect::SpedUp
        | Effect::Tempo
        | Effect::FadeIn
        | Effect::FadeOut
        | Effect::Smooth
        | Effect::Crossfade
        | Effect::SmartMix => return None,
    })
}

pub(crate) struct Graph {
    speed: Option<Box<dyn Stretch>>,
    nodes: Vec<Box<dyn Node>>,
    gain: f32,
    limiter: Option<Limiter>,
}

impl Graph {
    pub(crate) fn build(profile: &Profile) -> Self {
        let speed = match profile.tempo() {
            Some(tempo) => Some(Box::new(TimeStretch::new(tempo)) as Box<dyn Stretch>),
            None => profile.effects().find_map(stretch),
        };
        let mut effects: Vec<Effect> = profile.effects().collect();
        effects.sort_by_key(|e| place(*e));
        let nodes: Vec<_> = effects.into_iter().filter_map(node).collect();
        let gain = f32::from(profile.volume()) / 100.0;
        // An empty chain is a true bypass.
        let limiter = (speed.is_some() || !nodes.is_empty() || gain > 1.0).then(Limiter::new);
        Self {
            speed,
            nodes,
            gain,
            limiter,
        }
    }

    pub(crate) fn rate(&self) -> f64 {
        self.speed.as_ref().map_or(1.0, |s| s.rate())
    }

    pub(crate) fn has_speed(&self) -> bool {
        self.speed.is_some()
    }

    pub(crate) fn latency(&self) -> usize {
        self.nodes.iter().map(|n| n.latency()).sum::<usize>()
            + self.limiter.as_ref().map_or(0, |_| limiter::LATENCY)
    }

    pub(crate) fn tail(&self) -> usize {
        self.nodes
            .iter()
            .map(|n| n.tail())
            .sum::<usize>()
            .min(crate::calibration::engine::MAX_TAIL)
    }

    pub(crate) fn end_of_input(&mut self) {
        self.nodes.iter_mut().for_each(|n| n.end_of_input());
    }

    /// Consumes at most `MAX_PUSH` frames; replaces `output` with the result.
    pub(crate) fn push(&mut self, input: &[Frame], output: &mut Vec<Frame>) {
        output.clear();
        match &mut self.speed {
            Some(stage) => stage.push(input, output),
            None => output.extend_from_slice(input),
        }
        for node in &mut self.nodes {
            node.process(output);
        }
        if self.gain != 1.0 {
            for v in output.as_flattened_mut() {
                *v *= self.gain;
            }
        }
        if let Some(limiter) = &mut self.limiter {
            limiter.process(output);
        }
    }
}
