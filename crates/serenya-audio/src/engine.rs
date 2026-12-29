//! Engine configuration and pipeline construction.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use resonare::MediaSource;
use songbird::input::codecs::get_codec_registry;
use songbird::input::{AudioStream, Input, LiveInput, Parsed, RawAdapter};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use tokio::runtime::Handle;
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::cuts::Cuts;
use crate::demux::OUTPUT_RATE;
use crate::error::AudioError;
use crate::http::{Counters, Fetcher, header_map, parse_url};
use crate::pipeline::{Item, OpusFeed, PipelineEvent, PipelineHandle, Reader, Shared, to_frames};
use crate::plan::Mode;
use crate::pool::Pool;
use crate::processor::Processor;
use crate::source::SourceSpec;
use crate::worker::{Guard, Run, Worker};

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Permits loopback and private destinations. For tests only.
    pub allow_private_network: bool,
    /// Limit for receiving response headers.
    pub connect_timeout: Duration,
    /// Longest silence tolerated inside a response body.
    pub read_timeout: Duration,
    /// Consecutive attempts without progress before giving up.
    pub max_retries: u32,
    /// Delay of the second retry, doubled for each further one. The first comes
    /// after a tenth of it.
    pub retry_backoff: Duration,
    /// Decoded audio queued ahead; also the delay of a processor change.
    pub buffer: Duration,
    /// Opus packets queued ahead in passthrough mode.
    pub passthrough_buffer: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            allow_private_network: false,
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(15),
            max_retries: 5,
            retry_backoff: Duration::from_millis(200),
            buffer: Duration::from_secs(1),
            passthrough_buffer: Duration::from_secs(2),
        }
    }
}

#[derive(Default)]
pub struct OpenOptions {
    /// Source position to start from (ignored for live streams).
    pub start: Duration,
    /// Usually the result of [`crate::plan`].
    pub mode: Mode,
    /// A processor forces transcoding.
    pub processor: Option<Box<dyn Processor>>,
    /// Bits per second at which what is transcoded is also encoded:
    /// [`Mode::Encode`] instead of [`Mode::Transcode`].
    pub encode: Option<u32>,
    /// Parts of the source that are not played.
    pub cuts: Cuts,
    /// It is a broadcast. One that has a recording of itself begins at the end
    /// of that, even when it is over by now.
    pub live: bool,
}

pub struct Pipeline {
    /// Hand this to songbird. Dropping it stops the pipeline.
    pub input: Input,
    pub handle: PipelineHandle,
    pub events: mpsc::UnboundedReceiver<PipelineEvent>,
}

/// An open, buffering pipeline that nothing reads yet. Dropping it stops it.
pub struct Prepared {
    parts: Option<(PipelineHandle, mpsc::UnboundedReceiver<PipelineEvent>)>,
    mode: Mode,
}

impl Prepared {
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Whether [`seek`](Self::seek) is possible.
    pub fn seekable(&self) -> bool {
        self.parts
            .as_ref()
            .is_some_and(|(handle, _)| handle.info.seekable)
    }

