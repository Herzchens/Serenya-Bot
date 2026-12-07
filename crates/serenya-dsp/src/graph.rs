//! A processing chain built from a profile.

use crate::calibration::{reverb as rcal, speed as scal, stereo as stcal};
use crate::dsp::Frame;
use crate::limiter::{self, Limiter};
use crate::nodes::Node;
use crate::nodes::enhanced::{BassBoost, Clarity, TrebleBoost, VocalBoost};
use crate::nodes::lofi::Lofi;
use crate::nodes::spatial::{AutoPan, EightD, ThreeD};
use crate::nodes::stereo::{Enhancer, Matrix};
use crate::nodes::surround::Surround;
use crate::reverb::plate::{Plate, PlateReverb};
use crate::reverb::special::{Ambient, Gated, Infinite, Reverse, Shimmer};
use crate::reverb::spring::SpringReverb;
use crate::reverb::{Kind, RoomReverb};
use crate::speed::Stretch;
use crate::speed::pitch::PitchShifter;
use crate::speed::resample::Resampler;
use crate::speed::wsola::TimeStretch;
use crate::{Category, Effect, Profile};

/// Processing order of the 1:1 nodes.
const ORDER: [Category; 5] = [
    Category::Speed,
    Category::Enhanced,
    Category::Stereo,
    Category::Spatial,
    Category::Reverb,
];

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
    let room = |preset: rcal::Preset, kind: Kind| -> Box<dyn Node> {
        Box::new(RoomReverb::new(preset, kind))
    };
    Some(match effect {
        Effect::ThreeD => Box::new(ThreeD::new()),
        Effect::EightD => Box::new(EightD::new()),
        Effect::Surround => Box::new(Surround::new()),
        Effect::AutoPan => Box::new(AutoPan::new()),
        Effect::BassBoost => Box::new(BassBoost::new()),
        Effect::TrebleBoost => Box::new(TrebleBoost::new()),
        Effect::VocalBoost => Box::new(VocalBoost::new()),
        Effect::Clarity => Box::new(Clarity::new()),
        Effect::Lofi => Box::new(Lofi::new()),
        Effect::SmallRoom => room(rcal::SMALL, Kind::Room),
        Effect::MediumRoom => room(rcal::MEDIUM, Kind::Room),
        Effect::LargeRoom => room(rcal::LARGE, Kind::Room),
        Effect::Bathroom => room(rcal::BATHROOM, Kind::Room),
        Effect::Chamber => room(rcal::CHAMBER, Kind::Room),
        Effect::ConcertHall => room(rcal::CONCERT, Kind::Room),
        Effect::ChurchHall => room(rcal::CHURCH, Kind::Room),
        Effect::Cathedral => room(rcal::CATHEDRAL, Kind::Room),
        Effect::Arena => room(rcal::ARENA, Kind::Arena),
        Effect::Cave => room(rcal::CAVE, Kind::Cave),
        Effect::Plate => Box::new(PlateReverb(Plate::new())),
        Effect::Spring => Box::new(SpringReverb::new()),
        Effect::Gated => Box::new(Gated::new()),
        Effect::Reverse => Box::new(Reverse::new()),
        Effect::Shimmer => Box::new(Shimmer::new()),
        Effect::Ambient => Box::new(Ambient::new()),
        Effect::Modulated => room(rcal::MODULATED, Kind::Modulated),
        Effect::Infinite => Box::new(Infinite::new()),
        Effect::VocalReverb => room(rcal::VOCAL, Kind::Room),
        Effect::SlowedReverb => room(rcal::SLOWED_REVERB, Kind::Room),
        Effect::Widener => Box::new(Matrix::widener()),
        Effect::Narrower => Box::new(Matrix::narrower()),
        Effect::Enhancer => Box::new(Enhancer::new()),
        Effect::Swap => Box::new(Matrix::swap()),
        Effect::Mono => Box::new(Matrix::mono()),
        Effect::LeftPan => Box::new(Matrix::pan(-stcal::PAN_POSITION)),
        Effect::RightPan => Box::new(Matrix::pan(stcal::PAN_POSITION)),
        Effect::Pitch => Box::new(PitchShifter::new(scal::PITCH_SEMITONES)),
        // Smart Mix cannot enter a profile.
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
    limiter: Option<Limiter>,
}

impl Graph {
    pub(crate) fn build(profile: &Profile) -> Self {
        let speed = match profile.tempo() {
            Some(tempo) => Some(Box::new(TimeStretch::new(tempo)) as Box<dyn Stretch>),
            None => profile.effects().find_map(stretch),
        };
        let mut nodes = Vec::new();
        for category in ORDER {
            nodes.extend(
                profile
                    .effects()
                    .filter(|e| e.category() == category)
                    .filter_map(node),
            );
        }
        // An empty chain is a true bypass.
        let limiter = (speed.is_some() || !nodes.is_empty()).then(Limiter::new);
        Self {
            speed,
            nodes,
            limiter,
        }
    }

    pub(crate) fn rate(&self) -> f64 {
        self.speed.as_ref().map_or(1.0, |s| s.rate())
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
        if let Some(limiter) = &mut self.limiter {
            limiter.process(output);
        }
    }
}
