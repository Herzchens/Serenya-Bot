//! The bounded queue between the decode worker and songbird's mixer, the
//! non-blocking reader songbird consumes, and the host's control handle.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use resonare::Codec;
use symphonia::core::audio::sample::SampleFormat;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::AudioCodecParameters;
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::errors::SeekErrorKind;
use symphonia::core::formats::{
    FORMAT_ID_NULL, FormatInfo, FormatReader, MediaInfo, SeekMode, SeekTo, SeekedTo, Track,
};
use symphonia::core::io::{
    MediaSource as SymphoniaSource, MediaSourceStream, MediaSourceStreamOptions,
};
use symphonia::core::meta::{Metadata, MetadataLog};
use symphonia::core::packet::Packet;
use symphonia::core::units::{TimeBase, Timestamp};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::cuts::Cuts;
use crate::demux::OUTPUT_RATE;
use crate::engine::Prepared;
use crate::error::AudioError;
use crate::http::Counters;
use crate::plan::Mode;
use crate::processor::Processor;
use crate::worker::Run;

const NO_CUE: u64 = u64::MAX;

/// 20 ms at 48 kHz.
pub(crate) const CHUNK_FRAMES: usize = 960;
pub(crate) const PCM_CHUNK_BYTES: usize = CHUNK_FRAMES * 2 * size_of::<f32>();
/// DCA frame holding Opus silence.
const SILENT_OPUS: [u8; 5] = [3, 0, 0xf8, 0xff, 0xfe];
const SPARE_BUFFERS: usize = 8;
/// Packets that were passed on and that a reader has taken: what a decoder needs
/// to be where it would be had it decoded everything.
const PAST_PACKETS: usize = 8;

pub(crate) fn to_duration(frames48: u64) -> Duration {
    let rate = u64::from(OUTPUT_RATE);
    Duration::from_secs(frames48 / rate)
        + Duration::from_nanos((frames48 % rate) * 1_000_000_000 / rate)
}