    /// Hands at least `frames` frames of decoded audio to `sink`, fewer if the
    /// source ends first, and discards them: [`seek`](Self::seek) before the
    /// pipeline is played. Transcoding pipelines only.
    pub async fn read_ahead(&self, frames: usize, mut sink: impl FnMut(&[f32])) {
        let (Some((handle, _)), Mode::Transcode) = (&self.parts, self.mode) else {
            return;
        };
        let shared = &handle.shared;
        let mut read = 0;
        let mut samples = Vec::new();
        while read < frames {
            let chunk = {
                let mut state = shared.lock();
                match state.queue.pop_front() {
                    Some(Item::Audio(chunk)) => {
                        state.queued_frames -= u64::from(chunk.frames);
                        Some(chunk)
                    }
                    // The end marker stays for whoever reads the queue next.
                    Some(marker) => {
                        state.queue.push_front(marker);
                        return;
                    }
                    None if state.closed || *shared.exited.borrow() => return,
                    None => None,
                }
            };
            let Some(chunk) = chunk else {
                tokio::time::sleep(Duration::from_millis(5)).await;
                continue;
            };
            shared.wake();
            samples.clear();
            samples.extend(
                chunk
                    .data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|bytes| f32::from_le_bytes(*bytes)),
            );
            read += samples.len() / 2;
            sink(&samples);
            shared.lock().recycle(chunk.data);
        }
    }

    /// [`PipelineHandle::seek`] before anything reads the pipeline.
    pub async fn seek(&self, to: Duration) -> Result<(), AudioError> {
        match &self.parts {
            Some((handle, _)) => handle.seek(to).await,
            None => Err(AudioError::Stopped),
        }
    }

    pub(crate) fn release(mut self) -> (PipelineHandle, mpsc::UnboundedReceiver<PipelineEvent>) {
        // `parts` is only taken here, which consumes `self`.
        self.parts
            .take()
            .expect("a prepared pipeline has its parts")
    }

    /// Gives the pipeline its own input for songbird.
    pub fn into_pipeline(self) -> Pipeline {
        let mode = self.mode;
        let (handle, events) = self.release();
        let shared = handle.shared.clone();
        let input = match mode {
            Mode::Transcode => {
                let reader = Reader::new(shared, mode, Vec::new());
                RawAdapter::new(reader, OUTPUT_RATE, 2).into()
            }
            Mode::Passthrough | Mode::Encode => {
                let params = OpusFeed::codec_params();
                let options = AudioDecoderOptions::default();
                match get_codec_registry().make_audio_decoder(&params, &options) {
                    Ok(decoder) => Input::Live(
                        LiveInput::Parsed(Parsed {
                            format: Box::new(OpusFeed::new(
                                Reader::new(shared, mode, Vec::new()),
                                params,
                            )),
                            decoder,
                            track_id: 0,
                            supports_backseek: false,
                        }),
                        None,
                    ),
                    // Songbird's own Opus decoder could not be made here; the
                    // same packets then go through its DCA reader, which makes
                    // one when the track starts and reports it if that fails.
                    Err(_) => Input::Live(
                        LiveInput::Raw(AudioStream {
                            input: Box::new(Reader::new(shared, mode, dca_header())),
                        }),
                        None,
                    ),
                }
            }
        };
        Pipeline {
            input,
            handle,
            events,
        }
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if let Some((handle, _)) = self.parts.take() {
            handle.shared.close();
        }
    }
}

/// Shared factory for pipelines. Cheap to clone.
#[derive(Clone)]
pub struct Engine {
    client: reqwest::Client,
    apart: crate::http::Apart,
    config: EngineConfig,
    runtime: Handle,
    active: Arc<AtomicUsize>,
    pool: Arc<Pool>,
    large_bodies: Arc<Semaphore>,
    adverts: Option<Arc<watch::Sender<bool>>>,
}

/// Closes a pipeline whose opening was given up, whatever its worker is doing.
struct Abandon(Option<Arc<Shared>>);

impl Drop for Abandon {
    fn drop(&mut self) {
        if let Some(shared) = self.0.take() {
            shared.close();
        }
    }
}

/// Counts a decode worker for as long as it lives.
pub(crate) struct Active(Arc<AtomicUsize>);

impl Active {
    pub fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

const DCA_METADATA: &str = concat!(
    r#"{"dca":{"version":1,"tool":{"name":"serenya-audio","version":""#,
    env!("CARGO_PKG_VERSION"),
    r#""}},"opus":{"mode":"audio","sample_rate":48000,"frame_size":960,"vbr":true,"channels":2}}"#
);

fn dca_header() -> Vec<u8> {
    let mut header = b"DCA1".to_vec();
    header.extend_from_slice(&(DCA_METADATA.len() as u32).to_le_bytes());
    header.extend_from_slice(DCA_METADATA.as_bytes());
    header
}

impl Engine {
    /// Must be called inside a tokio runtime, which then drives all media I/O.
    /// A multi-thread runtime is expected.
    pub fn new(config: EngineConfig) -> Result<Self, AudioError> {
        let client = resonare::net::guarded_client_builder(config.allow_private_network)
            .build()
            .map_err(|e| AudioError::Internal(e.to_string()))?;
        Self::with_client(config, client)
    }

    /// Like [`Engine::new`], fetching through `client`, which must come from
    /// [`resonare::net::guarded_client_builder`] with the same
    /// `allow_private_network`. Sharing the resolver's client lets playback
    /// reuse the connection its probe of the same source just opened.
    pub fn with_client(config: EngineConfig, client: reqwest::Client) -> Result<Self, AudioError> {
        let runtime =
            Handle::try_current().map_err(|_| AudioError::Internal("no tokio runtime".into()))?;
        Ok(Self {
            client,
            apart: crate::http::Apart::default(),
            config,
            runtime,
            active: Arc::new(AtomicUsize::new(0)),
            pool: Arc::new(Pool::new()),
            large_bodies: crate::http::large_bodies(),
            adverts: None,
        })
    }

