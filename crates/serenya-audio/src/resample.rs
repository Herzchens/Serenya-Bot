//! Streaming conversion of interleaved stereo to 48 kHz.
//!
//! Each block is filtered and given its new rate in the frequency domain, left
//! and right together as the real and imaginary part of one signal. The parts
//! by which neighbouring blocks overlap are added.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use crate::demux::OUTPUT_RATE;
use crate::error::AudioError;

type Frame = Complex<f32>;

/// Blocks have at least this many frames, and so has the filter.
const MIN_BLOCK: usize = 256;

/// The shape of the filter's window. It keeps what the filter rejects more than
/// 100 dB down.
const KAISER_BETA: f64 = 10.5;

/// Half the width of the filter's slope, in cycles per block.
const HALF_SLOPE: f64 = 3.4;

/// What converting from one rate needs and never changes. All tracks of that
/// rate share it, as long as one of them plays.
struct Plan {
    rate: u32,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    /// The filter's spectrum below the lower of the two Nyquist frequencies.
    filter: Vec<Frame>,
    block_in: usize,
    block_out: usize,
}

struct Fixed {
    plan: Arc<Plan>,
    /// Frames that wait for a full block.
    pending: Vec<Frame>,
    /// What the last block adds to the next one.
    overlap: Vec<Frame>,
    /// Leading output frames still to drop (filter delay).
    delay: usize,
    fed: u64,
    produced: u64,
}

/// Room for one block. Its content is only of use while that is converted, so
/// a thread needs one for all its tracks.
#[derive(Default)]
struct Bench {
    spectrum: Vec<Frame>,
    output: Vec<Frame>,
    scratch: Vec<Frame>,
}

