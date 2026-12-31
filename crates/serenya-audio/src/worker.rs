//! The decode worker: demux, decode, resample, process and fill the queue.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use resonare::Codec;
use symphonia::core::packet::Packet;
use symphonia::core::units::Timestamp;
use tokio::sync::oneshot;

use crate::cuts::Cuts;
use crate::demux::{Media, OUTPUT_RATE};
use crate::engine::Active;
use crate::engine::OpenOptions;
use crate::error::AudioError;
use crate::pipeline::{
    CHUNK_FRAMES, Chunk, Command, Item, PCM_CHUNK_BYTES, Parked, Shared, State, StreamInfo,
    to_duration, to_frames,
};
use crate::plan::Mode;
use crate::pool::{Job, Pool};
use crate::processor::Processor;
use crate::resample::To48k;
use crate::source::{OpenedMedia, SourceSpec};

/// Decoder warm-up decoded and discarded before a seek target.
const PREROLL: Duration = Duration::from_millis(80);
/// Packets inspected before committing to passthrough.
const PASSTHROUGH_PROBE_PACKETS: usize = 25;
const PREBUFFER_FRAMES: u64 = OUTPUT_RATE as u64 / 5;
/// From this far ahead of a cut, that much more is queued: the source is asked
/// for another part of the track there, which takes a moment.
const CUT_NEAR: u64 = 6 * OUTPUT_RATE as u64;
const CUT_RESERVE: u64 = 3 * OUTPUT_RATE as u64;
/// Decoded audio fades out before a cut, and in after it.
const CUT_FADE: u64 = OUTPUT_RATE as u64 / 100;

/// From how far behind the next moment it is made anew at most, where the packets
/// for less are not there.
const FARTHEST: usize = 8;
/// Made anew ahead of that and not heard, so that the processor and the encoder
/// are where they would be had they never done anything else.
const LEAD_CHUNKS: usize = 4;
/// At no more than twice the speed.
const MOST_LEAD: u64 = 2 * (LEAD_CHUNKS * CHUNK_FRAMES) as u64;

/// So many chunks that are still to be heard are made anew before they replace
/// the end of the queue, or as many as are left of it: a machine that stops for a
/// moment then does not leave a gap.
const RESERVE_CHUNKS: usize = PREBUFFER_FRAMES as usize / CHUNK_FRAMES;

/// Where the queue is to go on with what is made anew.
#[derive(Clone, Copy)]
struct Joint {
    /// Source position. Taken from what is queued: a processor that has begun
    /// again may not say at once where it is.
    at: u64,
    /// How much of the track a chunk covers, more or less at another speed.
    step: u64,
}

impl Joint {
    fn chunks_to(&self, position: u64) -> usize {
        let step = self.step.max(1);
        let chunks = (position.saturating_sub(self.at) + step / 2) / step;
        usize::try_from(chunks).unwrap_or(usize::MAX)
    }
}

type Reply = oneshot::Sender<Result<(), AudioError>>;

pub(crate) type Ready = oneshot::Sender<Result<StreamInfo, AudioError>>;

struct Dsp {
    processor: Box<dyn Processor>,
    fed: u64,
    produced: u64,
    /// Input index and source position where each part of the timeline began,
    /// those between two cuts. Empty until there is input after a jump.
    parts: VecDeque<(u64, u64)>,
}

impl Dsp {
    fn new(processor: Box<dyn Processor>) -> Self {
        Self {
            processor,
            fed: 0,
            produced: 0,
            parts: VecDeque::new(),
        }
    }

    fn source_of(&self, input_frame: u64) -> u64 {
        let part = self.parts.iter().rev().find(|part| part.0 <= input_frame);
        let (input, source) = part.or(self.parts.front()).copied().unwrap_or((0, 0));
        source + input_frame.saturating_sub(input)
    }

    /// The next input frame is `source` of the track.
    fn continue_at(&mut self, source: u64) {
        if self.parts.is_empty() {
            self.processor.begin(source);
        } else {
            let left_out = source.saturating_sub(self.source_of(self.fed));
            if left_out == 0 {
                return;
            }
            self.processor.skipped(left_out);
            // What is heard by now needs no older part.
            let heard = self.processor.source_frame(self.produced);
            while self.parts.get(1).is_some_and(|part| part.0 <= heard) {
                self.parts.pop_front();
            }
        }
        self.parts.push_back((self.fed, source));
    }

    /// Drains the processor into `out`.
    fn flush(&mut self, out: &mut Vec<f32>) {
        out.clear();
        self.processor.flush(out);
        self.produced += out.len() as u64 / 2;
    }
}

/// Encodes 20 ms at a time with what songbird's mixer would have applied to
/// the same audio.
struct PacketEncoder {
    encoder: opus2::Encoder,
    clip: opus2::SoftClip,
    /// What the library chose for itself.
    usual: i32,
    effort: Effort,
    /// The track has had something in reserve since it started or was sought.
    had_reserve: bool,
}

/// How much the encoder does for a packet. The bitrate is always the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effort {
    Usual,
    /// Without analysing the music first: a third cheaper. Recordings encoded
    /// both ways differed by 0.4 dB of noise, but a pure tone by 10 dB, so this
    /// is only for a machine that would otherwise leave out music.
    Thrifty,
    /// All the encoder can do without, for less than half the usual cost.
    /// Recordings lose another 0.3 dB. Better than silence, and only used
    /// instead of it.
    Least,
}

impl Effort {
    fn complexity(self, usual: i32) -> i32 {
        match self {
            Self::Usual => usual,
            Self::Thrifty => usual.min(6),
            Self::Least => 0,
        }
    }

    /// For the next packet of a track that has `queued` of `capacity` left. On
    /// a machine that cannot keep up, all tracks stay near the first limit, so
    /// it leaves enough to outlast a moment in which nothing gets done. Below
    /// the second, that was not enough. Each effort lasts until there is a
    /// reserve again, so that it does not change at every packet.
    fn next(self, crowded: bool, had_reserve: bool, queued: u64, capacity: u64) -> Self {
        let below = |quarters| queued < capacity / 4 * quarters;
        if !crowded {
            Self::Usual
        } else if had_reserve && below(if self == Self::Least { 2 } else { 1 }) {
            Self::Least
        } else if below(if self == Self::Usual { 2 } else { 3 }) {
            Self::Thrifty
        } else {
            Self::Usual
        }
    }
}