    /// The same engine for a stream that tells `adverts` whenever it begins or
    /// ends to leave out an advertisement of a live stream, which is silent for
    /// as long. That is let go when the stream ends.
    pub fn telling(&self, adverts: watch::Sender<bool>) -> Self {
        Self {
            adverts: Some(Arc::new(adverts)),
            ..self.clone()
        }
    }

    /// Threads decoding now or kept for the next piece of work.
    pub fn decode_threads(&self) -> usize {
        self.pool.threads()
    }

    /// Pipelines whose worker has not ended, decoding or waiting.
    pub fn active_pipelines(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    pub(crate) fn source(
        &self,
        source: &MediaSource,
        cancel: CancellationToken,
        counters: Arc<Counters>,
    ) -> Result<SourceSpec, AudioError> {
        let config = &self.config;
        let url = parse_url(&source.url, config.allow_private_network)?;
        let fetch = Fetcher {
            client: self.client.clone(),
            apart: self.apart.clone(),
            parted: Arc::default(),
            handle: self.runtime.clone(),
            headers: header_map(&source.headers)?,
            origin: url.origin(),
            allow_private: config.allow_private_network,
            connect_timeout: config.connect_timeout,
            read_timeout: config.read_timeout,
            max_retries: config.max_retries,
            retry_backoff: config.retry_backoff,
            expires_at: source.expires_at,
            cancel,
            counters,
            read_ahead_kib: Arc::new(crate::http::read_ahead_kib(source.bitrate_bps).into()),
            large_bodies: self.large_bodies.clone(),
            piece: crate::http::piece(source.provider),
            adverts: self.adverts.clone(),
        };
        Ok(SourceSpec::new(source, fetch, url))
    }

    /// Opens a source and returns once the first audio is buffered. Dropping the
    /// future cancels the attempt.
    pub async fn open(
        &self,
        source: MediaSource,
        options: OpenOptions,
    ) -> Result<Pipeline, AudioError> {
        Ok(self.prepare(source, options).await?.into_pipeline())
    }

    /// Like [`open`](Self::open), without an input yet: for a pipeline that
    /// will be spliced onto a playing one.
    pub async fn prepare(
        &self,
        source: MediaSource,
        options: OpenOptions,
    ) -> Result<Prepared, AudioError> {
        self.prepare_holding(source, options, ()).await
    }

    /// Like [`prepare`](Self::prepare). `permit` is dropped when the decode
    /// worker ends, so an admission limit covers the whole life of a stream.
    pub async fn prepare_holding(
        &self,
        source: MediaSource,
        options: OpenOptions,
        permit: impl Send + 'static,
    ) -> Result<Prepared, AudioError> {
        let cancel = CancellationToken::new();
        let counters = Arc::new(Counters::default());
        let mut spec = self.source(&source, cancel.clone(), counters.clone())?;
        spec.live = options.live;
        let (shared, events) = Shared::new(cancel.clone(), counters, to_frames(options.start));
        shared.counters.supply.set_reader(Arc::downgrade(&shared));
        let floor = u64::from(OUTPUT_RATE) / 25;
        let start = options.start;
        let worker = Worker::new(
            shared.clone(),
            spec,
            options,
            to_frames(self.config.buffer).max(floor),
            to_frames(self.config.passthrough_buffer).max(floor),
        );
        let (ready, opened) = oneshot::channel();
        let mut abandon = Abandon(Some(shared.clone()));
        let guard = Guard::new(shared.clone(), Active::new(&self.active), permit);
        Run::new(worker, start, ready, self.pool.clone(), guard).submit();
        let info = match opened
            .await
            .map_err(|_| AudioError::Internal("decoder exited while opening".into()))
            .and_then(|result| result)
        {
            Ok(info) => info,
            Err(e) => {
                // Do not report the failure while the worker still holds resources.
                drop(abandon);
                let _ = shared.exited.subscribe().wait_for(|done| *done).await;
                return Err(e);
            }
        };
        // Keep running: the reader and handle own cancellation from here.
        abandon.0 = None;
        let mode = info.mode;
        let handle = PipelineHandle {
            shared,
            info: Arc::new(info),
        };
        Ok(Prepared {
            parts: Some((handle, events)),
            mode,
        })
    }
}