thread_local! {
    static BENCH: RefCell<Bench> = RefCell::default();
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The modified Bessel function of the first kind and order zero.
fn bessel_i0(x: f64) -> f64 {
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..60 {
        term *= (x / 2.0 / f64::from(k)).powi(2);
        sum += term;
    }
    sum
}

impl Plan {
    fn shared(rate: u32) -> Arc<Self> {
        static PLANS: Mutex<Vec<Weak<Plan>>> = Mutex::new(Vec::new());
        let mut plans = PLANS.lock().unwrap_or_else(PoisonError::into_inner);
        plans.retain(|plan| plan.strong_count() > 0);
        let mut known = plans.iter().filter_map(Weak::upgrade);
        if let Some(plan) = known.find(|plan| plan.rate == rate) {
            return plan;
        }
        let plan = Arc::new(Self::new(rate));
        plans.push(Arc::downgrade(&plan));
        plan
    }

    fn new(hertz: u32) -> Self {
        let rate = hertz as usize;
        let to = OUTPUT_RATE as usize;
        let common = gcd(rate, to);
        let (step_in, step_out) = (rate / common, to / common);
        // An even count puts the middle of the filter on a frame of both sides.
        let steps = MIN_BLOCK.div_ceil(step_in).next_multiple_of(2);
        let (block_in, block_out) = (step_in * steps, step_out * steps);

        let mut planner = FftPlanner::new();
        let forward = planner.plan_fft_forward(2 * block_in);
        let inverse = planner.plan_fft_inverse(2 * block_out);

        // A windowed sinc whose slope ends at the lower Nyquist frequency.
        let passed = block_in.min(block_out);
        let cutoff = (passed as f64 - 2.0 * HALF_SLOPE) / block_in as f64;
        let middle = block_in as f64 / 2.0;
        let taps: Vec<f64> = (0..=block_in)
            .map(|n| {
                let at = n as f64 - middle;
                let x = std::f64::consts::PI * at * cutoff;
                let sinc = if at == 0.0 { 1.0 } else { x.sin() / x };
                let edge = (1.0 - (at / middle).powi(2)).max(0.0).sqrt();
                sinc * bessel_i0(KAISER_BETA * edge)
            })
            .collect();
        let scale = 1.0 / (taps.iter().sum::<f64>() * (2 * block_in) as f64);
        let mut spectrum = vec![Frame::default(); 2 * block_in];
        for (to, tap) in spectrum.iter_mut().zip(&taps) {
            to.re = (tap * scale) as f32;
        }
        forward.process(&mut spectrum);

        Self {
            rate: hertz,
            forward,
            inverse,
            filter: spectrum[..passed].to_vec(),
            block_in,
            block_out,
        }
    }
}

impl Fixed {
    fn new(rate: u32) -> Self {
        let plan = Plan::shared(rate);
        Self {
            pending: Vec::with_capacity(plan.block_in),
            overlap: vec![Frame::default(); plan.block_out],
            delay: plan.block_out / 2,
            fed: 0,
            produced: 0,
            plan,
        }
    }

    /// Converts the pending block, at most up to `limit` output frames in total.
    fn run(&mut self, limit: u64, out: &mut Vec<f32>) {
        BENCH.with_borrow_mut(|bench| self.run_on(bench, limit, out));
    }

    fn run_on(&mut self, bench: &mut Bench, limit: u64, out: &mut Vec<f32>) {
        let plan = &*self.plan;
        let Bench {
            spectrum,
            output,
            scratch,
        } = bench;
        let needed = plan
            .forward
            .get_inplace_scratch_len()
            .max(plan.inverse.get_inplace_scratch_len());
        scratch.resize(needed.max(scratch.len()), Frame::default());

        spectrum.clear();
        spectrum.extend_from_slice(&self.pending);
        spectrum.resize(2 * plan.block_in, Frame::default());
        self.pending.clear();
        plan.forward.process_with_scratch(spectrum, scratch);

        // The filter is real, so negative frequencies take its conjugate.
        let passed = plan.filter.len();
        output.clear();
        output.resize(2 * plan.block_out, Frame::default());
        for (to, (from, by)) in output.iter_mut().zip(spectrum.iter().zip(&plan.filter)) {
            *to = from * by;
        }
        for (to, (from, by)) in output
            .iter_mut()
            .rev()
            .zip(spectrum.iter().rev().zip(&plan.filter[1..passed]))
        {
            *to = from * by.conj();
        }
        plan.inverse.process_with_scratch(output, scratch);

        let half = plan.block_out;
        let skip = self.delay.min(half);
        self.delay -= skip;
        let take = ((half - skip) as u64).min(limit.saturating_sub(self.produced)) as usize;
        out.extend(
            output[skip..skip + take]
                .iter()
                .zip(&self.overlap[skip..])
                .flat_map(|(new, last)| [new.re + last.re, new.im + last.im]),
        );
        self.overlap.copy_from_slice(&output[half..]);
        self.produced += take as u64;
    }
}

pub(crate) struct To48k {
    rate: u32,
    fixed: Option<Fixed>,
}

impl To48k {
    pub fn new(rate: u32) -> Result<Self, AudioError> {
        if rate == OUTPUT_RATE {
            return Ok(Self { rate, fixed: None });
        }
        if !(4_000..=384_000).contains(&rate) {
            return Err(AudioError::Unsupported(format!("sample rate {rate}")));
        }
        Ok(Self {
            rate,
            fixed: Some(Fixed::new(rate)),
        })
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let Some(fixed) = &mut self.fixed else {
            out.extend_from_slice(input);
            return;
        };
        fixed.fed += input.len() as u64 / 2;
        let mut frames = input
            .as_chunks()
            .0
            .iter()
            .map(|&[left, right]| Frame::new(left, right));
        loop {
            let room = fixed.plan.block_in - fixed.pending.len();
            fixed.pending.extend(frames.by_ref().take(room));
            if fixed.pending.len() < fixed.plan.block_in {
                return;
            }
            fixed.run(u64::MAX, out);
        }
    }

    /// Drains the filter so the output length matches the input duration.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        let Some(fixed) = &mut self.fixed else {
            return;
        };
        let expected = (fixed.fed * u64::from(OUTPUT_RATE)).div_ceil(u64::from(self.rate));
        while fixed.produced < expected {
            fixed.pending.resize(fixed.plan.block_in, Frame::default());
            fixed.run(expected, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert(rate: u32, input: &[f32], step: usize) -> Vec<f32> {
        let mut resampler = To48k::new(rate).unwrap();
        let mut out = Vec::new();
        for block in input.chunks(step * 2) {
            resampler.push(block, &mut out);
        }
        resampler.finish(&mut out);
        out
    }

    fn tone(rate: u32, hertz: f64) -> Vec<f32> {
        (0..rate)
            .flat_map(|n| {
                let at = std::f64::consts::TAU * hertz * f64::from(n) / f64::from(rate);
                [at.sin() as f32, at.cos() as f32]
            })
            .collect()
    }

    /// The loudness of the middle of `sound`, where a full tone has 0 dB.
    fn level(sound: &[f32]) -> f64 {
        let middle = &sound[9_600..sound.len() - 9_600];
        let power: f64 = middle.iter().map(|&s| f64::from(s).powi(2)).sum();
        10.0 * (2.0 * power / middle.len() as f64).log10()
    }

    #[test]
    fn preserves_duration_and_alignment() {
        for rate in [11_025, 22_050, 32_000, 44_100, 88_200, 96_000] {
            // One second with an impulse half way through.
            let frames = rate as usize;
            let mut input = vec![0.0f32; frames * 2];
            input[frames / 2 * 2] = 1.0;
            let out = convert(rate, &input, 1_000);
            assert_eq!(out.len(), 48_000 * 2, "{rate} Hz");
            let peak = (0..48_000)
                .max_by(|&a, &b| out[a * 2].abs().total_cmp(&out[b * 2].abs()))
                .unwrap();
            assert!(peak.abs_diff(24_000) <= 3, "{rate} Hz: impulse at {peak}");
        }
    }

    #[test]
    fn keeps_every_tone_that_can_be_heard() {
        for rate in [44_100, 88_200, 96_000, 192_000] {
            for hertz in [50.0, 1_000.0, 10_000.0, 16_000.0, 19_000.0] {
                let input = tone(rate, hertz);
                let out = convert(rate, &input, 1_152);
                let error: Vec<f32> = out
                    .iter()
                    .zip(tone(48_000, hertz))
                    .map(|(a, b)| a - b)
                    .collect();
                let error = level(&error);
                assert!(error < -65.0, "{rate} Hz, {hertz} Hz tone: {error:.1} dB");
            }
        }
    }

    #[test]
    fn leaves_nothing_of_what_48_khz_cannot_hold() {
        for hertz in [25_000.0, 30_000.0, 40_000.0] {
            let left = level(&convert(96_000, &tone(96_000, hertz), 1_152));
            assert!(left < -100.0, "{hertz} Hz tone: {left:.1} dB");
        }
    }

    #[test]
    fn the_size_of_the_pieces_does_not_matter() {
        let input = tone(44_100, 440.0);
        let whole = convert(44_100, &input, 44_100);
        for step in [1, 7, 294, 295, 4_096] {
            assert_eq!(convert(44_100, &input, step), whole, "{step} frames");
        }
    }

    /// Every track built the same tables again, 13 KB of them.
    #[test]
    fn tracks_of_one_rate_share_their_tables() {
        let plan = |to48k: &To48k| to48k.fixed.as_ref().map(|fixed| fixed.plan.clone());
        // No other test uses this rate.
        let (one, other) = (To48k::new(12_345).unwrap(), To48k::new(12_345).unwrap());
        let shared = plan(&one).unwrap();
        assert!(Arc::ptr_eq(&shared, &plan(&other).unwrap()));

        let gone = Arc::downgrade(&shared);
        drop((one, other, shared));
        assert!(gone.upgrade().is_none(), "kept for nobody");
    }

    /// Tracks take turns on a thread, and what one leaves there is not heard in
    /// another.
    #[test]
    fn tracks_that_take_turns_do_not_mix() {
        let (first, second) = (tone(44_100, 440.0), tone(96_000, 1_000.0));
        let (mut a, mut b) = (To48k::new(44_100).unwrap(), To48k::new(96_000).unwrap());
        let (mut heard_a, mut heard_b) = (Vec::new(), Vec::new());
        let (mut of_a, mut of_b) = (first.chunks(1_000), second.chunks(3_000));
        loop {
            match (of_a.next(), of_b.next()) {
                (None, None) => break,
                (next_a, next_b) => {
                    a.push(next_a.unwrap_or_default(), &mut heard_a);
                    b.push(next_b.unwrap_or_default(), &mut heard_b);
                }
            }
        }
        a.finish(&mut heard_a);
        b.finish(&mut heard_b);
        assert_eq!(heard_a, convert(44_100, &first, 44_100));
        assert_eq!(heard_b, convert(96_000, &second, 96_000));
    }

    #[test]
    fn short_input_keeps_its_length() {
        for frames in [0, 1, 100, 293, 294, 600] {
            let out = convert(44_100, &vec![0.5; frames * 2], 64);
            assert_eq!(out.len() / 2, (frames * 48_000).div_ceil(44_100));
        }
    }
}
