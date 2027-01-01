//! Streaming processor: graph lifecycle, safe swaps and the timeline.

use std::collections::VecDeque;

use crate::admission::{AdmissionError, Budget, Reservation};
use crate::calibration::{engine as cal, transition as tcal};
use crate::dsp::{FS, Frame};
use crate::graph::Graph;
use crate::speed::MAX_PUSH;
use crate::{Category, Effect, Profile};

/// Largest input magnitude passed on to the filters.
const INPUT_LIMIT: f32 = 16.0;
/// More of the source than has ever to be kept, whatever the filters.
const HISTORY: usize = cal::SWAP_WARMUP + 58_000;
/// Source frames that a speed engine holds back, on top of the latency.
const HELD_BACK: usize = 8_192;
const SCRATCH: usize = 16 * MAX_PUSH;
const SEGMENTS: usize = 16;

fn sanitise(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-INPUT_LIMIT, INPUT_LIMIT)
    } else {
        0.0
    }
}

/// From output frame `out` onwards: `source + (k - out) * rate`.
#[derive(Clone, Copy)]
struct Segment {
    out: u64,
    source: f64,
    rate: f64,
}

struct Timeline(VecDeque<Segment>);

impl Timeline {
    fn new(graph: &Graph) -> Self {
        let mut segments = VecDeque::with_capacity(SEGMENTS);
        segments.push_back(Segment {
            out: 0,
            source: -(graph.latency() as f64) * graph.rate(),
            rate: graph.rate(),
        });
        Self(segments)
    }

    fn push(&mut self, segment: Segment) {
        if self.0.len() == SEGMENTS {
            self.0.pop_front();
        }
        self.0.push_back(segment);
    }

    fn source_at(&self, out: u64) -> f64 {
        let s = self
            .0
            .iter()
            .rev()
            .find(|s| s.out <= out)
            .unwrap_or(&self.0[0]);
        s.source + (out as f64 - s.out as f64) * s.rate
    }

    /// Output frame at which the latest segment reaches `source`.
    fn output_at(&self, source: f64) -> u64 {
        let s = self.0[self.0.len() - 1];
        (s.out as f64 + (source - s.source) / s.rate)
            .round()
            .max(0.0) as u64
    }
}

/// Ring of the most recent source frames.
struct History {
    data: Vec<Frame>,
    end: u64,
}

impl History {
    /// As much as it takes to replace `graph`.
    fn length(graph: &Graph) -> usize {
        let latency = (graph.latency() as f64 * graph.rate()).ceil() as usize;
        let held = if graph.has_speed() { HELD_BACK } else { 0 };
        cal::SWAP_WARMUP + latency + held
    }

    fn new(graph: &Graph) -> Self {
        Self {
            data: vec![[0.0; 2]; Self::length(graph)],
            end: 0,
        }
    }

    /// Makes room for what it takes to replace `graph` too.
    fn grow(&mut self, graph: &Graph) {
        let length = Self::length(graph);
        if length <= self.data.len() {
            return;
        }
        let mut kept = Vec::new();
        self.copy(self.start(), self.end, &mut kept);
        let end = self.end;
        self.data = vec![[0.0; 2]; length];
        self.end = end - kept.len() as u64;
        self.extend(&kept);
    }

    /// Where the frame `at` is.
    fn place(&self, at: u64) -> usize {
        (at % self.data.len() as u64) as usize
    }

    fn extend(&mut self, mut frames: &[Frame]) {
        while !frames.is_empty() {
            let place = self.place(self.end);
            let room = &mut self.data[place..];
            let (now, later) = frames.split_at(frames.len().min(room.len()));
            room[..now.len()].copy_from_slice(now);
            self.end += now.len() as u64;
            frames = later;
        }
    }

    fn start(&self) -> u64 {
        self.end.saturating_sub(self.data.len() as u64)
    }

    fn copy(&self, from: u64, to: u64, out: &mut Vec<Frame>) {
        out.clear();
        out.extend((from..to).map(|at| self.data[self.place(at)]));
    }
}

/// A replacement graph being crossfaded in.
struct Switch {
    next: Graph,
    old: VecDeque<Frame>,
    new: VecDeque<Frame>,
    /// Frames of `next` before the switch point still to be discarded.
    skip: u64,
    progress: usize,
}

impl Switch {
    fn accept(&mut self, frames: &[Frame]) {
        let drop = self.skip.min(frames.len() as u64) as usize;
        self.skip -= drop as u64;
        self.new.extend(&frames[drop..]);
    }
}

