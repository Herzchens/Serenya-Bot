//! 16D: the middle of the mix circles the head one way while two copies of the
//! rest circle it the other way, in a small room. The bass stays where it is.

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2};

use super::Node;
use crate::calibration::orbit as cal;
use crate::calibration::spatial::{DECORRELATOR_1, DECORRELATOR_2, HEAD_RADIUS_M, SOUND_SPEED};
use crate::dsp::biquad::{Biquad, Coeffs, FirstOrder};
use crate::dsp::delay::{AllPass, Delay};
use crate::dsp::{FS, Frame, Lfo, db_to_gain};
use crate::reverb::RoomReverb;

/// Longest delay between the ears in samples, after Woodworth.
const LONGEST_ITD: f64 = FS * HEAD_RADIUS_M / SOUND_SPEED * (FRAC_PI_2 + 1.0);

/// How much later the far ear hears a source, in samples, from the sine and
/// cosine of its angle.
///
/// Woodworth has `angle + sin(angle)`. Divided by the sine that is a smooth
/// function of the cosine, so a parabola stays within 0.35 percent of it.
#[inline]
fn lateness(side: f64, front: f64) -> f64 {
    let c = front.abs();
    LONGEST_ITD * side.abs() * (1.0 - c * (0.346 - 0.126 * c))
}

/// One source on a circle around the head.
struct Source {
    /// Sine and cosine of the angle: to the right, and to the front.
    lateral: Lfo,
    frontal: Lfo,
    line: Delay,
    /// What a head in the way and a source behind the ears let through.
    shadow: [FirstOrder; 2],
    behind: FirstOrder,
}

impl Source {
    /// `turn` is the angle at the start, in whole turns clockwise from the
    /// front.
    fn clockwise(hz: f64, turn: f64) -> Self {
        Self::new(Lfo::new(hz, turn), Lfo::new(hz, turn + 0.25))
    }

    fn anticlockwise(hz: f64, turn: f64) -> Self {
        Self::new(Lfo::new(hz, 0.5 - turn), Lfo::new(hz, 0.25 - turn))
    }

    fn new(lateral: Lfo, frontal: Lfo) -> Self {
        Self {
            lateral,
            frontal,
            line: Delay::new(64),
            shadow: [FirstOrder::lowpass(cal::SHADOW_HZ); 2],
            behind: FirstOrder::lowpass(cal::BEHIND_HZ),
        }
    }

    #[inline]
    fn tick(&mut self, x: f64) -> [f64; 2] {
        let (side, front) = (self.lateral.sin(), self.frontal.sin());
        // Behind the head the ears themselves take away treble.
        let back = (-front).max(0.0);
        let dull = self.behind.tick(x);
        let x = x + cal::BEHIND * back * (dull - x);
        self.line.push(x);
        let late = lateness(side, front);
        let far = self.line.read_frac(cal::LEAD + late);
        let near = self.line.read_frac(cal::LEAD);
        let mut ears = if side > 0.0 { [far, near] } else { [near, far] };
        for (ear, (y, shadow)) in ears.iter_mut().zip(&mut self.shadow).enumerate() {
            // +1 with the source at this ear, -1 with it at the other one.
            let toward = if ear == 0 { -side } else { side };
            let low = shadow.tick(*y);
            let (body, air) = if toward < 0.0 {
                (1.0 + cal::FAR_LOW * toward, 1.0 + cal::FAR_HIGH * toward)
            } else {
                (1.0 + cal::NEAR_LOW * toward, 1.0 + cal::NEAR_HIGH * toward)
            };
            *y = body * low + air * (*y - low);
        }
        ears
    }
}

pub(crate) struct Orbit {
    bass: Biquad,
    middle: Source,
    rest: [Source; 2],
    scatter: [[AllPass; 3]; 2],
    room: RoomReverb,
    trim: f64,
}

