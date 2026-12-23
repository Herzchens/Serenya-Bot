//! Pitch shifter: stretch by `p`, then read `p` times faster.

use std::collections::VecDeque;

use super::resample::Resampler;
use super::stretch::TimeStretch;
use crate::calibration::speed as cal;
use crate::dsp::Frame;
use crate::nodes::Node;

const CHUNK: usize = 256;

/// 1:1 stream with the fixed latency `PITCH_LATENCY`.
pub(crate) struct PitchShifter {
    stretch: TimeStretch,
    resampler: Resampler,
    input: Vec<Frame>,
    stretched: Vec<Frame>,
    shifted: Vec<Frame>,
    ready: VecDeque<Frame>,
    #[cfg(test)]
    pub(crate) underruns: usize,
}

impl PitchShifter {
    pub(crate) fn new(semitones: f64) -> Self {
        let p = 2.0_f64.powf(semitones / 12.0);
        let mut ready = VecDeque::with_capacity(4 * cal::PITCH_LATENCY);
        ready.resize(cal::PITCH_LATENCY, [0.0; 2]);
        Self {
            stretch: TimeStretch::new(1.0 / p),
            resampler: Resampler::new(p, 1.0),
            input: Vec::with_capacity(CHUNK),
            stretched: Vec::with_capacity(4 * cal::STRETCH_BANDS[0].0),
            shifted: Vec::with_capacity(4 * cal::STRETCH_BANDS[0].0),
            ready,
            #[cfg(test)]
            underruns: 0,
        }
    }

    #[inline]
    pub(crate) fn tick(&mut self, x: Frame) -> Frame {
        self.input.push(x);
        if self.input.len() == CHUNK {
            self.stretched.clear();
            self.shifted.clear();
            self.stretch.process(&self.input, &mut self.stretched);
            self.resampler.process(&self.stretched, &mut self.shifted);
            self.ready.extend(self.shifted.iter().copied());
            self.input.clear();
        }
        match self.ready.pop_front() {
            Some(frame) => frame,
            None => {
                // Unreachable while the latency covers the engine lag.
                #[cfg(test)]
                {
                    self.underruns += 1;
                }
                [0.0; 2]
            }
        }
    }
}

impl Node for PitchShifter {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames {
            *f = self.tick(*f);
        }
    }

    fn latency(&self) -> usize {
        cal::PITCH_LATENCY
    }

    fn tail(&self) -> usize {
        cal::STRETCH_BANDS[0].0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_underruns_for_the_used_intervals() {
        for semitones in [cal::PITCH_SEMITONES, 12.0] {
            let mut shifter = PitchShifter::new(semitones);
            for n in 0..96000 {
                shifter.tick([(n as f32 * 0.05).sin(); 2]);
            }
            assert_eq!(shifter.underruns, 0);
        }
    }
}