fn raised_cosine(x: f64) -> f64 {
    (1.0 - (std::f64::consts::PI * x.clamp(0.0, 1.0)).cos()) / 2.0
}

/// Output gain applied after the graph: the fades.
struct Output {
    emitted: u64,
    /// Emission stops here (used while flushing).
    limit: u64,
    origin: u64,
    /// Where the track starts to be heard, which is where it fades in.
    start: u64,
    duration: Option<u64>,
    fade_in: bool,
    fade_out: bool,
    peak: f32,
}

impl Output {
    fn fade_gain(&self, source: f64) -> f32 {
        let position = self.origin as f64 + source.max(0.0);
        let mut gain = 1.0;
        // Most of a track lies between the fades, where a cosine per frame
        // would only ever give one.
        if self.fade_in {
            let done = (position - self.start as f64) / (tcal::FADE_IN_S * FS);
            if done < 1.0 {
                gain *= raised_cosine(done);
            }
        }
        if let (true, Some(duration)) = (self.fade_out, self.duration) {
            let left = (duration as f64 - position) / (tcal::FADE_OUT_S * FS);
            if left < 1.0 {
                gain *= raised_cosine(left);
            }
        }
        gain as f32
    }

    fn emit(
        &mut self,
        frames: impl Iterator<Item = Frame>,
        timeline: &Timeline,
        out: &mut Vec<f32>,
    ) {
        for mut f in frames {
            if self.emitted >= self.limit {
                // Keep draining so the iterator's source is consumed.
                continue;
            }
            if self.fade_in || self.fade_out {
                let gain = self.fade_gain(timeline.source_at(self.emitted));
                f = f.map(|v| v * gain);
            }
            for v in f {
                let v = if v.is_finite() { v } else { 0.0 };
                self.peak = self.peak.max(v.abs());
                out.push(v);
            }
            self.emitted += 1;
        }
    }

    /// [`emit`](Self::emit) without a fade, a block at a time.
    fn emit_as_is(&mut self, frames: &[Frame], out: &mut Vec<f32>) {
        let left = usize::try_from(self.limit.saturating_sub(self.emitted)).unwrap_or(usize::MAX);
        let samples = frames[..frames.len().min(left)].as_flattened();
        let from = out.len();
        out.extend(samples.iter().map(|v| if v.is_finite() { *v } else { 0.0 }));
        let (blocks, rest) = out[from..].as_chunks::<8>();
        let mut peaks = [self.peak; 8];
        for block in blocks {
            for (peak, v) in peaks.iter_mut().zip(block) {
                *peak = if v.abs() > *peak { v.abs() } else { *peak };
            }
        }
        let rest = rest.iter().map(|v| v.abs());
        self.peak = peaks.into_iter().chain(rest).fold(self.peak, f32::max);
        self.emitted += samples.len() as u64 / 2;
    }
}

/// Streaming effect processor for one playback.
///
/// Audio is interleaved stereo `f32` at 48 kHz. Apart from construction,
/// [`swap`](Self::swap), [`reset`](Self::reset) and [`seek`](Self::seek),
/// processing does not allocate once the output vector has enough capacity. A
/// swap that had to wait for the one before it allocates when that one ends.
pub struct Processor {
    profile: Profile,
    reservation: Reservation,
    active: Graph,
    switch: Option<Switch>,
    pending: Option<Graph>,
    history: History,
    timeline: Timeline,
    output: Output,
    input: Vec<Frame>,
    primed: Vec<Frame>,
    produced: Vec<Frame>,
    replacement: Vec<Frame>,
}

/// The part of a profile that needs a processing graph.
fn graph_effects(profile: &Profile) -> impl Iterator<Item = Effect> + '_ {
    profile
        .effects()
        .filter(|e| e.category() != Category::Transition)
}

impl Processor {
    /// Reserves the profile's cost from `budget` and builds the graph.
    pub fn new(profile: &Profile, budget: &Budget) -> Result<Self, AdmissionError> {
        let reservation = budget.try_reserve(profile.cost_units())?;
        let active = Graph::build(profile);
        let timeline = Timeline::new(&active);
        let history = History::new(&active);
        Ok(Self {
            profile: *profile,
            reservation,
            active,
            switch: None,
            pending: None,
            history,
            timeline,
            output: Output {
                emitted: 0,
                limit: u64::MAX,
                origin: 0,
                start: 0,
                duration: None,
                fade_in: profile.is_active(Effect::FadeIn),
                fade_out: profile.is_active(Effect::FadeOut),
                peak: 0.0,
            },
            input: Vec::with_capacity(MAX_PUSH),
            primed: Vec::with_capacity(MAX_PUSH),
            produced: Vec::with_capacity(SCRATCH),
            replacement: Vec::with_capacity(SCRATCH),
        })
    }