impl PacketEncoder {
    fn new(bitrate: u32) -> Result<Self, AudioError> {
        let failed = |e: opus2::Error| AudioError::Internal(e.to_string());
        let stereo = opus2::Channels::Stereo;
        let mut encoder =
            opus2::Encoder::new(OUTPUT_RATE, stereo, opus2::Application::Audio).map_err(failed)?;
        let bitrate = opus2::Bitrate::Bits(i32::try_from(bitrate).unwrap_or(i32::MAX));
        encoder.set_bitrate(bitrate).map_err(failed)?;
        Ok(Self {
            usual: encoder.get_complexity().map_err(failed)?,
            encoder,
            clip: opus2::SoftClip::new(stereo),
            effort: Effort::Usual,
            had_reserve: false,
        })
    }

    fn set_effort(&mut self, effort: Effort) -> Result<(), AudioError> {
        if effort == self.effort {
            return Ok(());
        }
        self.encoder
            .set_complexity(effort.complexity(self.usual))
            .map_err(|e| AudioError::Internal(e.to_string()))?;
        self.effort = effort;
        Ok(())
    }

    /// What comes next follows something that others have encoded.
    fn start_over(&mut self) -> Result<(), AudioError> {
        self.encoder
            .reset_state()
            .map_err(|e| AudioError::Internal(e.to_string()))
    }

    /// Appends the packet to `out` behind its length, as in a DCA stream.
    fn encode(&mut self, samples: &mut [f32], out: &mut Vec<u8>) -> Result<(), AudioError> {
        self.clip.apply(samples);
        let mut packet = [0; MAX_PACKET];
        let length = self
            .encoder
            .encode_float(samples, &mut packet)
            .map_err(|e| AudioError::Internal(e.to_string()))?;
        out.extend_from_slice(&(length as i16).to_le_bytes());
        out.extend_from_slice(&packet[..length]);
        Ok(())
    }
}

/// The largest Opus packet of one frame.
const MAX_PACKET: usize = 1275;

/// Room for the audio of one packet on its way through a worker. A thread lends it
/// to whichever worker it runs, which has less than a chunk to keep when it rests.
#[derive(Default)]
struct Bench {
    decoded: Vec<f32>,
    resampled: Vec<f32>,
    processed: Vec<f32>,
    pending: Vec<f32>,
}

/// Samples a thread keeps room for in each part of its bench, more than a packet
/// of nearly any file has.
const BENCH_KEPT: usize = 32 * 1024;

thread_local! {
    static BENCH: RefCell<Bench> = RefCell::default();
}

impl Bench {
    fn lend(worker: &mut Worker) {
        let mut bench = BENCH.take();
        bench.pending.clear();
        bench.pending.append(&mut worker.pending);
        worker.pending = std::mem::take(&mut bench.pending);
        worker.bench = bench;
    }

    fn take_back(worker: &mut Worker) {
        let mut bench = std::mem::take(&mut worker.bench);
        let rest = worker.pending.as_slice().to_vec();
        bench.pending = std::mem::replace(&mut worker.pending, rest);
        for part in [
            &mut bench.decoded,
            &mut bench.resampled,
            &mut bench.processed,
            &mut bench.pending,
        ] {
            if part.capacity() > BENCH_KEPT {
                *part = Vec::new();
            }
        }
        BENCH.set(bench);
    }
}

pub(crate) struct Worker {
    shared: Arc<Shared>,
    spec: SourceSpec,
    mode: Mode,
    capacity: u64,
    /// The capacity where audio is decoded.
    decoded_capacity: u64,
    passthrough_capacity: u64,
    media: Option<Media>,
    base48: i64,
    jumpable: bool,
    live: bool,
    peeked: VecDeque<Packet>,
    /// Source position of the first frame produced since the last jump.
    anchor: Option<i64>,
    produced: u64,
    /// Frames decoded since then, at the rate of the source.
    taken: u64,
    /// Packets that what is queued was made of, each with the source position
    /// at which it begins.
    used: VecDeque<(u64, Packet)>,
    /// Chunks still to be made that are not heard.
    lead: usize,
    /// What was made anew and is to replace the end of the queue.
    fresh: Option<Vec<Chunk>>,
    joint: Joint,
    skip_until: i64,
    cuts: Cuts,
    /// Where to go on, once a cut is reached.
    crossing: Option<u64>,
    /// Nothing from behind the last cut has arrived. It is asked for only when
    /// it is read, so the worker must not rest before.
    landing: bool,
    /// Where decoded audio fades in.
    fade_in_at: Option<u64>,
    resampler: Option<To48k>,
    dsp: Option<Dsp>,
    bench: Bench,
    pending: Vec<f32>,
    pending_start: u64,
    pending_end: u64,
    drained: bool,
    /// A seek waiting for its first audio before the old queue is replaced.
    swap: Option<(u64, Reply)>,
    /// Bitrate to encode transcoded audio at, if it is to be.
    encode: Option<u32>,
    encoder: Option<PacketEncoder>,
    /// Size of the last packet, and bytes of packets since read number `read`.
    last_packet: u64,
    unpacked: u64,
    read: u64,
}

/// Cap on what a packet is taken to need, well under any read-ahead budget.
const MAX_NEED: u64 = 16 * 1024;

impl Worker {
    pub fn new(
        shared: Arc<Shared>,
        spec: SourceSpec,
        options: OpenOptions,
        capacity: u64,
        passthrough_capacity: u64,
    ) -> Self {
        let OpenOptions {
            start: _,
            live: _,
            mode,
            processor,
            encode,
            cuts,
        } = options;
        Self {
            shared,
            spec,
            mode: if processor.is_some() {
                Mode::Transcode
            } else {
                mode
            },
            capacity,
            decoded_capacity: capacity,
            passthrough_capacity,
            media: None,
            base48: 0,
            jumpable: false,
            live: false,
            peeked: VecDeque::new(),
            anchor: None,
            produced: 0,
            taken: 0,
            used: VecDeque::new(),
            lead: 0,
            fresh: None,
            joint: Joint { at: 0, step: 0 },
            skip_until: 0,
            cuts,
            crossing: None,
            landing: false,
            fade_in_at: None,
            resampler: None,
            dsp: processor.map(Dsp::new),
            bench: Bench::default(),
            pending: Vec::new(),
            pending_start: 0,
            pending_end: 0,
            drained: false,
            swap: None,
            encode,
            encoder: None,
            last_packet: 0,
            unpacked: 0,
            read: 0,
        }
    }

    /// A whole chunk is decoded. It takes less room when it is queued.
    fn has_chunk(&self) -> bool {
        self.pending.len() >= CHUNK_FRAMES * 2
    }

    /// Bytes the next packet can be expected to need, with room to spare.
    fn needs(&self) -> u64 {
        (self.last_packet * 2).clamp(1, MAX_NEED)
    }

