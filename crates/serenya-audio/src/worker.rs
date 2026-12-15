//! The decode thread: demux, decode, resample, process and fill the queue.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use resonare::Codec;
use symphonia::core::formats::Packet;
use tokio::sync::oneshot;

use crate::demux::{Media, OUTPUT_RATE};
use crate::error::AudioError;
use crate::pipeline::{
    CHUNK_FRAMES, Chunk, Command, Item, PCM_CHUNK_BYTES, Shared, StreamInfo, to_duration, to_frames,
};
use crate::plan::Mode;
use crate::processor::Processor;
use crate::resample::To48k;
use crate::source::{OpenedMedia, SourceSpec};

/// Decoder warm-up decoded and discarded before a seek target.
const PREROLL: Duration = Duration::from_millis(80);
/// Packets inspected before committing to passthrough.
const PASSTHROUGH_PROBE_PACKETS: usize = 25;
const PREBUFFER_FRAMES: u64 = OUTPUT_RATE as u64 / 5;

type Reply = oneshot::Sender<Result<(), AudioError>>;

pub(crate) type Ready = oneshot::Sender<Result<StreamInfo, AudioError>>;

struct Dsp {
    processor: Box<dyn Processor>,
    fed: u64,
    produced: u64,
    /// Input index and source position where the current timeline began.
    segment_input: u64,
    segment_source: Option<u64>,
}

impl Dsp {
    fn new(processor: Box<dyn Processor>) -> Self {
        Self {
            processor,
            fed: 0,
            produced: 0,
            segment_input: 0,
            segment_source: None,
        }
    }

    fn source_of(&self, input_frame: u64) -> u64 {
        self.segment_source.unwrap_or(0) + input_frame.saturating_sub(self.segment_input)
    }

    /// Drains the processor into `out`.
    fn flush(&mut self, out: &mut Vec<f32>) {
        out.clear();
        self.processor.flush(out);
        self.produced += out.len() as u64 / 2;
    }
}

pub(crate) struct Worker {
    shared: Arc<Shared>,
    spec: SourceSpec,
    mode: Mode,
    capacity: u64,
    passthrough_capacity: u64,
    media: Option<Media>,
    base48: i64,
    jumpable: bool,
    live: bool,
    peeked: VecDeque<Packet>,
    /// Source position of the first frame produced since the last jump.
    anchor: Option<i64>,
    produced: u64,
    skip_until: i64,
    resampler: Option<To48k>,
    dsp: Option<Dsp>,
    decoded: Vec<f32>,
    resampled: Vec<f32>,
    processed: Vec<f32>,
    pending: Vec<f32>,
    pending_start: u64,
    pending_end: u64,
    drained: bool,
    /// A seek waiting for its first audio before the old queue is replaced.
    swap: Option<(u64, Reply)>,
}

impl Worker {
    pub fn new(
        shared: Arc<Shared>,
        spec: SourceSpec,
        mode: Mode,
        processor: Option<Box<dyn Processor>>,
        capacity: u64,
        passthrough_capacity: u64,
    ) -> Self {
        Self {
            shared,
            spec,
            mode: if processor.is_some() {
                Mode::Transcode
            } else {
                mode
            },
            capacity,
            passthrough_capacity,
            media: None,
            base48: 0,
            jumpable: false,
            live: false,
            peeked: VecDeque::new(),
            anchor: None,
            produced: 0,
            skip_until: 0,
            resampler: None,
            dsp: processor.map(Dsp::new),
            decoded: Vec::new(),
            resampled: Vec::new(),
            processed: Vec::new(),
            pending: Vec::new(),
            pending_start: 0,
            pending_end: 0,
            drained: false,
            swap: None,
        }
    }

    fn adopt(&mut self, opened: OpenedMedia) {
        self.base48 = to_frames(opened.base) as i64;
        self.jumpable = opened.jumpable;
        self.live = opened.live;
        self.media = Some(opened.media);
    }

    fn start(&mut self, start: Duration) -> Result<StreamInfo, AudioError> {
        let opened = self.spec.open(start)?;
        let duration = opened.duration;
        self.adopt(opened);
        if self.mode == Mode::Passthrough && !self.passthrough_compatible()? {
            self.mode = Mode::Transcode;
        }
        let media = self.media.as_ref().ok_or(AudioError::Stopped)?;
        let info = StreamInfo {
            mode: self.mode,
            codec: media.details.codec,
            source_sample_rate: media.details.sample_rate,
            channels: media.details.channels,
            duration,
            live: self.live,
            seekable: !self.live,
        };
        if !start.is_zero() && !self.live {
            self.seek(to_frames(start))?;
        }
        Ok(info)
    }