    /// The requested profile (in effect once any running swap has finished).
    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// An output vector capacity that one [`process`](Self::process) call with
    /// `input_frames` does not exceed, including the burst at the end of a swap.
    /// Only a swap from a high tempo to one far below half speed can give more,
    /// once; the vector then grows.
    pub fn output_capacity(input_frames: usize) -> usize {
        // At the slowest tempo ten frames come out for one. The room for a swap
        // has enough of that for one short block.
        let slow = 8 * input_frames.saturating_sub(MAX_PUSH);
        2 * (2 * input_frames + slow + 2 * HISTORY)
    }

    fn target(&self) -> &Graph {
        self.pending
            .as_ref()
            .or(self.switch.as_ref().map(|s| &s.next))
            .unwrap_or(&self.active)
    }

    /// Presentation latency in output frames of the requested graph.
    pub fn latency(&self) -> usize {
        self.target().latency()
    }

    /// Source frames consumed per output frame (the speed factor).
    pub fn rate(&self) -> f64 {
        self.target().rate()
    }

    /// Whether a graph crossfade is still running.
    pub fn is_swapping(&self) -> bool {
        self.switch.is_some()
    }

    /// Output frames produced since the last reset or seek.
    pub fn output_frames(&self) -> u64 {
        self.output.emitted
    }

    /// Source frame of the track heard at `output_frame` (counted since the
    /// last reset or seek), accounting for latency and speed changes. Exact as
    /// long as no more than 15 swaps lie between that frame and the newest one.
    pub fn source_position(&self, output_frame: u64) -> u64 {
        let relative = self.timeline.source_at(output_frame).max(0.0);
        self.output.origin + relative.round() as u64
    }

    /// Track length in source frames; needed by fade-out.
    pub fn set_track_duration(&mut self, frames: Option<u64>) {
        self.output.duration = frames;
    }

    /// Source frame at which the track begins to be heard; needed by fade-in.
    pub fn set_track_start(&mut self, frame: u64) {
        self.output.start = frame;
    }

    /// `frames` of the track were left out before the next input frame. The
    /// sound goes on as if they had not been there.
    ///
    /// What is still inside the effects, [`latency`](Self::latency) frames, already
    /// counts as sound from after the gap.
    pub fn skip(&mut self, frames: u64) {
        self.output.origin += frames;
    }