impl Orbit {
    pub(crate) fn new() -> Self {
        let cascade = |table: [(usize, f64); 3]| table.map(|(m, a)| AllPass::new(m, -a));
        Self {
            bass: Biquad::new(Coeffs::lowpass(cal::BASS_HZ, FRAC_1_SQRT_2)),
            middle: Source::clockwise(cal::MIDDLE_HZ, 0.0),
            // Starting at the ear each half belongs to.
            rest: [0.75, 0.25].map(|turn| Source::anticlockwise(cal::REST_HZ, turn)),
            scatter: [cascade(DECORRELATOR_1), cascade(DECORRELATOR_2)],
            room: RoomReverb::new(cal::ROOM),
            trim: db_to_gain(cal::TRIM_DB),
        }
    }
}

impl Node for Orbit {
    fn process(&mut self, frames: &mut [Frame]) {
        for f in frames.iter_mut() {
            let [l, r] = f.map(f64::from);
            let mid = 0.5 * (l + r);
            let side = 0.5 * (l - r);
            let bass = self.bass.tick(mid);
            let above = mid - bass;
            let mut y = self.middle.tick(cal::MIDDLE * above);
            // A nearly mono recording still gets something that moves apart.
            for (j, source) in self.rest.iter_mut().enumerate() {
                let own = if j == 0 { side } else { -side };
                let x = self.scatter[j]
                    .iter_mut()
                    .fold(cal::REST * own + cal::SPILL * above, |x, s| s.tick(x));
                let ears = source.tick(x);
                y[0] += ears[0];
                y[1] += ears[1];
            }
            *f = y.map(|v| (self.trim * (v + bass)) as f32);
        }
        self.room.process(frames);
    }

    fn tail(&self) -> usize {
        self.room.tail() + (0.05 * FS) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodes::spatial::itd_seconds;

    #[test]
    fn the_far_ear_is_as_late_as_woodworth_says() {
        for step in -18_000..=18_000 {
            let degrees = f64::from(step) / 100.0;
            let angle = degrees.to_radians();
            let exact = itd_seconds(angle) * FS;
            let error = lateness(angle.sin(), angle.cos()) - exact;
            assert!(
                error.abs() <= 0.0035 * exact + 1.0e-9,
                "{error} samples at {degrees} degrees"
            );
        }
    }

    #[test]
    fn a_source_is_louder_and_earlier_at_the_ear_it_faces() {
        // A quarter turn is the right side, and it does not move.
        let mut source = Source::clockwise(0.0, 0.25);
        let ears: Vec<[f64; 2]> = (0..200)
            .map(|n| source.tick(if n == 0 { 1.0 } else { 0.0 }))
            .collect();
        let energy = |ear: usize| ears.iter().map(|y| y[ear] * y[ear]).sum::<f64>();
        let db = 10.0 * (energy(1) / energy(0)).log10();
        assert!((6.0..18.0).contains(&db), "{db:.1} dB");
        let first = |ear: usize| ears.iter().position(|y| y[ear].abs() > 0.05).unwrap_or(0);
        let delay = first(0) - first(1);
        assert!((29..=33).contains(&delay), "{delay}");
    }

    #[test]
    fn the_middle_goes_all_the_way_round() {
        let mut source = Source::clockwise(cal::MIDDLE_HZ, 0.0);
        let turn = (FS / cal::MIDDLE_HZ) as usize;
        let mut balance = [[0.0_f64; 2]; 4];
        for n in 0..turn {
            let x = (std::f64::consts::TAU * 1000.0 * n as f64 / FS).sin();
            let y = source.tick(x);
            // Quarters centred on front, right, back and left.
            let quarter = (n * 8 / turn).div_ceil(2) % 4;
            for (sum, v) in balance[quarter].iter_mut().zip(y) {
                *sum += v * v;
            }
        }
        let db = balance.map(|[l, r]| 10.0 * (r / l).log10());
        assert!(db[0].abs() < 1.0 && db[2].abs() < 1.0, "{db:?}");
        assert!(db[1] > 4.0 && db[3] < -4.0, "{db:?}");
        let level = |q: usize| balance[q][0] + balance[q][1];
        assert!(level(2) < level(0), "sounds from behind are duller");
    }
}