    /// Whether the next packet would probably have to wait for the network.
    /// A guess: when it is wrong, the thread waits as it would have anyway.
    fn starved(&self) -> bool {
        if self.has_chunk() || self.drained || !self.peeked.is_empty() || self.media.is_none() {
            return false;
        }
        let supply = &self.shared.counters.supply;
        // What the demuxer has read and not used up comes first.
        let (read, size) = supply.last_read();
        let unpacked = if read == self.read { self.unpacked } else { 0 };
        size < unpacked + self.needs() && !supply.has(self.needs())
    }

    fn adopt(&mut self, opened: OpenedMedia) {
        self.base48 = to_frames(opened.base) as i64;
        self.jumpable = opened.jumpable;
        self.live = opened.live;
        self.media = Some(opened.media);
    }

    fn drop_unused(&mut self) {
        if let (Mode::Passthrough, Some(media)) = (self.mode, &mut self.media) {
            media.drop_decoder();
        }
    }

    fn start(&mut self, start: Duration) -> Result<StreamInfo, AudioError> {
        let opened = self.spec.open(start)?;
        let duration = opened.duration;
        self.adopt(opened);
        if self.mode == Mode::Passthrough && !self.passthrough_compatible()? {
            self.mode = Mode::Transcode;
        }
        if let (Mode::Transcode, Some(bitrate)) = (self.mode, self.encode) {
            self.encoder = Some(PacketEncoder::new(bitrate)?);
            self.mode = Mode::Encode;
        }
        self.drop_unused();
        self.cuts.from(to_frames(start));
        let media = self.media.as_ref().ok_or(AudioError::Stopped)?;
        let info = StreamInfo {
            mode: self.mode,
            codec: media.details.codec,
            channels: media.details.channels,
            duration,
            live: self.live,
            seekable: !self.live,
        };
        if !start.is_zero() && !self.live {
            self.go_to(to_frames(start))?;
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
            let samples = opus2::packet::get_nb_samples(&packet.data, OUTPUT_RATE);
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
        let Some(media) = &mut self.media else {
            return Err(AudioError::Stopped);
        };
        let mut packet = media.next_packet()?;
        while packet.is_none()
            && let Some(mut next) = self.spec.next_part()?
        {
            if self.mode == Mode::Passthrough {
                if next.details.codec != Codec::Opus {
                    let reason = "the stream changes its codec".into();
                    return Err(AudioError::Unsupported(reason));
                }
                next.drop_decoder();
            }
            *media = next;
            // Its decoder is not the one for what came before.
            self.used.clear();
            packet = media.next_packet()?;
        }
        if let Some(packet) = &packet {
            let (read, _) = self.shared.counters.supply.last_read();
            self.last_packet = packet.data.len() as u64;
            self.unpacked = match read == self.read {
                true => self.unpacked + self.last_packet,
                false => 0,
            };
            self.read = read;
        }
        Ok(packet)
    }

    /// Forgets everything derived from the old demuxer position.
    fn reset_timeline(&mut self) {
        self.peeked.clear();
        self.anchor = None;
        self.produced = 0;
        self.taken = 0;
        self.used.clear();
        self.resampler = None;
    }

    fn reopen(&mut self, at: Duration) -> Result<(), AudioError> {
        self.media = None;
        let opened = self.spec.open(at)?;
        self.adopt(opened);
        self.drop_unused();
        self.reset_timeline();
        Ok(())
    }

    fn seek(&mut self, target48: u64) -> Result<(), AudioError> {
        if self.live {
            return Err(AudioError::NotSeekable);
        }
        self.go_to(target48)?;
        // Whoever goes into a cut wants to hear it.
        self.cuts.from(target48 + 1);
        Ok(())
    }

    /// Source position of what is decoded next.
    fn decoded_to(&self) -> u64 {
        let decoded = self
            .anchor
            .map_or(0, |a| a.saturating_add_unsigned(self.produced));
        decoded.max(self.skip_until).max(0) as u64
    }

    /// How much is queued before the worker rests.
    fn wanted(&self) -> u64 {
        let near = self
            .cuts
            .next()
            .is_some_and(|cut| cut.start.saturating_sub(self.decoded_to()) <= CUT_NEAR);
        let near = near || self.crossing.is_some() || self.landing;
        self.capacity + if near { CUT_RESERVE } else { 0 }
    }

    /// Goes on at the end of a cut, as if nothing had been there.
    fn cross(&mut self, target48: u64) -> Result<(), AudioError> {
        self.resampler = None;
        if target48 == Cuts::END {
            return self.drain();
        }
        self.move_source(target48)?;
        self.landing = true;
        self.fade_in_at = Some(target48);
        Ok(())
    }

    fn go_to(&mut self, target48: u64) -> Result<(), AudioError> {
        self.move_source(target48)?;
        self.fresh = None;
        self.end_lead();
        self.crossing = None;
        self.landing = false;
        self.fade_in_at = None;
        self.pending.clear();
        self.pending_start = target48;
        self.pending_end = target48;
        if let Some(dsp) = &mut self.dsp {
            dsp.flush(&mut self.bench.processed);
            dsp.parts.clear();
        }
        Ok(())
    }

    fn move_source(&mut self, target48: u64) -> Result<(), AudioError> {
        let from = to_duration(target48).saturating_sub(PREROLL);
        let decoded_to = self
            .anchor
            .map_or(0, |a| a.saturating_add_unsigned(self.produced));
        if self.spec.is_hls() {
            self.reopen(from)?;
        } else if self.jumpable {
            let jumped = self.media.as_mut().is_some_and(|media| {
                // Landing past the target itself, not past the pre-rolled
                // request, means the demuxer could not go back.
                media
                    .seek(from)
                    .is_ok_and(|landed| landed <= target48 as i64)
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
        Ok(())
    }

    fn set_processor(&mut self, processor: Option<Box<dyn Processor>>) {
        if let Some(mut old) = self.dsp.take() {
            old.flush(&mut self.bench.processed);
            self.pending.extend_from_slice(&self.bench.processed);
            if !old.parts.is_empty() {
                self.pending_end = self.pending_end.max(old.source_of(old.fed));
            }
        }
        self.dsp = processor.map(Dsp::new);
    }

    /// Sends `resampled[from..]`, which starts at source position `start`, on.
    fn feed(&mut self, from: usize, start: u64) {
        let block = &self.bench.resampled[from * 2..];
        let end = start + block.len() as u64 / 2;
        let Some(dsp) = &mut self.dsp else {
            if self.pending.is_empty() {
                self.pending_start = start;
            }
            self.pending.extend_from_slice(block);
            self.pending_end = end;
            return;
        };
        dsp.continue_at(start);
        self.bench.processed.clear();
        dsp.processor.process(block, &mut self.bench.processed);
        dsp.fed += block.len() as u64 / 2;
        dsp.produced += self.bench.processed.len() as u64 / 2;
        self.pending.extend_from_slice(&self.bench.processed);
        let position = dsp.source_of(dsp.processor.source_frame(dsp.produced));
        self.pending_end = position.min(end).max(self.pending_end);
    }

    fn emit_resampled(&mut self) {
        let frames = self.bench.resampled.len() / 2;
        // What follows the start of a cut is not heard.
        let (Some(anchor), None) = (self.anchor, self.crossing) else {
            return;
        };
        let start = anchor.saturating_add_unsigned(self.produced);
        self.produced += frames as u64;
        let skip = self
            .skip_until
            .saturating_sub(start)
            .clamp(0, frames as i64);
        if (skip as usize) >= frames {
            return;
        }
        let first = (start + skip).max(0) as u64;
        let mut left = frames - skip as usize;
        if let Some(cut) = self.cuts.reached(first + left as u64) {
            self.crossing = Some(cut.end);
            left = cut.start.saturating_sub(first) as usize;
            self.bench.resampled.truncate((skip as usize + left) * 2);
        }
        let ends = self.crossing.map(|_| first + left as u64);
        let ends = ends.or(self.cuts.next().map(|cut| cut.start));
        self.fade(skip as usize, first, ends);
        if left > 0 {
            self.landing = false;
            self.feed(skip as usize, first);
        }
    }

    /// Fades `resampled[from..]`, which starts at source position `start`, at
    /// the edges of cuts.
    fn fade(&mut self, from: usize, start: u64, ends: Option<u64>) {
        let frames = self.bench.resampled[from * 2..].as_chunks_mut::<2>().0;
        let end = start + frames.len() as u64;
        let fades_in = self.fade_in_at.is_some_and(|at| start < at + CUT_FADE);
        if !fades_in && ends.is_none_or(|at| at > end + CUT_FADE) {
            self.fade_in_at = None;
            return;
        }
        for (frame, position) in frames.iter_mut().zip(start..) {
            let since = self
                .fade_in_at
                .map_or(CUT_FADE, |at| position.saturating_sub(at));
            let until = ends.map_or(CUT_FADE, |at| at.saturating_sub(position));
            let gain = since.min(until).min(CUT_FADE) as f32 / CUT_FADE as f32;
            for sample in frame {
                *sample *= gain;
            }
        }
    }

    fn consume(&mut self, packet: Packet) -> Result<(), AudioError> {
        let Some(media) = &mut self.media else {
            return Err(AudioError::Stopped);
        };
        let timestamp = media.timestamp48(&packet);
        let rate = match media.decode(&packet, &mut self.bench.decoded)? {
            Some(rate) => rate,
            // Conceal a damaged packet with silence to keep the timeline.
            None => {
                let Some(resampler) = &self.resampler else {
                    return Ok(());
                };
                let rate = resampler.rate();
                let frames = media.duration48(&packet).min(u64::from(OUTPUT_RATE))
                    * u64::from(rate)
                    / u64::from(OUTPUT_RATE);
                self.bench.decoded.resize(frames as usize * 2, 0.0);
                rate
            }
        };
        if self.bench.decoded.is_empty() {
            return Ok(());
        }
        self.bench.resampled.clear();
        if self.resampler.as_ref().is_none_or(|r| r.rate() != rate) {
            if let Some(mut old) = self.resampler.take() {
                old.finish(&mut self.bench.resampled);
                self.emit_resampled();
                self.bench.resampled.clear();
                self.anchor = self
                    .anchor
                    .map(|a| a.saturating_add_unsigned(self.produced));
                self.produced = 0;
                self.taken = 0;
                self.used.clear();
            }
            self.resampler = Some(To48k::new(rate)?);
        }
        let anchor = *self.anchor.get_or_insert(self.base48 + timestamp);
        let start = anchor
            .saturating_add_unsigned(self.taken * u64::from(OUTPUT_RATE) / u64::from(rate.max(1)));
        self.taken += self.bench.decoded.len() as u64 / 2;
        if let Some(resampler) = &mut self.resampler {
            resampler.push(&self.bench.decoded, &mut self.bench.resampled);
        }
        self.emit_resampled();
        if start >= 0 {
            self.remember(start as u64, packet);
        }
        Ok(())
    }

    /// Keeps `packet` for as long as what it holds is not heard.
    fn remember(&mut self, start: u64, packet: Packet) {
        let heard = self.shared.position48.load(Ordering::Relaxed);
        let needed = heard.saturating_sub(MOST_LEAD + to_frames(PREROLL));
        while self.used.get(1).is_some_and(|(start, _)| *start <= needed) {
            self.used.pop_front();
        }
        self.used.push_back((start, packet));
    }

    /// Goes back to the next moment, to make what is queued behind it anew from
    /// the packets it was made of. The queue stays until that is done. False, with
    /// nothing changed, when those packets are not there any more.
    fn go_back(&mut self) -> Result<bool, AudioError> {
        self.replace_queued(true);
        if self.swap.is_some() || self.drained || self.media.is_none() {
            return Ok(false);
        }
        let (from, joint) = {
            let state = self.shared.lock();
            if self.mode == Mode::Passthrough {
                let Some(used) = passed_on(&state) else {
                    return Ok(false);
                };
                self.used = used;
            }
            let oldest = self.used.front().map(|(start, _)| *start);
            let farthest = FARTHEST.min(state.queue.len().saturating_sub(1));
            let mut places = (0..=farthest).filter_map(|kept| lead_to(&state, kept));
            let reaches = |at: u64| oldest.is_some_and(|oldest| oldest <= at);
            let place = places
                .clone()
                .find(|(from, _)| reaches(from.saturating_sub(to_frames(PREROLL))))
                .or_else(|| places.rfind(|(from, _)| reaches(*from)));
            let Some(place) = place else {
                return Ok(false);
            };
            place
        };
        let begin = from.saturating_sub(to_frames(PREROLL));
        let mut again = std::mem::take(&mut self.used);
        while again.get(1).is_some_and(|(start, _)| *start <= begin) {
            again.pop_front();
        }
        let first = again.front().map(|(start, _)| *start as i64);
        let ahead = std::mem::take(&mut self.peeked);
        self.reset_timeline();
        self.anchor = first;
        self.peeked = again.into_iter().map(|(_, packet)| packet).collect();
        self.peeked.extend(ahead);
        if let Some(media) = &mut self.media {
            media.restore_decoder()?;
            media.reset_decoder()?;
        }
        self.skip_until = from as i64;
        self.crossing = None;
        self.landing = false;
        self.fade_in_at = None;
        self.pending.clear();
        self.pending_start = from;
        self.pending_end = from;
        if let Some(dsp) = &mut self.dsp {
            dsp.flush(&mut self.bench.processed);
            dsp.parts.clear();
        }
        self.cuts.from(joint.at);
        self.joint = joint;
        self.lead = LEAD_CHUNKS;
        if let Some(encoder) = &mut self.encoder {
            encoder.start_over()?;
        }
        Ok(true)
    }

    /// Everything up to the joint is made anew. What follows it is to be heard,
    /// unless the reader has got there meanwhile: the joint is moved to where it
    /// is then, by the returned number of chunks. The queue stays as it was until
    /// something is there to replace it, so a slow machine only makes the change
    /// heard later.
    fn move_joint(&mut self) -> usize {
        let state = self.shared.lock();
        let more = self.joint.chunks_to(state.taken48);
        if more > 0 && state.queue.len() > 1 {
            self.joint.at = state.taken48;
            return more;
        }
        self.fresh = Some(Vec::new());
        0
    }

    /// Puts what was made anew in the place of what is queued. Not before there
    /// is enough of it, unless `now`.
    fn replace_queued(&mut self, now: bool) {
        let Some(made) = &self.fresh else {
            return;
        };
        let mut state = self.shared.lock();
        // The reader may have come further than was thought.
        let missed = self.joint.chunks_to(state.taken48);
        let left = usize::try_from(state.queued_frames).unwrap_or(usize::MAX) / CHUNK_FRAMES;
        let wanted = missed + left.clamp(1, RESERVE_CHUNKS);
        if !now && !state.closed && made.len() < wanted {
            return;
        }
        let made = self.fresh.take().unwrap_or_default();
        if state.closed {
            return;
        }
        let from = first_behind(&state.queue, self.joint.at);
        for item in state.queue.split_off(from) {
            if let Item::Audio(chunk) = item {
                state.queued_frames -= u64::from(chunk.frames);
                state.recycle(chunk.data);
            }
        }
        for (index, chunk) in made.into_iter().enumerate() {
            if index >= missed {
                state.queued_frames += u64::from(chunk.frames);
                state.queue.push_back(Item::Audio(chunk));
            } else {
                state.recycle(chunk.data);
            }
        }
    }

    /// Something is being made anew: there is work to do however much is queued.
    fn remakes(&self) -> bool {
        self.lead > 0 || self.fresh.is_some()
    }

    /// What is made from here on is heard.
    fn end_lead(&mut self) {
        if std::mem::take(&mut self.lead) > 0 {
            self.release();
        }
    }

    fn release(&mut self) {
        if let Some(dsp) = &mut self.dsp {
            dsp.processor.release();
        }
    }

    fn renew(&mut self) -> Result<(), AudioError> {
        // Two in a row: the first is not even heard yet.
        if self.lead == 0 && !self.go_back()? {
            self.release();
        }
        Ok(())
    }

    fn convert(&mut self, processor: Box<dyn Processor>, bitrate: u32) -> Result<(), AudioError> {
        if self.mode != Mode::Passthrough {
            return Err(AudioError::NeedsRestart);
        }
        let encoder = PacketEncoder::new(bitrate)?;
        if !self.go_back()? {
            return Err(AudioError::NeedsRestart);
        }
        self.encoder = Some(encoder);
        if let Some(encoder) = &mut self.encoder {
            encoder.start_over()?;
        }
        self.dsp = Some(Dsp::new(processor));
        self.mode = Mode::Encode;
        self.encode = Some(bitrate);
        self.capacity = self.decoded_capacity;
        self.shared.converted.store(true, Ordering::Relaxed);
        self.shared.lock().past.clear();
        Ok(())
    }

    fn drain(&mut self) -> Result<(), AudioError> {
        self.bench.resampled.clear();
        if let Some(mut resampler) = self.resampler.take() {
            resampler.finish(&mut self.bench.resampled);
            self.emit_resampled();
        }
        if let Some(dsp) = &mut self.dsp {
            dsp.flush(&mut self.bench.processed);
            self.pending.extend_from_slice(&self.bench.processed);
            if !dsp.parts.is_empty() {
                self.pending_end = self.pending_end.max(dsp.source_of(dsp.fed));
            }
        }
        self.drained = true;
        Ok(())
    }

    fn buffer(&self) -> Vec<u8> {
        self.shared.lock().free.pop().unwrap_or_default()
    }

    fn push(&mut self, mut item: Item) {
        let swap = self.swap.take();
        if swap.is_none() {
            match (&mut self.fresh, item) {
                (Some(fresh), Item::Audio(chunk)) => {
                    fresh.push(chunk);
                    return self.replace_queued(false);
                }
                (_, other) => item = other,
            }
            self.replace_queued(true);
        }
        let mut state = self.shared.lock();
        if state.closed {
            return;
        }
        if let Some((target48, reply)) = swap {
            if let Some(encoder) = &mut self.encoder {
                encoder.had_reserve = false;
            }
            while let Some(old) = state.queue.pop_front() {
                if let Item::Audio(chunk) = old {
                    state.recycle(chunk.data);
                }
            }
            state.queued_frames = 0;
            state.past.clear();
            state.taken48 = target48;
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

    fn push_pcm(&mut self) -> Result<(), AudioError> {
        let samples = CHUNK_FRAMES * 2;
        let frames = (self.pending.len() / 2) as u64;
        let span = self.pending_end.saturating_sub(self.pending_start);
        let end48 = if frames <= CHUNK_FRAMES as u64 {
            self.pending_end
        } else {
            self.pending_start + span * CHUNK_FRAMES as u64 / frames
        };
        self.pending.resize(self.pending.len().max(samples), 0.0);
        for sample in &mut self.pending[..samples] {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        let mut data = self.buffer();
        match &mut self.encoder {
            Some(encoder) => encoder.encode(&mut self.pending[..samples], &mut data)?,
            None => {
                data.reserve(PCM_CHUNK_BYTES);
                for &sample in &self.pending[..samples] {
                    data.extend_from_slice(&sample.to_le_bytes());
                }
            }
        }
        self.pending.drain(..samples);
        self.pending_start = end48;
        if self.lead > 0 {
            self.shared.lock().recycle(data);
            self.lead -= 1;
            if self.lead == 0 {
                self.lead = self.move_joint();
            }
            if self.lead == 0 {
                self.release();
            }
            return Ok(());
        }
        self.push(Item::Audio(Chunk {
            data,
            end48,
            frames: CHUNK_FRAMES as u32,
        }));
        Ok(())
    }

    /// Encodes with less effort while there is no time for more.
    fn spare_effort(&mut self, queued: u64, pool: &Pool) -> Result<(), AudioError> {
        let Some(encoder) = &mut self.encoder else {
            return Ok(());
        };
        encoder.had_reserve |= queued >= self.capacity / 2;
        let next = |crowded| {
            let had = encoder.had_reserve;
            encoder.effort.next(crowded, had, queued, self.capacity)
        };
        // Asked of the pool, which all workers share, only when it matters.
        let effort = match next(true) {
            Effort::Usual => Effort::Usual,
            _ => next(pool.is_crowded()),
        };
        encoder.set_effort(effort)
    }

    /// Does a bounded step of work. `Ok(None)` once the source is exhausted,
    /// `Some(true)` when a chunk was queued.
    fn produce_pcm(&mut self) -> Result<Option<bool>, AudioError> {
        if self.has_chunk() || (self.drained && !self.pending.is_empty()) {
            self.push_pcm()?;
            return Ok(Some(true));
        }
        if let Some(target48) = self.crossing.take() {
            self.cross(target48)?;
            return Ok(Some(false));
        }
        if self.drained {
            return Ok(None);
        }
        match self.next_packet()? {
            Some(packet) => self.consume(packet)?,
            None => self.drain()?,
        }
        Ok(Some(false))
    }

    fn produce_opus(&mut self) -> Result<Option<bool>, AudioError> {
        let Some(packet) = self.next_packet()? else {
            return Ok(None);
        };
        let Ok(samples) = opus2::packet::get_nb_samples(&packet.data, OUTPUT_RATE) else {
            return Ok(Some(false));
        };
        let Ok(length) = i16::try_from(packet.data.len()) else {
            return Ok(Some(false));
        };
        let Some(media) = &self.media else {
            return Err(AudioError::Stopped);
        };
        let timestamp = media.timestamp48(&packet);
        let anchor = *self.anchor.get_or_insert(self.base48 + timestamp);
        let start = anchor.saturating_add_unsigned(self.produced);
        self.produced += samples as u64;
        let end = start.saturating_add_unsigned(samples as u64);
        if end <= self.skip_until {
            return Ok(Some(false));
        }
        // Whole packets only: one that is mostly before the cut is still heard.
        if let Some(cut) = self.cuts.reached(start.max(0) as u64 + samples as u64 / 2) {
            if cut.end == Cuts::END {
                return Ok(None);
            }
            self.move_source(cut.end)?;
            self.landing = true;
            return Ok(Some(false));
        }
        self.landing = false;
        let mut data = self.buffer();
        data.extend_from_slice(&length.to_le_bytes());
        data.extend_from_slice(&packet.data);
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
            Command::Renew => {
                if let Err(error) = self.renew() {
                    *failure = Some(error.clone());
                    self.push(Item::Failed(error));
                    *done = true;
                }
            }
            Command::Convert {
                processor,
                bitrate,
                reply,
            } => {
                // Whoever asked opens the source anew after an error.
                let _ = reply.send(self.convert(processor, bitrate));
            }
            Command::Cuts(cuts) => {
                self.cuts = cuts;
                self.cuts.from(self.decoded_to());
            }
            Command::Seek { target48, reply } => {
                if let Some(error) = failure {
                    let _ = reply.send(Err(error.clone()));
                    self.shared.lock().seeking = false;
                    return;
                }
                if let Some((_, superseded)) = self.swap.take() {
                    let _ = superseded.send(Err(AudioError::Superseded));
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
}

/// Index of the first chunk that goes on behind `at`.
fn first_behind(queue: &VecDeque<Item>, at: u64) -> usize {
    let behind = |item: &Item| match item {
        Item::Audio(chunk) => chunk.end48 > at,
        _ => true,
    };
    queue.iter().position(behind).unwrap_or(queue.len())
}

/// Where to begin so that what follows the first `kept` chunks can be made anew,
/// and the joint. What lies between the two is not heard.
fn lead_to(state: &State, kept: usize) -> Option<(u64, Joint)> {
    let queue = &state.queue;
    let end = |item: Option<&Item>| match item {
        Some(Item::Audio(chunk)) => Some(chunk.end48),
        _ => None,
    };
    let at = match kept.checked_sub(1) {
        Some(last) => end(queue.get(last))?,
        None => state.taken48,
    };
    // Of the track, which may be heard faster or slower.
    let step = end(queue.get(kept))?.checked_sub(at)?;
    // More of them say it more exactly, unless something is left out.
    let n = (queue.len() - kept) as u64;
    let all = end(queue.back()).and_then(|last| last.checked_sub(at));
    let lead = match all.filter(|all| all.abs_diff(step * n) <= n) {
        Some(all) => (all * LEAD_CHUNKS as u64 + n / 2) / n,
        None => step * LEAD_CHUNKS as u64,
    };
    (step > 0 && lead <= MOST_LEAD).then(|| (at.saturating_sub(lead), Joint { at, step }))
}

/// The packets that were passed on, those a reader took last and those queued,
/// each with the source position at which it begins.
fn passed_on(state: &State) -> Option<VecDeque<(u64, Packet)>> {
    let frames = CHUNK_FRAMES as u64;
    let mut used = VecDeque::with_capacity(state.past.len() + state.queue.len());
    let mut add = |chunk: &Chunk| {
        let start = chunk.end48.checked_sub(frames)?;
        let follows = used
            .back()
            .is_none_or(|(last, _): &(u64, Packet)| last + frames == start);
        if !follows {
            used.clear();
        }
        let data = chunk.data.get(2..).unwrap_or_default();
        used.push_back((start, Packet::new(0, Timestamp::ZERO, frames.into(), data)));
        Some(follows)
    };
    for chunk in &state.past {
        add(chunk)?;
    }
    for (index, item) in state.queue.iter().enumerate() {
        let Item::Audio(chunk) = item else {
            return None;
        };
        // Something is left out in what is still to be heard.
        if !add(chunk)? && index > 0 {
            return None;
        }
    }
    Some(used)
}

/// Reports the end of a worker and returns what it was admitted with.
pub(crate) struct Guard {
    shared: Arc<Shared>,
    held: Option<(Active, Box<dyn Send>)>,
}

impl Guard {
    pub fn new(shared: Arc<Shared>, active: Active, permit: impl Send + 'static) -> Self {
        Self {
            shared,
            held: Some((active, Box::new(permit))),
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // Dropping pending seek replies reports `Stopped`.
        let commands = {
            let mut state = self.shared.lock();
            state.ended = true;
            std::mem::take(&mut state.commands)
        };
        drop(commands);
        drop(self.held.take());
        self.shared.exited.send_replace(true);
    }
}

/// What a worker does next when it stops decoding.
enum Pause {
    /// Enough is queued, or the network has nothing: wait for the reader, the
    /// transfer or a command.
    Waiting,
    /// Others have waited long enough for a thread.
    Turn,
    Over,
}

/// How long a worker decodes while others wait for a thread. One that fills its
/// buffer of seconds would otherwise hold up tracks that are to start.
const TURN: Duration = Duration::from_millis(5);

/// A worker with its progress. It moves between the threads of the pool, one
/// piece of work at a time, and waits in its `Shared` without any.
pub(crate) struct Run {
    worker: Worker,
    /// Where to start, until it has.
    start: Option<Duration>,
    ready: Option<Ready>,
    info: Option<StreamInfo>,
    failure: Option<AudioError>,
    done: bool,
    queued_any: bool,
    /// Opened at its beginning, where there must be something to hear.
    from_start: bool,
    pool: Arc<Pool>,
    /// Last, so that the transport is gone when the end is reported.
    _guard: Guard,
}

impl Job for Run {
    fn resume(mut self: Box<Self>) {
        loop {
            Bench::lend(&mut self.worker);
            let pause = catch_unwind(AssertUnwindSafe(|| self.advance()));
            Bench::take_back(&mut self.worker);
            match pause {
                Ok(Pause::Waiting) => match self.park() {
                    Some(run) => self = run,
                    None => return,
                },
                Ok(Pause::Turn) => return self.submit(),
                Ok(Pause::Over) => return,
                Err(_) => return self.fail("decoder panicked".into()),
            }
        }
    }

    fn opens(&self) -> bool {
        self.start.is_some()
    }

    fn refuse(self: Box<Self>, error: &std::io::Error) {
        self.fail(format!("cannot start decode thread: {error}"));
    }
}

impl Run {
    pub fn new(
        worker: Worker,
        start: Duration,
        ready: Ready,
        pool: Arc<Pool>,
        guard: Guard,
    ) -> Box<Self> {
        Box::new(Self {
            worker,
            start: Some(start),
            ready: Some(ready),
            info: None,
            failure: None,
            done: false,
            queued_any: false,
            from_start: start.is_zero(),
            pool,
            _guard: guard,
        })
    }

    /// Hands the worker to a thread.
    pub fn submit(self: Box<Self>) {
        let pool = self.pool.clone();
        let reserve = {
            let state = self.worker.shared.lock();
            // After a seek nothing of what is queued will be heard.
            let worker = &self.worker;
            match worker.swap.is_some() || worker.remakes() || !state.commands.is_empty() {
                true => Duration::ZERO,
                false => to_duration(state.queued_frames),
            }
        };
        pool.submit(self, reserve);
    }

    /// Ends the pipeline: buffered audio plays out, then the error is reported.
    fn fail(mut self: Box<Self>, reason: String) {
        let error = AudioError::Internal(reason);
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(Err(error.clone()));
        }
        let mut state = self.worker.shared.lock();
        state.queue.push_back(Item::Failed(error));
        drop(state);
        self.worker
            .shared
            .decode_done
            .store(true, Ordering::Relaxed);
    }

    /// Waits in `Shared`, unless something changed since `advance` looked.
    fn park(self: Box<Self>) -> Option<Box<Self>> {
        let shared = self.worker.shared.clone();
        let mut state = shared.lock();
        let capacity = self.worker.wanted();
        // Looked at with the state locked: what arrives from here on finds the
        // worker parked.
        let starved = !self.done && self.ready.is_none() && self.worker.starved();
        // A seek or a change replaces what is queued, however much that is.
        let replaces = self.worker.swap.is_some() || self.worker.remakes();
        let full = !replaces && state.queued_frames >= capacity;
        let idle = !state.closed
            && !state.consumed_end
            && !shared.cancel.is_cancelled()
            && state.commands.is_empty()
            && (self.done || full || starved);
        if !idle {
            return Some(self);
        }
        // Not at every chunk taken: a thread then works once for many of them,
        // and three quarters of the buffer are still there when it starts. Of
        // packets that are only passed on, half is enough: to queue a second of
        // them takes a fraction of a millisecond, less than to wake a thread.
        // A starved one goes on as soon as there is something to read.
        let refill_below = match full {
            _ if self.done => None,
            true if self.worker.mode == Mode::Passthrough => Some(capacity / 2),
            true => Some(capacity - capacity / 4),
            false => Some(u64::MAX),
        };
        let needs = if starved { self.worker.needs() } else { 0 };
        state.parked = Some(Parked {
            run: self,
            refill_below,
            needs,
        });
        None
    }

    fn advance(&mut self) -> Pause {
        let worker = &mut self.worker;
        if let Some(start) = self.start.take() {
            match worker.start(start) {
                Ok(info) => self.info = Some(info),
                Err(e) => {
                    if let Some(ready) = self.ready.take() {
                        let _ = ready.send(Err(e));
                    }
                    return Pause::Over;
                }
            }
            let passes = worker.mode == Mode::Passthrough;
            if passes {
                worker.capacity = worker.passthrough_capacity;
            }
            self.pool.opened(passes);
        }
        let mut since = Instant::now();
        loop {
            if since.elapsed() >= TURN {
                if self.pool.is_crowded() {
                    return Pause::Turn;
                }
                since = Instant::now();
            }
            let (command, queued) = {
                let mut state = worker.shared.lock();
                if state.closed || state.consumed_end || worker.shared.cancel.is_cancelled() {
                    return Pause::Over;
                }
                let command = state.commands.pop_front();
                let replaces = worker.swap.is_some() || worker.remakes();
                let wanted =
                    replaces || worker.has_chunk() || state.queued_frames < worker.wanted();
                if command.is_none() && (self.done || !wanted) {
                    return Pause::Waiting;
                }
                (command, state.queued_frames)
            };
            if let Some(command) = command {
                worker.handle(command, &mut self.failure, &mut self.done);
                continue;
            }
            if self.ready.is_none() && worker.starved() {
                worker.replace_queued(true);
                return Pause::Waiting;
            }
            let produced = match worker.mode {
                Mode::Encode => worker
                    .spare_effort(queued, &self.pool)
                    .and_then(|()| worker.produce_pcm()),
                Mode::Transcode => worker.produce_pcm(),
                Mode::Passthrough => worker.produce_opus(),
            };
            match produced {
                Ok(Some(true)) => self.queued_any = true,
                Ok(Some(false)) => continue,
                Ok(None) if self.from_start && !self.queued_any && self.ready.is_some() => {
                    if let Some(ready) = self.ready.take() {
                        let reason = "the source has no audio".into();
                        let _ = ready.send(Err(AudioError::Decode(reason)));
                    }
                    return Pause::Over;
                }
                Ok(None) => {
                    worker.push(Item::End);
                    self.done = true;
                }
                Err(AudioError::Stopped) => return Pause::Over,
                Err(e) => {
                    // Release the transport; buffered audio still plays out.
                    worker.media = None;
                    if !self.queued_any
                        && let Some(ready) = self.ready.take()
                    {
                        let _ = ready.send(Err(e));
                        return Pause::Over;
                    }
                    self.failure = Some(e.clone());
                    worker.push(Item::Failed(e));
                    self.done = true;
                }
            }
            if self.ready.is_some() {
                let queued = worker.shared.lock().queued_frames;
                if (self.done || queued >= PREBUFFER_FRAMES.min(worker.capacity))
                    && let (Some(ready), Some(info)) = (self.ready.take(), self.info.take())
                    && ready.send(Ok(info)).is_err()
                {
                    return Pause::Over;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::pipeline::PipelineHandle;

    /// Presses a button in the moment the worker lets go of everything.
    struct Late {
        handle: PipelineHandle,
        answer: std::sync::mpsc::Sender<tokio::task::JoinHandle<Result<(), AudioError>>>,
    }

    impl Drop for Late {
        fn drop(&mut self) {
            let handle = self.handle.clone();
            let (asked, seen) = std::sync::mpsc::channel();
            let task = tokio::spawn(async move {
                let mut seek = std::pin::pin!(handle.seek(Duration::from_secs(1)));
                let first = std::future::poll_fn(|cx| {
                    let first = seek.as_mut().poll(cx);
                    let _ = asked.send(());
                    std::task::Poll::Ready(first)
                });
                match first.await {
                    std::task::Poll::Ready(result) => result,
                    std::task::Poll::Pending => seek.await,
                }
            });
            seen.recv().unwrap();
            self.answer.send(task).unwrap();
        }
    }

    #[test]
    fn only_a_track_that_runs_out_on_a_busy_machine_is_encoded_with_less_effort() {
        use Effort::{Least, Thrifty, Usual};
        const FULL: u64 = 5 * OUTPUT_RATE as u64;
        const QUARTER: u64 = FULL / 4;
        // A machine with time to spare fills the queue as usual.
        for effort in [Usual, Thrifty, Least] {
            assert_eq!(effort.next(false, true, 0, FULL), Usual);
        }
        let next = |effort: Effort, queued| effort.next(true, true, queued, FULL);
        assert_eq!(next(Usual, 2 * QUARTER), Usual);
        assert_eq!(next(Usual, 2 * QUARTER - 1), Thrifty);
        assert_eq!(next(Thrifty, QUARTER), Thrifty);
        assert_eq!(next(Thrifty, QUARTER - 1), Least);
        // Until there is a reserve, not until the first packet of it.
        assert_eq!(next(Least, 2 * QUARTER - 1), Least);
        assert_eq!(next(Least, 2 * QUARTER), Thrifty);
        assert_eq!(next(Thrifty, 3 * QUARTER - 1), Thrifty);
        assert_eq!(next(Thrifty, 3 * QUARTER), Usual);
        // A track that has just started is no sign of a machine in need.
        assert_eq!(Usual.next(true, false, 0, FULL), Thrifty);
        assert_eq!(Thrifty.next(true, false, QUARTER - 1, FULL), Thrifty);
    }

    #[test]
    fn nothing_is_heard_of_a_change_of_effort() {
        let tone = |at: usize| {
            let t = at as f32 / OUTPUT_RATE as f32;
            0.3 * (t * 440.0 * std::f32::consts::TAU).sin()
        };
        let play = |effort: &dyn Fn(usize) -> Effort| {
            let mut encoder = PacketEncoder::new(128_000).unwrap();
            let usual = encoder.encoder.get_complexity().unwrap();
            let mut decoder = opus2::Decoder::new(OUTPUT_RATE, opus2::Channels::Stereo).unwrap();
            let mut heard = Vec::new();
            for packet in 0..100 {
                let effort = effort(packet);
                encoder.set_effort(effort).unwrap();
                let complexity = encoder.encoder.get_complexity().unwrap();
                assert_eq!(complexity, effort.complexity(usual));
                let first = packet * CHUNK_FRAMES;
                let mut samples: Vec<f32> = (first..first + CHUNK_FRAMES)
                    .flat_map(|at| [tone(at); 2])
                    .collect();
                let mut data = Vec::new();
                encoder.encode(&mut samples, &mut data).unwrap();
                let mut out = vec![0.0; CHUNK_FRAMES * 2];
                let frames = decoder.decode_float(&data[2..], &mut out, false).unwrap();
                assert_eq!(frames, CHUNK_FRAMES);
                heard.extend(out);
            }
            heard
        };
        // How far each packet is from the tone, after what the encoder holds
        // back and the first packets, in which it finds its level.
        let worst = |heard: Vec<f32>| {
            let held = 312;
            let off = (10 * CHUNK_FRAMES..99 * CHUNK_FRAMES)
                .map(|at| (heard[at * 2] - tone(at - held)).abs());
            off.fold(0.0, f32::max)
        };
        let steady = worst(play(&|_| Effort::Usual));
        assert!(steady < 0.02, "{steady}");
        for less in [Effort::Thrifty, Effort::Least] {
            let alone = worst(play(&|_| less));
            let changed = worst(play(&|packet| match packet / 10 % 2 {
                0 => Effort::Usual,
                _ => less,
            }));
            // The change itself adds nothing to what the lower effort costs.
            assert!(changed < alone * 1.2, "{less:?}: {changed} against {alone}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_seek_while_the_worker_ends_is_answered() {
        let (shared, _events) = Shared::new(CancellationToken::new(), Arc::default(), 0);
        let info = Arc::new(StreamInfo {
            mode: Mode::Transcode,
            codec: Codec::Mp3,
            channels: 2,
            duration: None,
            live: false,
            seekable: true,
        });
        let handle = PipelineHandle {
            shared: shared.clone(),
            info,
        };
        let (answer, answers) = std::sync::mpsc::channel();
        let late = Late {
            handle: handle.clone(),
            answer,
        };
        let active = Active::new(&Arc::<AtomicUsize>::default());
        drop(Guard::new(shared, active, late));
        let answered = tokio::time::timeout(Duration::from_secs(5), answers.recv().unwrap());
        let answered = answered.await.expect("the seek waits for ever");
        assert_eq!(answered.unwrap(), Err(AudioError::Stopped));
    }
}