    /// Passthrough needs plain Opus in 20 ms packets.
    fn passthrough_compatible(&mut self) -> Result<bool, AudioError> {
        let Some(media) = &mut self.media else {
            return Ok(false);
        };
        if media.details.codec != Codec::Opus || media.details.opus_gain_db != 0.0 {
            return Ok(false);
        }
        while self.peeked.len() < PASSTHROUGH_PROBE_PACKETS {
            let Some(packet) = media.next_packet()? else {
                break;
            };
            let samples = opus2::packet::get_nb_samples(packet.buf(), OUTPUT_RATE);
            self.peeked.push_back(packet);
            if samples.ok() != Some(CHUNK_FRAMES) {
                return Ok(false);
            }
        }
        Ok(!self.peeked.is_empty())
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, AudioError> {
        if let Some(packet) = self.peeked.pop_front() {
            return Ok(Some(packet));
        }
        match &mut self.media {
            Some(media) => media.next_packet(),
            None => Err(AudioError::Stopped),
        }
    }

    /// Forgets everything derived from the old demuxer position.
    fn reset_timeline(&mut self) {
        self.peeked.clear();
        self.anchor = None;
        self.produced = 0;
        self.resampler = None;
    }

    fn reopen(&mut self, at: Duration) -> Result<(), AudioError> {
        self.media = None;
        let opened = self.spec.open(at)?;
        self.adopt(opened);
        self.reset_timeline();
        Ok(())
    }

    fn seek(&mut self, target48: u64) -> Result<(), AudioError> {
        if self.live {
            return Err(AudioError::NotSeekable);
        }
        let from = to_duration(target48).saturating_sub(PREROLL);
        let decoded_to = self
            .anchor
            .map_or(0, |a| a.saturating_add_unsigned(self.produced));
        if self.spec.is_hls() {
            self.reopen(from)?;
        } else if self.jumpable {
            let jumped = self.media.as_mut().is_some_and(|media| {
                let pre_skip = u64::from(media.details.pre_skip);
                // Landing past the target itself, not past the pre-rolled
                // request, means the demuxer could not go back.
                media
                    .seek(from + to_duration(pre_skip))
                    .is_ok_and(|landed| landed <= (target48 + pre_skip) as i64)
            });
            if jumped {
                self.reset_timeline();
            } else {
                // The demuxer cannot jump (or lost its place): read forward.
                self.reopen(Duration::ZERO)?;
            }
        } else if self.drained || (target48 as i64) < decoded_to || self.media.is_none() {
            self.reopen(Duration::ZERO)?;
        }
        self.skip_until = target48 as i64;
        self.drained = false;
        self.pending.clear();
        self.pending_start = target48;
        self.pending_end = target48;
        if let Some(dsp) = &mut self.dsp {
            dsp.flush(&mut self.processed);
            dsp.segment_input = dsp.fed;
            dsp.segment_source = None;
        }
        Ok(())
    }

    fn set_processor(&mut self, processor: Option<Box<dyn Processor>>) {
        if let Some(mut old) = self.dsp.take() {
            old.flush(&mut self.processed);
            self.pending.extend_from_slice(&self.processed);
            if old.segment_source.is_some() {
                self.pending_end = self.pending_end.max(old.source_of(old.fed));
            }
        }
        self.dsp = processor.map(Dsp::new);
    }

    /// Sends `resampled[from..]`, which starts at source position `start`, on.
    fn feed(&mut self, from: usize, start: u64) {
        let block = &self.resampled[from * 2..];
        let end = start + block.len() as u64 / 2;
        let Some(dsp) = &mut self.dsp else {
            if self.pending.is_empty() {
                self.pending_start = start;
            }
            self.pending.extend_from_slice(block);
            self.pending_end = end;
            return;
        };
        if dsp.segment_source.is_none() {
            dsp.segment_source = Some(start);
            dsp.processor.begin(start);
        }
        self.processed.clear();
        dsp.processor.process(block, &mut self.processed);
        dsp.fed += block.len() as u64 / 2;
        dsp.produced += self.processed.len() as u64 / 2;
        self.pending.extend_from_slice(&self.processed);
        let position = dsp.source_of(dsp.processor.source_frame(dsp.produced));
        self.pending_end = position.min(end).max(self.pending_end);
    }

    fn emit_resampled(&mut self) {
        let frames = self.resampled.len() / 2;
        let Some(anchor) = self.anchor else {
            return;
        };
        let start = anchor.saturating_add_unsigned(self.produced);
        self.produced += frames as u64;
        let skip = self
            .skip_until
            .saturating_sub(start)
            .clamp(0, frames as i64);
        if (skip as usize) < frames {
            self.feed(skip as usize, (start + skip).max(0) as u64);
        }
    }

    fn consume(&mut self, packet: &Packet) -> Result<(), AudioError> {
        let Some(media) = &mut self.media else {
            return Err(AudioError::Stopped);
        };
        let timestamp = media.timestamp48(packet);
        let pre_skip = i64::from(media.details.pre_skip);
        let rate = match media.decode(packet, &mut self.decoded)? {
            Some(rate) => rate,
            // Conceal a damaged packet with silence to keep the timeline.
            None => {
                let Some(resampler) = &self.resampler else {
                    return Ok(());
                };
                let rate = resampler.rate();
                let frames = media.duration48(packet).min(u64::from(OUTPUT_RATE)) * u64::from(rate)
                    / u64::from(OUTPUT_RATE);
                self.decoded.resize(frames as usize * 2, 0.0);
                rate
            }
        };
        if self.decoded.is_empty() {
            return Ok(());
        }
        self.resampled.clear();
        if self.resampler.as_ref().is_none_or(|r| r.rate() != rate) {
            if let Some(mut old) = self.resampler.take() {
                old.finish(&mut self.resampled)?;
                self.emit_resampled();
                self.resampled.clear();
                self.anchor = self
                    .anchor
                    .map(|a| a.saturating_add_unsigned(self.produced));
                self.produced = 0;
            }
            self.resampler = Some(To48k::new(rate)?);
        }
        self.anchor
            .get_or_insert(self.base48 + timestamp - pre_skip);
        if let Some(resampler) = &mut self.resampler {
            resampler.push(&self.decoded, &mut self.resampled)?;
        }
        self.emit_resampled();
        Ok(())
    }

    fn drain(&mut self) -> Result<(), AudioError> {
        self.resampled.clear();
        if let Some(mut resampler) = self.resampler.take() {
            resampler.finish(&mut self.resampled)?;
            self.emit_resampled();
        }
        if let Some(dsp) = &mut self.dsp {
            dsp.flush(&mut self.processed);
            self.pending.extend_from_slice(&self.processed);
            if dsp.segment_source.is_some() {
                self.pending_end = self.pending_end.max(dsp.source_of(dsp.fed));
            }
        }
        self.drained = true;
        Ok(())
    }

    fn buffer(&self) -> Vec<u8> {
        self.shared.lock().free.pop().unwrap_or_default()
    }

    fn push(&mut self, item: Item) {
        let swap = self.swap.take();
        let mut state = self.shared.lock();
        if state.closed {
            return;
        }
        if let Some((target48, reply)) = swap {
            while let Some(old) = state.queue.pop_front() {
                if let Item::Audio(chunk) = old {
                    state.recycle(chunk.data);
                }
            }
            state.queued_frames = 0;
            state.seeking = state
                .commands
                .iter()
                .any(|c| matches!(c, Command::Seek { .. }));
            self.shared.position48.store(target48, Ordering::Relaxed);
            let _ = reply.send(match &item {
                Item::Failed(error) => Err(error.clone()),
                _ => Ok(()),
            });
        }
        match &item {
            Item::Audio(chunk) => state.queued_frames += u64::from(chunk.frames),
            _ => self.shared.decode_done.store(true, Ordering::Relaxed),
        }
        state.queue.push_back(item);
    }

    fn push_pcm(&mut self) {
        let samples = CHUNK_FRAMES * 2;
        let frames = (self.pending.len() / 2) as u64;
        let span = self.pending_end.saturating_sub(self.pending_start);
        let end48 = if frames <= CHUNK_FRAMES as u64 {
            self.pending_end
        } else {
            self.pending_start + span * CHUNK_FRAMES as u64 / frames
        };
        self.pending.resize(self.pending.len().max(samples), 0.0);
        let mut data = self.buffer();
        data.reserve(PCM_CHUNK_BYTES);
        for &sample in &self.pending[..samples] {
            let sample = if sample.is_finite() { sample } else { 0.0 };
            data.extend_from_slice(&sample.to_le_bytes());
        }
        self.pending.drain(..samples);
        self.pending_start = end48;
        self.push(Item::Audio(Chunk {
            data,
            end48,
            frames: CHUNK_FRAMES as u32,
        }));
    }

    /// Does a bounded step of work. `Ok(None)` once the source is exhausted,
    /// `Some(true)` when a chunk was queued.
    fn produce_pcm(&mut self) -> Result<Option<bool>, AudioError> {
        let full = self.pending.len() >= CHUNK_FRAMES * 2;
        if full || (self.drained && !self.pending.is_empty()) {
            self.push_pcm();
            return Ok(Some(true));
        }
        if self.drained {
            return Ok(None);
        }
        match self.next_packet()? {
            Some(packet) => self.consume(&packet)?,
            None => self.drain()?,
        }
        Ok(Some(false))
    }

    fn produce_opus(&mut self) -> Result<Option<bool>, AudioError> {
        let Some(packet) = self.next_packet()? else {
            return Ok(None);
        };
        let Ok(samples) = opus2::packet::get_nb_samples(packet.buf(), OUTPUT_RATE) else {
            return Ok(Some(false));
        };
        let Ok(length) = i16::try_from(packet.buf().len()) else {
            return Ok(Some(false));
        };
        let Some(media) = &self.media else {
            return Err(AudioError::Stopped);
        };
        let timestamp = media.timestamp48(&packet);
        let pre_skip = i64::from(media.details.pre_skip);
        let anchor = *self
            .anchor
            .get_or_insert(self.base48 + timestamp - pre_skip);
        let start = anchor.saturating_add_unsigned(self.produced);
        self.produced += samples as u64;
        let end = start.saturating_add_unsigned(samples as u64);
        if end <= self.skip_until {
            return Ok(Some(false));
        }
        let mut data = self.buffer();
        data.extend_from_slice(&length.to_le_bytes());
        data.extend_from_slice(packet.buf());
        self.push(Item::Audio(Chunk {
            data,
            end48: end.max(0) as u64,
            frames: samples as u32,
        }));
        Ok(Some(true))
    }

    fn handle(&mut self, command: Command, failure: &mut Option<AudioError>, done: &mut bool) {
        match command {
            Command::Processor(processor) => self.set_processor(processor),
            Command::Seek { target48, reply } => {
                if let Some(error) = failure {
                    let _ = reply.send(Err(error.clone()));
                    self.shared.lock().seeking = false;
                    return;
                }
                if let Some((_, superseded)) = self.swap.take() {
                    let _ = superseded.send(Ok(()));
                }
                match self.seek(target48) {
                    Ok(()) => {
                        self.swap = Some((target48, reply));
                        self.shared.decode_done.store(false, Ordering::Relaxed);
                        *done = false;
                    }
                    Err(e) => {
                        self.shared.lock().seeking = false;
                        let _ = reply.send(Err(e.clone()));
                        // A lost source ends playback; a refused seek does not.
                        if self.media.is_none() {
                            *failure = Some(e.clone());
                            self.push(Item::Failed(e));
                            *done = true;
                        }
                    }
                }
            }
        }
    }

    pub fn run(mut self, start: Duration, ready: Ready) {
        let info = match self.start(start) {
            Ok(info) => info,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        if self.mode == Mode::Passthrough {
            self.capacity = self.passthrough_capacity;
        }
        let mut ready = Some((ready, info));
        let mut failure = None;
        let mut done = false;
        let mut queued_any = false;
        loop {
            let command = {
                let mut state = self.shared.lock();
                loop {
                    if state.closed || state.consumed_end || self.shared.cancel.is_cancelled() {
                        return;
                    }
                    if let Some(command) = state.commands.pop_front() {
                        break Some(command);
                    }
                    let wanted = self.swap.is_some() || state.queued_frames < self.capacity;
                    if wanted && !done {
                        break None;
                    }
                    state = self
                        .shared
                        .wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            if let Some(command) = command {
                self.handle(command, &mut failure, &mut done);
                continue;
            }
            let produced = match self.mode {
                Mode::Transcode => self.produce_pcm(),
                Mode::Passthrough => self.produce_opus(),
            };
            match produced {
                Ok(Some(true)) => queued_any = true,
                Ok(Some(false)) => continue,
                Ok(None) => {
                    self.push(Item::End);
                    done = true;
                }
                Err(AudioError::Stopped) => return,
                Err(e) => {
                    // Release the transport; buffered audio still plays out.
                    self.media = None;
                    if !queued_any && let Some((ready, _)) = ready.take() {
                        let _ = ready.send(Err(e));
                        return;
                    }
                    failure = Some(e.clone());
                    self.push(Item::Failed(e));
                    done = true;
                }
            }
            if ready.is_some() {
                let queued = self.shared.lock().queued_frames;
                if (done || queued >= PREBUFFER_FRAMES.min(self.capacity))
                    && let Some((ready, info)) = ready.take()
                    && ready.send(Ok(info)).is_err()
                {
                    return;
                }
            }
        }
    }
}
