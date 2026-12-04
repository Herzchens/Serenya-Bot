//! The bounded queue between the decode thread and songbird's mixer, the
//! non-blocking reader songbird consumes, and the host's control handle.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use resonare::Codec;
use symphonia::core::io::MediaSource as SymphoniaSource;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::demux::OUTPUT_RATE;
use crate::error::AudioError;
use crate::http::Counters;
use crate::plan::Mode;
use crate::processor::Processor;

/// 20 ms at 48 kHz.
pub(crate) const CHUNK_FRAMES: usize = 960;
pub(crate) const PCM_CHUNK_BYTES: usize = CHUNK_FRAMES * 2 * size_of::<f32>();
/// DCA frame holding Opus silence.
const SILENT_OPUS: [u8; 5] = [3, 0, 0xf8, 0xff, 0xfe];
const SPARE_BUFFERS: usize = 8;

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
    pub source_sample_rate: u32,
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

pub(crate) enum Command {
    Seek {
        target48: u64,
        reply: oneshot::Sender<Result<(), AudioError>>,
    },
    Processor(Option<Box<dyn Processor>>),
}

#[derive(Default)]
pub(crate) struct State {
    pub queue: VecDeque<Item>,
    pub free: Vec<Vec<u8>>,
    pub commands: VecDeque<Command>,
    pub queued_frames: u64,
    /// The reader has received the end or failure marker.
    pub consumed_end: bool,
    pub closed: bool,
    pub seeking: bool,
}

impl State {
    pub fn recycle(&mut self, mut buffer: Vec<u8>) {
        if self.free.len() < SPARE_BUFFERS && buffer.capacity() > 0 {
            buffer.clear();
            self.free.push(buffer);
        }
    }
}

pub(crate) struct Shared {
    state: Mutex<State>,
    pub wake: Condvar,
    pub position48: AtomicU64,
    underruns: AtomicU64,
    pub decode_done: AtomicBool,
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
            state: Mutex::default(),
            wake: Condvar::new(),
            position48: AtomicU64::new(start48),
            underruns: AtomicU64::new(0),
            decode_done: AtomicBool::new(false),
            counters,
            cancel,
            events,
            exited: watch::Sender::new(false),
        };
        (Arc::new(shared), receiver)
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stops the decode thread and releases queued audio.
    pub fn close(&self) {
        let commands = {
            let mut state = self.lock();
            state.closed = true;
            state.queue.clear();
            state.free.clear();
            state.queued_frames = 0;
            std::mem::take(&mut state.commands)
        };
        // Dropping a pending seek reply reports `Stopped` to its caller.
        drop(commands);
        self.cancel.cancel();
        self.wake.notify_all();
    }

    fn position(&self) -> Duration {
        to_duration(self.position48.load(Ordering::Relaxed))
    }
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
        }
    }

    fn refill(&mut self) {
        let shared = &self.shared;
        let mut state = shared.lock();
        self.cursor = 0;
        if state.closed {
            self.eof = true;
            return;
        }
        match state.queue.pop_front() {
            Some(Item::Audio(chunk)) => {
                state.queued_frames -= u64::from(chunk.frames);
                state.recycle(std::mem::replace(&mut self.current, chunk.data));
                self.end48 = Some(chunk.end48);
                if !self.started {
                    self.started = true;
                    let _ = shared.events.send(PipelineEvent::Started);
                }
            }
            Some(marker) => {
                self.eof = true;
                state.consumed_end = true;
                let position = shared.position();
                let _ = shared.events.send(match marker {
                    Item::Failed(error) => PipelineEvent::Failed { error, position },
                    _ => PipelineEvent::Finished { position },
                });
            }
            None => {
                if !state.seeking {
                    shared.underruns.fetch_add(1, Ordering::Relaxed);
                }
                self.current.clear();
                match self.mode {
                    Mode::Passthrough => self.current.extend_from_slice(&SILENT_OPUS),
                    Mode::Transcode => self.current.resize(PCM_CHUNK_BYTES, 0),
                }
                self.end48 = None;
                return;
            }
        }
        drop(state);
        shared.wake.notify_all();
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
            self.shared.position48.store(end48, Ordering::Relaxed);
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

impl Drop for Reader {
    fn drop(&mut self) {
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
        self.info.mode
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
        if state.closed || state.consumed_end || *self.shared.exited.borrow() {
            return Err(AudioError::Stopped);
        }
        if matches!(command, Command::Seek { .. }) {
            state.seeking = true;
        }
        state.commands.push_back(command);
        drop(state);
        self.shared.wake.notify_all();
        Ok(())
    }

    /// Moves playback to `to`. Resolves once audio from there is queued.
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
        if self.info.mode == Mode::Passthrough {
            return match processor {
                Some(_) => Err(AudioError::NeedsRestart),
                None => Ok(()),
            };
        }
        self.send(Command::Processor(processor))
    }

    /// Stops decoding and releases network and buffers. The input reports its
    /// end afterwards. Returns the position to reopen from.
    pub fn stop(&self) -> Duration {
        let position = self.position();
        self.shared.close();
        position
    }

    /// Resolves when the decode thread has exited and released its resources.
    pub async fn closed(&self) {
        let mut exited = self.shared.exited.subscribe();
        // The sender lives in `shared`, so this cannot fail while `self` exists.
        let _ = exited.wait_for(|done| *done).await;
    }
}