pub(crate) fn to_frames(time: Duration) -> u64 {
    let limit = u64::MAX / 4;
    let frames = time.as_nanos().saturating_mul(u128::from(OUTPUT_RATE)) / 1_000_000_000;
    u64::try_from(frames).map_or(limit, |f| f.min(limit))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipelineEvent {
    /// songbird consumed the first audio.
    Started,
    /// The broadcaster says what it plays now; empty when it does not know.
    /// Comes with the audio, so ahead of hearing it by what is buffered.
    Title(String),
    /// Consumption passed the position set with [`PipelineHandle::set_cue`].
    Reached,
    /// All audio was consumed.
    Finished { position: Duration },
    /// Playback cannot continue past `position`; emitted once buffered audio
    /// has been consumed, before the input reports its end.
    Failed {
        error: AudioError,
        position: Duration,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    /// Mode in effect, which may be `Transcode` although passthrough was asked.
    pub mode: Mode,
    pub codec: Codec,
    pub channels: u8,
    pub duration: Option<Duration>,
    pub live: bool,
    pub seekable: bool,
}

pub(crate) struct Chunk {
    pub data: Vec<u8>,
    /// Source position once this chunk has been consumed.
    pub end48: u64,
    pub frames: u32,
}

pub(crate) enum Item {
    Audio(Chunk),
    End,
    Failed(AudioError),
}

/// Blends the end of one pipeline into the start of the next. Blocks are
/// interleaved stereo `f32` of equal length; implementations must not block.
pub trait Mixer: Send + Sync {
    fn mix(&mut self, outgoing: &[f32], incoming: &[f32], out: &mut Vec<f32>);
    /// Only the incoming pipeline is heard from now on.
    fn is_done(&self) -> bool;
}

pub(crate) enum Command {
    Seek {
        target48: u64,
        reply: oneshot::Sender<Result<(), AudioError>>,
    },
    Processor(Option<Box<dyn Processor>>),
    Renew,
    Convert {
        processor: Box<dyn Processor>,
        bitrate: u32,
        reply: oneshot::Sender<Result<(), AudioError>>,
    },
    Cuts(Cuts),
}

pub(crate) struct Splice {
    next: Arc<Shared>,
    mixer: Box<dyn Mixer>,
    /// Position of the outgoing side at which the reader takes `next`.
    at48: u64,
}

/// A worker waiting, without a thread, for the reader or a command.
pub(crate) struct Parked {
    pub run: Box<Run>,
    /// Goes on once fewer frames than this are queued; `None` when the source
    /// is exhausted and only a command can need it.
    pub refill_below: Option<u64>,
    /// Bytes the network must have ready first.
    pub needs: u64,
}

#[derive(Default)]
pub(crate) struct State {
    pub queue: VecDeque<Item>,
    pub free: Vec<Vec<u8>>,
    /// The last packets a reader took of those passed on as they are.
    pub past: VecDeque<Chunk>,
    /// Source position up to which a reader has taken chunks.
    pub taken48: u64,
    pub commands: VecDeque<Command>,
    pub queued_frames: u64,
    /// The reader has received the end or failure marker.
    pub consumed_end: bool,
    pub closed: bool,
    /// There is no worker any more that could take a command.
    pub ended: bool,
    pub seeking: bool,
    /// The pipeline the reader takes over next.
    pub splice: Option<Splice>,
    /// Refers back to the `Shared` this is in; `close` breaks the circle.
    pub parked: Option<Parked>,
}

impl State {
    pub fn recycle(&mut self, mut buffer: Vec<u8>) {
        if self.free.len() < SPARE_BUFFERS && buffer.capacity() > 0 {
            buffer.clear();
            self.free.push(buffer);
        }
    }

    /// Keeps a packet that a reader took, in place of the oldest.
    fn keep(&mut self, chunk: Chunk) {
        if self.past.len() >= PAST_PACKETS {
            self.past.pop_front();
        }
        self.past.push_back(chunk);
    }
}

pub(crate) struct Shared {
    state: Mutex<State>,
    pub position48: AtomicU64,
    /// Position that raises `Reached`; `NO_CUE` when unset.
    cue48: AtomicU64,
    underruns: AtomicU64,
    pub decode_done: AtomicBool,
    /// What was passed on is now decoded, processed and encoded.
    pub converted: AtomicBool,
    pub counters: Arc<Counters>,
    pub cancel: CancellationToken,
    events: mpsc::UnboundedSender<PipelineEvent>,
    pub exited: watch::Sender<bool>,
}

impl Shared {
    pub fn new(
        cancel: CancellationToken,
        counters: Arc<Counters>,
        start48: u64,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<PipelineEvent>) {
        let (events, receiver) = mpsc::unbounded_channel();
        let shared = Self {
            state: Mutex::new(State {
                taken48: start48,
                ..State::default()
            }),
            position48: AtomicU64::new(start48),
            cue48: AtomicU64::new(NO_CUE),
            underruns: AtomicU64::new(0),
            decode_done: AtomicBool::new(false),
            converted: AtomicBool::new(false),
            counters,
            cancel,
            events,
            exited: watch::Sender::new(false),
        };
        (Arc::new(shared), receiver)
    }

    pub fn titled(&self, title: String) {
        let _ = self.events.send(PipelineEvent::Title(title));
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lets a parked worker go on if it has something to do. Called after every
    /// change it may be waiting for, without the state locked.
    pub fn wake(&self) {
        let parked = {
            let mut state = self.lock();
            let over = state.closed || state.consumed_end || self.cancel.is_cancelled();
            let (asked, queued) = (!state.commands.is_empty(), state.queued_frames);
            state.parked.take_if(|parked| {
                over || asked || {
                    let wanted = parked.refill_below.is_some_and(|below| queued < below);
                    wanted && self.counters.supply.has(parked.needs)
                }
            })
        };
        if let Some(parked) = parked {
            parked.run.submit();
        }
    }

    /// Stops the decode worker and releases queued audio.
    pub fn close(&self) {
        let (commands, splice) = {
            let mut state = self.lock();
            state.closed = true;
            state.queue.clear();
            state.free.clear();
            state.past.clear();
            state.queued_frames = 0;
            (std::mem::take(&mut state.commands), state.splice.take())
        };
        // Dropping a pending seek reply reports `Stopped` to its caller.
        drop(commands);
        if let Some(splice) = splice {
            splice.next.close();
        }
        self.cancel.cancel();
        self.wake();
    }

    fn position(&self) -> Duration {
        to_duration(self.position48.load(Ordering::Relaxed))
    }

    fn consumed_to(&self, end48: u64) {
        self.position48.store(end48, Ordering::Relaxed);
        let cue = self.cue48.load(Ordering::Relaxed);
        if end48 >= cue
            && cue != NO_CUE
            && self
                .cue48
                .compare_exchange(cue, NO_CUE, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            let _ = self.events.send(PipelineEvent::Reached);
        }
    }

    /// Reports the end of the queue: `marker` is `End` or `Failed`.
    fn report_end(&self, state: &mut State, marker: Item) {
        state.consumed_end = true;
        let position = self.position();
        let _ = self.events.send(match marker {
            Item::Failed(error) => PipelineEvent::Failed { error, position },
            _ => PipelineEvent::Finished { position },
        });
    }
}

/// A transition in progress. `Reader::shared` is already the incoming side.
struct Blend {
    outgoing: Arc<Shared>,
    ended: bool,
    mixer: Box<dyn Mixer>,
    tail: Vec<f32>,
    head: Vec<f32>,
    mixed: Vec<f32>,
}

/// Decodes one queued chunk into `into`, padding with silence.
fn samples(data: &[u8], into: &mut Vec<f32>) {
    into.clear();
    into.extend(
        data.as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes)),
    );
    into.resize(CHUNK_FRAMES * 2, 0.0);
}

/// What songbird reads. Never waits: an empty queue yields silence.
pub(crate) struct Reader {
    shared: Arc<Shared>,
    mode: Mode,
    current: Vec<u8>,
    cursor: usize,
    /// Position reached after `current`; `None` for headers and silence.
    end48: Option<u64>,
    started: bool,
    eof: bool,
    blend: Option<Blend>,
}

impl Reader {
    pub fn new(shared: Arc<Shared>, mode: Mode, header: Vec<u8>) -> Self {
        Self {
            shared,
            mode,
            current: header,
            cursor: 0,
            end48: None,
            started: false,
            eof: false,
            blend: None,
        }
    }

    /// Switches to a spliced pipeline if one is waiting.
    fn take_splice(&mut self) {
        if self.blend.is_some() {
            return;
        }
        let position = self.shared.position48.load(Ordering::Relaxed);
        let Splice { next, mixer, .. } = {
            let mut state = self.shared.lock();
            // To the nearest chunk; an early end hands over at once.
            let (ended, step) = match state.queue.front() {
                Some(Item::End | Item::Failed(_)) => (true, 0),
                // At another speed a chunk covers more or less of the track.
                Some(Item::Audio(next)) => (false, next.end48.saturating_sub(position)),
                None => (false, CHUNK_FRAMES as u64),
            };
            let due = |s: &mut Splice| ended || position + step / 2 >= s.at48;
            match state.splice.take_if(due) {
                Some(splice) => splice,
                None => return,
            }
        };
        self.blend = Some(Blend {
            outgoing: std::mem::replace(&mut self.shared, next),
            ended: false,
            mixer,
            tail: Vec::with_capacity(CHUNK_FRAMES * 2),
            head: Vec::with_capacity(CHUNK_FRAMES * 2),
            mixed: Vec::with_capacity(CHUNK_FRAMES * 2),
        });
        self.started = false;
    }

    /// Ends the outgoing side and releases its resources.
    fn finish_blend(&mut self) {
        let Some(blend) = self.blend.take() else {
            return;
        };
        if !blend.ended {
            blend
                .outgoing
                .report_end(&mut blend.outgoing.lock(), Item::End);
        }
        blend.outgoing.close();
    }

    /// One chunk of both sides, mixed. The two locks are never held together.
    fn refill_blend(&mut self) {
        let Some(blend) = &mut self.blend else {
            return;
        };
        self.current.clear();
        self.end48 = None;
        {
            let shared = &self.shared;
            let mut state = shared.lock();
            // An end marker stays queued until the transition is over.
            if matches!(state.queue.front(), Some(Item::Audio(_)))
                && let Some(Item::Audio(chunk)) = state.queue.pop_front()
            {
                state.queued_frames -= u64::from(chunk.frames);
                samples(&chunk.data, &mut blend.head);
                state.taken48 = chunk.end48;
                state.recycle(chunk.data);
                self.end48 = Some(chunk.end48);
                if !self.started {
                    self.started = true;
                    let _ = shared.events.send(PipelineEvent::Started);
                }
            } else {
                samples(&[], &mut blend.head);
                if state.queue.is_empty() {
                    shared.underruns.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        {
            let outgoing = &blend.outgoing;
            let mut state = outgoing.lock();
            match (!blend.ended).then(|| state.queue.pop_front()).flatten() {
                Some(Item::Audio(chunk)) => {
                    state.queued_frames -= u64::from(chunk.frames);
                    samples(&chunk.data, &mut blend.tail);
                    state.taken48 = chunk.end48;
                    state.recycle(chunk.data);
                    outgoing.position48.store(chunk.end48, Ordering::Relaxed);
                }
                marker => {
                    samples(&[], &mut blend.tail);
                    if let Some(marker) = marker {
                        outgoing.report_end(&mut state, marker);
                        blend.ended = true;
                    } else if !blend.ended {
                        outgoing.underruns.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
        blend.mixed.clear();
        blend.mixer.mix(&blend.tail, &blend.head, &mut blend.mixed);
        for sample in &blend.mixed {
            self.current.extend_from_slice(&sample.to_le_bytes());
        }
        let done = blend.mixer.is_done();
        blend.outgoing.wake();
        self.shared.wake();
        if done {
            self.finish_blend();
        }
    }

    fn refill(&mut self) {
        self.cursor = 0;
        self.take_splice();
        let (closed, seeking) = {
            let state = self.shared.lock();
            (state.closed, state.seeking)
        };
        if closed {
            self.eof = true;
            return;
        }
        if self.blend.is_some() {
            if !seeking {
                self.refill_blend();
                return;
            }
            // A jump in the new track drops what is left of the old one.
            self.finish_blend();
        }
        let shared = &self.shared;
        let mut state = shared.lock();
        if state.closed {
            self.eof = true;
            return;
        }
        match state.queue.pop_front() {
            Some(Item::Audio(chunk)) => {
                state.queued_frames -= u64::from(chunk.frames);
                state.taken48 = chunk.end48;
                self.end48 = Some(chunk.end48);
                if self.mode == Mode::Passthrough && !shared.converted.load(Ordering::Relaxed) {
                    self.current.clear();
                    self.current.extend_from_slice(&chunk.data);
                    state.keep(chunk);
                } else {
                    state.recycle(std::mem::replace(&mut self.current, chunk.data));
                }
                if !self.started {
                    self.started = true;
                    let _ = shared.events.send(PipelineEvent::Started);
                }
            }
            Some(marker) => {
                self.eof = true;
                shared.report_end(&mut state, marker);
            }
            None => {
                if !state.seeking {
                    shared.underruns.fetch_add(1, Ordering::Relaxed);
                }
                self.current.clear();
                match self.mode {
                    Mode::Passthrough | Mode::Encode => {
                        self.current.extend_from_slice(&SILENT_OPUS);
                    }
                    Mode::Transcode => self.current.resize(PCM_CHUNK_BYTES, 0),
                }
                self.end48 = None;
                return;
            }
        }
        drop(state);
        shared.wake();
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if !self.eof && self.cursor >= self.current.len() {
            self.refill();
        }
        if self.eof {
            return Ok(0);
        }
        // At most one chunk per call, so the demuxer never reads far ahead and
        // the reported position stays within one frame of what was consumed.
        let n = buf.len().min(self.current.len() - self.cursor);
        buf[..n].copy_from_slice(&self.current[self.cursor..self.cursor + n]);
        self.cursor += n;
        if self.cursor == self.current.len()
            && let Some(end48) = self.end48.take()
        {
            self.shared.consumed_to(end48);
        }
        Ok(n)
    }
}

impl Seek for Reader {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        // Seeking goes through `PipelineHandle::seek`.
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl SymphoniaSource for Reader {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

/// The packets of a passthrough pipeline, handed to songbird as an already
/// parsed input. Songbird would otherwise read them as a DCA byte stream through
/// a 64 KiB ring buffer and parse them back into the same packets.
pub(crate) struct OpusFeed {
    reader: Reader,
    tracks: [Track; 1],
    media: MediaInfo,
    timestamp: Timestamp,
    metadata: MetadataLog,
}

impl OpusFeed {
    /// What songbird's own DCA reader declares, so that the mixer treats the
    /// stream the same way.
    pub fn codec_params() -> AudioCodecParameters {
        let mut params = AudioCodecParameters::new();
        params
            .for_codec(CODEC_ID_OPUS)
            .with_max_frames_per_packet(1)
            .with_sample_rate(OUTPUT_RATE)
            .with_sample_format(SampleFormat::F32);
        params
    }

    pub fn new(reader: Reader, params: AudioCodecParameters) -> Self {
        let mut track = Track::new(0);
        track.with_codec_params(CodecParameters::Audio(params));
        track.time_base = TimeBase::try_from_recip(OUTPUT_RATE);
        Self {
            reader,
            media: MediaInfo::from_track(&track),
            tracks: [track],
            timestamp: Timestamp::ZERO,
            metadata: MetadataLog::default(),
        }
    }
}

impl FormatReader for OpusFeed {
    fn format_info(&self) -> &FormatInfo {
        &FormatInfo {
            format: FORMAT_ID_NULL,
            short_name: "opus",
            long_name: "Opus packets of a pipeline",
        }
    }

    fn media_info(&self) -> &MediaInfo {
        &self.media
    }

    fn metadata(&mut self) -> Metadata<'_> {
        self.metadata.metadata()
    }

    fn seek(&mut self, _: SeekMode, _: SeekTo) -> symphonia::core::errors::Result<SeekedTo> {
        // Seeking goes through `PipelineHandle::seek`.
        symphonia::core::errors::seek_error(SeekErrorKind::Unseekable)
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> symphonia::core::errors::Result<Option<Packet>> {
        let reader = &mut self.reader;
        if !reader.eof {
            reader.refill();
        }
        if reader.eof {
            return Ok(None);
        }
        // Each chunk is one packet behind its two-byte DCA length.
        let data = reader.current.get(2..).unwrap_or_default();
        let samples = opus2::packet::get_nb_samples(data, OUTPUT_RATE)
            .map_err(|_| symphonia::core::errors::Error::DecodeError("not an Opus packet"))?;
        let duration = (samples as u64).into();
        let packet = Packet::new(0, self.timestamp, duration, data);
        self.timestamp = self.timestamp.saturating_add(duration);
        reader.cursor = reader.current.len();
        if let Some(end48) = reader.end48.take() {
            reader.shared.consumed_to(end48);
        }
        Ok(Some(packet))
    }

    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        MediaSourceStream::new(
            Box::new(io::Cursor::new(Vec::new())),
            MediaSourceStreamOptions::default(),
        )
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(blend) = &self.blend {
            blend.outgoing.close();
        }
        self.shared.close();
    }
}

/// Cloneable control surface of one running pipeline.
#[derive(Clone)]
pub struct PipelineHandle {
    pub(crate) shared: Arc<Shared>,
    pub(crate) info: Arc<StreamInfo>,
}

impl PipelineHandle {
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn mode(&self) -> Mode {
        match self.info.mode {
            Mode::Passthrough if self.shared.converted.load(Ordering::Relaxed) => Mode::Encode,
            mode => mode,
        }
    }

    /// Raises [`PipelineEvent::Reached`] once consumption passes `at`.
    pub fn set_cue(&self, at: Option<Duration>) {
        let cue = at.map_or(NO_CUE, to_frames);
        self.shared.cue48.store(cue, Ordering::Relaxed);
    }

    /// Makes the reader of this pipeline continue with `next`, blending the two
    /// with `mixer`. Returns `next` untouched when that is impossible: either
    /// side queues packets instead of decoded audio, or this pipeline has
    /// already ended.
    pub fn splice(
        &self,
        next: Prepared,
        mixer: Box<dyn Mixer>,
    ) -> Result<(PipelineHandle, mpsc::UnboundedReceiver<PipelineEvent>), Prepared> {
        self.splice_at(next, mixer, Duration::ZERO)
    }

    /// [`splice`](Self::splice) once consumption reaches `at`, to within half a
    /// 20 ms chunk, or when this pipeline ends if that comes first.
    pub fn splice_at(
        &self,
        next: Prepared,
        mixer: Box<dyn Mixer>,
        at: Duration,
    ) -> Result<(PipelineHandle, mpsc::UnboundedReceiver<PipelineEvent>), Prepared> {
        if self.mode() != Mode::Transcode || next.mode() != Mode::Transcode {
            return Err(next);
        }
        let mut state = self.shared.lock();
        if state.closed || state.consumed_end || state.splice.is_some() {
            drop(state);
            return Err(next);
        }
        self.shared.cue48.store(NO_CUE, Ordering::Relaxed);
        let (handle, events) = next.release();
        state.splice = Some(Splice {
            next: handle.shared.clone(),
            mixer,
            at48: to_frames(at),
        });
        Ok((handle, events))
    }

    /// Source time of the audio songbird has consumed.
    pub fn position(&self) -> Duration {
        self.shared.position()
    }

    pub fn duration(&self) -> Option<Duration> {
        self.info.duration
    }

    /// Number of 20 ms silence frames inserted because decoding was behind.
    pub fn underruns(&self) -> u64 {
        self.shared.underruns.load(Ordering::Relaxed)
    }

    pub fn reconnects(&self) -> u64 {
        self.shared.counters.reconnects.load(Ordering::Relaxed)
    }

    pub fn bytes_received(&self) -> u64 {
        self.shared.counters.bytes.load(Ordering::Relaxed)
    }

    /// Audio decoded and waiting to be consumed.
    pub fn buffered(&self) -> Duration {
        to_duration(self.shared.lock().queued_frames)
    }

    /// The end (or a failure) of the source is already queued.
    pub fn is_decode_complete(&self) -> bool {
        self.shared.decode_done.load(Ordering::Relaxed)
    }

    fn send(&self, command: Command) -> Result<(), AudioError> {
        let mut state = self.shared.lock();
        if state.closed || state.consumed_end || state.ended {
            return Err(AudioError::Stopped);
        }
        if matches!(command, Command::Seek { .. }) {
            state.seeking = true;
            // Only the latest target matters, so a burst of seeks cannot pile up.
            for queued in std::mem::take(&mut state.commands) {
                match queued {
                    Command::Seek { reply, .. } => {
                        let _ = reply.send(Err(AudioError::Superseded));
                    }
                    other => state.commands.push_back(other),
                }
            }
        }
        state.commands.push_back(command);
        drop(state);
        self.shared.wake();
        Ok(())
    }

    /// Moves playback to `to`. Resolves once audio from there is queued, or with
    /// [`Superseded`](AudioError::Superseded) when a later seek came first.
    pub async fn seek(&self, to: Duration) -> Result<(), AudioError> {
        if !self.info.seekable {
            return Err(AudioError::NotSeekable);
        }
        let (reply, result) = oneshot::channel();
        self.send(Command::Seek {
            target48: to_frames(to),
            reply,
        })?;
        result.await.unwrap_or(Err(AudioError::Stopped))
    }

    /// Installs, replaces or removes the processor of a transcoding pipeline.
    /// Takes effect after the audio already buffered.
    pub fn set_processor(&self, processor: Option<Box<dyn Processor>>) -> Result<(), AudioError> {
        if self.mode() == Mode::Passthrough {
            return match processor {
                Some(_) => Err(AudioError::NeedsRestart),
                None => Ok(()),
            };
        }
        self.send(Command::Processor(processor))
    }

    /// Lets a change that the processor holds back be heard almost at once: what
    /// is queued is made anew, except for the next moment. Where that is not
    /// possible the change follows what is queued.
    pub fn renew(&self) -> Result<(), AudioError> {
        self.send(Command::Renew)
    }

    /// Has a passthrough pipeline process its audio and encode it at `bitrate`
    /// from the next moment, without asking the source for anything again.
    /// [`NeedsRestart`](AudioError::NeedsRestart) when that is not possible; it
    /// then goes on as it was.
    pub async fn convert(
        &self,
        processor: Box<dyn Processor>,
        bitrate: u32,
    ) -> Result<(), AudioError> {
        let (reply, result) = oneshot::channel();
        self.send(Command::Convert {
            processor,
            bitrate,
            reply,
        })?;
        result.await.unwrap_or(Err(AudioError::Stopped))
    }

    /// Leaves `cuts` out from here on, instead of those set before. One that
    /// has begun by now, or that a seek goes into, is heard.
    pub fn set_cuts(&self, cuts: Cuts) -> Result<(), AudioError> {
        self.send(Command::Cuts(cuts))
    }

    /// Stops decoding and releases network and buffers. The input reports its
    /// end afterwards. Returns the position to reopen from.
    pub fn stop(&self) -> Duration {
        let position = self.position();
        self.shared.close();
        position
    }

    /// Resolves when the decode worker has ended and released its resources.
    pub async fn closed(&self) {
        let mut exited = self.shared.exited.subscribe();
        // The sender lives in `shared`, so this cannot fail while `self` exists.
        let _ = exited.wait_for(|done| *done).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sum;

    impl Mixer for Sum {
        fn mix(&mut self, outgoing: &[f32], incoming: &[f32], out: &mut Vec<f32>) {
            out.extend(outgoing.iter().zip(incoming).map(|(a, b)| a + b));
        }

        fn is_done(&self) -> bool {
            false
        }
    }

    fn side() -> Arc<Shared> {
        let (shared, _) = Shared::new(CancellationToken::new(), Arc::default(), 0);
        give(&shared);
        shared
    }

    fn give(side: &Shared) {
        let mut state = side.lock();
        state.queued_frames += CHUNK_FRAMES as u64;
        state.queue.push_back(Item::Audio(Chunk {
            data: vec![0; PCM_CHUNK_BYTES],
            end48: 0,
            frames: CHUNK_FRAMES as u32,
        }));
    }

    #[test]
    fn silence_in_a_transition_counts_for_the_side_that_was_behind() {
        let (old, new) = (side(), side());
        old.lock().splice = Some(Splice {
            next: new.clone(),
            mixer: Box::new(Sum),
            at48: 0,
        });
        let mut reader = Reader::new(old.clone(), Mode::Transcode, Vec::new());
        let mut chunk = vec![0; PCM_CHUNK_BYTES];
        let mut behind = || {
            assert_eq!(reader.read(&mut chunk).unwrap(), PCM_CHUNK_BYTES);
            [&old, &new].map(|side| side.underruns.load(Ordering::Relaxed))
        };
        assert_eq!(behind(), [0, 0]);
        give(&new);
        assert_eq!(behind(), [1, 0]);
        give(&old);
        assert_eq!(behind(), [1, 1]);
        // Tracks that are over are not behind.
        old.lock().queue.push_back(Item::End);
        new.lock().queue.push_back(Item::End);
        assert_eq!(behind(), [1, 1]);
        assert_eq!(behind(), [1, 1]);
    }
}