    /// Processes interleaved stereo frames and appends the result to `out`.
    /// Speed effects and swaps change how many frames come out.
    ///
    /// # Panics
    /// If `input` has an odd number of samples.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        assert!(
            input.len().is_multiple_of(2),
            "input must be interleaved stereo"
        );
        for chunk in input.chunks(2 * MAX_PUSH) {
            self.input.clear();
            self.input.extend(
                chunk
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|f| [sanitise(f[0]), sanitise(f[1])]),
            );
            self.history.extend(&self.input);
            self.run(out);
        }
    }

    /// Runs the frames in `self.input` through the graph(s).
    fn run(&mut self, out: &mut Vec<f32>) {
        self.active.push(&self.input, &mut self.produced);
        let Some(switch) = &mut self.switch else {
            if self.output.fade_in || self.output.fade_out {
                let produced = self.produced.iter().copied();
                self.output.emit(produced, &self.timeline, out);
            } else {
                self.output.emit_as_is(&self.produced, out);
            }
            return;
        };
        switch.next.push(&self.input, &mut self.replacement);
        // No more of the old sound than the crossfade still needs: a fast graph
        // may take long to catch up with a slow one.
        let room = cal::SWAP_FADE - switch.progress - switch.old.len();
        switch.old.extend(self.produced.iter().take(room));
        switch.accept(&self.replacement);

        // Both queues hold frames of the same source time at the front.
        let ready = switch
            .old
            .len()
            .min(switch.new.len())
            .min(cal::SWAP_FADE - switch.progress);
        let progress = switch.progress;
        let mixed = switch
            .old
            .drain(..ready)
            .zip(switch.new.drain(..ready))
            .enumerate()
            .map(|(i, (a, b))| {
                let x = (progress + i) as f64 + 0.5;
                let g = raised_cosine(x / cal::SWAP_FADE as f64) as f32;
                [a[0] + g * (b[0] - a[0]), a[1] + g * (b[1] - a[1])]
            });
        self.output.emit(mixed, &self.timeline, out);
        switch.progress += ready;
        if switch.progress >= cal::SWAP_FADE {
            self.finish_switch(out);
        }
    }

    fn finish_switch(&mut self, out: &mut Vec<f32>) {
        let Some(mut switch) = self.switch.take() else {
            return;
        };
        self.output.emit(switch.new.drain(..), &self.timeline, out);
        self.active = switch.next;
        match self.pending.take() {
            Some(next) => self.begin_switch(next),
            None => self.settle_reservation(),
        }
    }

    /// Releases what the finished graphs no longer need.
    fn settle_reservation(&mut self) {
        // The reservation is never below the profile cost, and shrinking
        // cannot fail.
        let result = self.reservation.resize(self.profile.cost_units());
        debug_assert!(result.is_ok());
    }

    /// Switches to another profile without skipping source time. On error the
    /// current graph and profile are kept unchanged.
    ///
    /// The old and new graph run together for 40 ms of output after the new
    /// one has caught up. A graph with a higher latency pauses output for the
    /// difference while it catches up.
    pub fn swap(&mut self, profile: &Profile) -> Result<(), AdmissionError> {
        if *profile == self.profile {
            return Ok(());
        }
        // Another tempo is another graph, though the effect is the same.
        let rebuild = profile.tempo() != self.profile.tempo()
            || profile.volume() != self.profile.volume()
            || !graph_effects(profile).eq(graph_effects(&self.profile));
        let needed = if rebuild || self.switch.is_some() {
            self.reservation.units().max(profile.cost_units())
        } else {
            profile.cost_units()
        };
        self.reservation.resize(needed)?;
        self.profile = *profile;
        self.output.fade_in = profile.is_active(Effect::FadeIn);
        self.output.fade_out = profile.is_active(Effect::FadeOut);
        if rebuild {
            let next = Graph::build(profile);
            if self.switch.is_some() {
                self.pending = Some(next);
            } else {
                self.begin_switch(next);
            }
        }
        Ok(())
    }

    /// Primes `next` from history so that its first kept frame has the same
    /// source time as the next frame of the active graph.
    fn begin_switch(&mut self, next: Graph) {
        let time = self.timeline.source_at(self.output.emitted);
        let rate = next.rate();
        let from = (time.floor() - cal::SWAP_WARMUP as f64).max(self.history.start() as f64);
        let from = (from.max(0.0) as u64).min(self.history.end);
        let skip = ((time - from as f64) / rate + next.latency() as f64).round() as i64;

        let mut switch = Switch {
            next,
            old: VecDeque::with_capacity(cal::SWAP_FADE),
            new: VecDeque::with_capacity(4 * HISTORY),
            skip: skip.max(0) as u64,
            progress: 0,
        };
        // Time before the new graph's own start is silence.
        switch
            .new
            .extend(std::iter::repeat_n([0.0; 2], (-skip).max(0) as usize));
        let mut position = from;
        while position < self.history.end {
            let end = (position + MAX_PUSH as u64).min(self.history.end);
            self.history.copy(position, end, &mut self.primed);
            switch.next.push(&self.primed, &mut self.replacement);
            switch.accept(&self.replacement);
            position = end;
        }
        self.history.grow(&switch.next);
        self.timeline.push(Segment {
            out: self.output.emitted,
            source: time,
            rate,
        });
        self.switch = Some(switch);
    }

    fn silence(&mut self) {
        self.input.clear();
        self.input.resize(MAX_PUSH, [0.0; 2]);
    }

    /// Renders everything still inside the processor after the end of a track,
    /// including a bounded effect tail. Call [`reset`](Self::reset) before
    /// processing another track.
    pub fn flush(&mut self, out: &mut Vec<f32>) {
        // A change that has not started could no longer be heard.
        self.pending = None;
        self.active.end_of_input();
        if let Some(switch) = &mut self.switch {
            switch.next.end_of_input();
        }
        let source = self.history.end as f64;
        // Bounds the loops even if an engine stopped producing.
        let tail = (cal::MAX_TAIL as f64 * self.rate().max(1.0)) as usize;
        let mut rounds = (tail + 4 * HISTORY) / MAX_PUSH;

        // Programme material, delayed by the latency of the final graph.
        while rounds > 0 {
            let end = self.timeline.output_at(source);
            if self.switch.is_none() && self.output.emitted >= end {
                break;
            }
            // The last of these blocks may reach into the tail.
            let tail = end + self.active.tail() as u64;
            self.output.limit = self.switch.as_ref().map_or(tail, |switch| {
                // The old sound is heard until the crossfade is over.
                let faded = self.output.emitted + (cal::SWAP_FADE - switch.progress) as u64;
                (end + switch.next.tail() as u64).max(tail.min(faded))
            });
            self.silence();
            self.run(out);
            rounds -= 1;
        }

        // Tail, until it is quiet or reaches its bound.
        let end = self.timeline.output_at(source) + self.active.tail() as u64;
        self.output.limit = end;
        let mut quiet = 0;
        while rounds > 0 && self.output.emitted < end && quiet < cal::QUIET_FRAMES {
            let before = self.output.emitted;
            self.output.peak = 0.0;
            self.silence();
            self.run(out);
            if self.output.peak < cal::QUIET_PEAK {
                quiet += (self.output.emitted - before) as usize;
            } else {
                quiet = 0;
            }
            rounds -= 1;
        }
        self.output.limit = u64::MAX;
    }

    /// Stop or skip: drops all DSP state and the track information.
    pub fn reset(&mut self) {
        self.restart(0);
        self.output.duration = None;
        self.output.start = 0;
    }

    /// Drops all DSP state; the next input frame is `source_frame` of the track.
    pub fn seek(&mut self, source_frame: u64) {
        self.restart(source_frame);
    }

    fn restart(&mut self, origin: u64) {
        self.switch = None;
        self.pending = None;
        self.settle_reservation();
        self.active = Graph::build(&self.profile);
        self.timeline = Timeline::new(&self.active);
        self.history = History::new(&self.active);
        self.output.emitted = 0;
        self.output.limit = u64::MAX;
        self.output.origin = origin;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every filter alone, everything that goes together with it, and every
    /// tempo that is far from the usual one.
    fn profiles() -> Vec<Profile> {
        let mut all = Vec::new();
        for (index, effect) in Effect::ALL.into_iter().enumerate() {
            let mut profile = Profile::new();
            profile.on(effect).expect("alone it conflicts with nothing");
            all.push(profile);
            for other in Effect::ALL
                .into_iter()
                .cycle()
                .skip(index)
                .take(Effect::ALL.len())
            {
                if profile.conflicts(other).is_empty() {
                    profile.on(other).expect("it does not conflict");
                }
            }
            all.push(profile);
        }
        for tempo in [10, 25, 50, 90, 150, 300] {
            let mut profile = Profile::new();
            profile.set_tempo(tempo).expect("in the range");
            all.push(profile);
        }
        all
    }

    /// A replacement starts from the source of what is about to be heard. With
    /// less of it at hand, part of the track would be missing.
    #[test]
    fn enough_of_the_source_is_kept() {
        let budget = Budget::new(u32::MAX);
        let mut most = 0.0_f64;
        for profile in profiles() {
            let mut processor = Processor::new(&profile, &budget).expect("the budget is endless");
            let mut out = Vec::new();
            for block in 0..150 {
                let input: Vec<f32> = (0..2 * MAX_PUSH)
                    .map(|i| ((block * 2 * MAX_PUSH + i) as f32 * 0.013).sin() * 0.5)
                    .collect();
                out.clear();
                processor.process(&input, &mut out);
                let heard = processor.timeline.source_at(processor.output.emitted);
                let behind = processor.history.end as f64 - heard;
                let room = processor.history.data.len() - cal::SWAP_WARMUP;
                assert!(behind <= room as f64, "{profile:?}: {behind} of {room}");
                most = most.max(behind);
            }
        }
        let kept = most + cal::SWAP_WARMUP as f64;
        assert!(kept <= HISTORY as f64, "{most}");
    }

    fn tone(level: f32) -> Vec<f32> {
        (0..2 * 48_000)
            .map(|i| ((i / 2) as f32 * 0.05).sin() * level)
            .collect()
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0, |peak, v| peak.max(v.abs()))
    }

    #[test]
    fn the_volume_scales_the_sound_and_never_clips() {
        let budget = Budget::new(0);
        for (percent, level, expected) in [
            (0, 0.5, 0.0),
            (50, 0.5, 0.25),
            (100, 0.5, 0.5),
            (300, 0.1, 0.3),
            (1000, 0.05, 0.5),
            // The limiter holds what would be too loud.
            (1000, 0.9, crate::calibration::limiter::CEILING),
        ] {
            let profile = Profile::new().at_volume(percent);
            let mut processor = Processor::new(&profile, &budget).expect("volume costs nothing");
            let mut out = Vec::new();
            processor.process(&tone(level), &mut out);
            let heard = peak(&out[48_000..]);
            assert!((heard - expected).abs() < 0.01, "{percent}: {heard}");
            assert!(peak(&out) <= crate::calibration::limiter::CEILING);
        }
    }

    #[test]
    fn a_new_volume_comes_without_a_click_or_a_gap() {
        let mut processor = Processor::new(&Profile::new(), &Budget::new(0)).expect("it is free");
        let input = tone(0.05);
        let mut out = Vec::new();
        for (index, block) in input.chunks(1920).enumerate() {
            match index {
                10 => processor.swap(&Profile::new().at_volume(1000)),
                30 => processor.swap(&Profile::new()),
                _ => Ok(()),
            }
            .expect("it is free");
            processor.process(block, &mut out);
        }
        assert_eq!(out.len(), input.len());
        // The tone itself moves by 0.025 from one frame to the next at 1000 %.
        let frames = out.as_chunks::<2>().0;
        let step = frames
            .windows(2)
            .fold(0.0_f32, |most, w| most.max((w[1][0] - w[0][0]).abs()));
        assert!(step < 0.03, "{step}");
        assert!(peak(&out[2 * 960 * 20..2 * 960 * 29]) > 0.45);
        assert!(peak(&out[2 * 960 * 45..]) < 0.06);
    }

    #[test]
    fn the_fades_are_what_they_were_with_a_cosine_for_every_frame() {
        let duration = 20 * FS as u64;
        let output = Output {
            emitted: 0,
            limit: u64::MAX,
            origin: 0,
            start: 0,
            duration: Some(duration),
            fade_in: true,
            fade_out: true,
            peak: 0.0,
        };
        for frame in (0..duration + 100).step_by(7) {
            let at = frame as f64;
            let before = raised_cosine(at / (tcal::FADE_IN_S * FS))
                * raised_cosine((duration as f64 - at) / (tcal::FADE_OUT_S * FS));
            assert_eq!(
                output.fade_gain(at).to_bits(),
                (before as f32).to_bits(),
                "{frame}"
            );
        }
    }

    #[test]
    fn a_swap_keeps_no_more_of_the_old_sound_than_it_needs() {
        let budget = Budget::new(u32::MAX);
        let mut slow = Profile::new();
        slow.set_tempo(10).unwrap();
        let mut fast = Profile::new();
        fast.set_tempo(300).unwrap();
        fast.on(Effect::Reverse).unwrap();
        let mut processor = Processor::new(&slow, &budget).unwrap();
        let (block, mut out) = ([0.1; 1_920], Vec::new());
        for _ in 0..20 {
            processor.process(&block, &mut out);
        }
        processor.swap(&fast).unwrap();
        let mut most = 0;
        while processor.is_swapping() {
            out.clear();
            processor.process(&block, &mut out);
            most = most.max(processor.switch.as_ref().map_or(0, |s| s.old.len()));
        }
        assert!(most <= cal::SWAP_FADE, "{most}");
    }

    #[test]
    fn a_track_that_ends_during_a_swap_gets_no_silence() {
        let budget = Budget::new(u32::MAX);
        let plain = Profile::new();
        let mut processor = Processor::new(&plain, &budget).unwrap();
        let mut out = Vec::new();
        processor.process(&[0.1; 1_920], &mut out);
        processor.swap(&plain.at_volume(50)).unwrap();
        processor.flush(&mut out);
        assert_eq!(out.len(), 1_920);
        assert!(!processor.is_swapping());
    }

    #[test]
    fn the_old_sound_fades_out_past_the_end_of_the_track() {
        let budget = Budget::new(u32::MAX);
        let mut profile = Profile::new();
        profile.on(Effect::LargeRoom).unwrap();
        let mut processor = Processor::new(&profile, &budget).unwrap();
        let mut out = Vec::new();
        for _ in 0..50 {
            processor.process(&[0.3; 1_920], &mut out);
        }
        processor.swap(&Profile::new()).unwrap();
        processor.flush(&mut out);
        let past = &out[50 * 1_920..];
        assert!(
            past.iter().any(|v| v.abs() > 0.001),
            "{} samples",
            past.len()
        );
        let end = &past[past.len() - 20..];
        assert!(end.iter().all(|v| v.abs() < 0.001), "{end:?}");
        assert!(past.len() <= 2 * cal::SWAP_FADE, "{}", past.len());
    }
}
