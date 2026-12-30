//! Guarded HTTP delivery: a blocking `Read + Seek` view of one remote resource,
//! driven from a decode thread, with bounded read-ahead and resumption.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use bytes::{Buf, Bytes};
use reqwest::header::{
    ACCEPT_ENCODING, ACCEPT_RANGES, AUTHORIZATION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE,
    COOKIE, HeaderMap, HeaderName, HeaderValue, RANGE, TRANSFER_ENCODING,
};
use reqwest::{ReceiveBuffer, StatusCode, Url, Version};
use resonare::ProviderId;
use symphonia::core::io::MediaSource as SymphoniaSource;
use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use crate::error::{AudioError, Fault};
use crate::icy::Icy;
use crate::supply::Supply;

/// The most YouTube sends at full speed for one request. A larger or open range
/// comes at about 32 KiB/s, and the index of a long video alone takes 14 s.
const YOUTUBE_PIECE: u64 = 10 << 20;

/// The largest range to ask `provider` for at once, if it matters.
pub(crate) fn piece(provider: ProviderId) -> Option<u64> {
    matches!(provider, ProviderId::YouTube | ProviderId::YouTubeMusic).then_some(YOUTUBE_PIECE)
}

/// Response chunks buffered ahead of the demuxer. Each takes at least 1 KiB of
/// the budget, so that alone is the limit, however small they arrive.
const READ_AHEAD_CHUNKS: usize = READ_AHEAD_MAX_KIB as usize;
/// Seconds of audio buffered ahead of the demuxer when the bitrate is known.
///
/// The pipeline queues one or two seconds more after the demuxer, and what waits
/// for room here is another one. All of it covers [`STALL`] twice over.
const READ_AHEAD_SECONDS: u64 = 7;
/// Silence of a connection after which the rest is asked for on another one.
///
/// The socket is full most of the time. The kernel then drops what arrives, and
/// the server tries again after 0.2 s and twice as long each time, which reaches
/// 12.8 s. A new connection has the rest within a fraction of a second.
const STALL: Duration = Duration::from_secs(3);
/// How long the next piece of a song is waited for. An answer takes less than a
/// tenth of that, and two that never come still leave some of what is read ahead.
const NO_ANSWER: Duration = Duration::from_secs(2);
/// So many times a server is not waited for longer than [`STALL`] or
/// [`NO_ANSWER`]. After that it is slow, and gets the whole timeout.
const HURRIED: u32 = 2;
/// Bounds of the read-ahead, in KiB. A limit in chunks alone let a fast server
/// park whole tracks in memory; the upper bound is also the budget of a source
/// of unknown bitrate. A chunk larger than the budget takes all of it.
const READ_AHEAD_MIN_KIB: u32 = 64;
const READ_AHEAD_MAX_KIB: u32 = 256;

/// Larger chunks are handed over in pieces of this size. As a whole they waited
/// until there was room for all of it, and what was read ahead ran down meanwhile.
/// The packets of lossless songs did not fit where pieces of 16 KiB had been, and
/// each such song held 30 KiB more.
const PIECE: usize = 4 * 1024;

/// Seconds of audio that the system may hold beyond the read-ahead, for which
/// Linux sets aside twice the memory. Left alone, it held up to 6 MiB of each song
/// that came from a fast server. This is what plays on when a source hangs.
const SYSTEM_SECONDS: usize = 20;
/// The most for a song of a high bitrate. Where `net.core.rmem_max` is lower, as
/// the 208 KiB of older kernels, Linux grants that much.
const SYSTEM_MAX: usize = 288 * 1024;
/// A song is played, and not still opened, once there was no room for more of it
/// for so long.
const PAUSE: Duration = Duration::from_millis(100);
/// So much without such a pause is the index of a long recording, or what is
/// needed after a gap. A far server takes several times as long for it when the
/// system may hold little, which cannot be taken back on the same connection.
const HURRY: usize = 512 * 1024;

/// Read-ahead budget in KiB for a source of `bitrate_bps`.
pub(crate) fn read_ahead_kib(bitrate_bps: Option<u32>) -> u32 {
    bitrate_bps.map_or(READ_AHEAD_MAX_KIB, |bps| {
        let kib = (u64::from(bps) * READ_AHEAD_SECONDS).div_ceil(8 * 1024);
        u32::try_from(kib)
            .unwrap_or(READ_AHEAD_MAX_KIB)
            .clamp(READ_AHEAD_MIN_KIB, READ_AHEAD_MAX_KIB)
    })
}

/// Room that a full read-ahead waits for before it is filled again.
fn refill_kib(budget_kib: u32) -> u32 {
    budget_kib / 4
}

/// What the system may hold of a source that is read `ahead_kib` ahead.
fn system_buffer(ahead_kib: u32) -> usize {
    (ahead_kib as usize * 1024 * SYSTEM_SECONDS / READ_AHEAD_SECONDS as usize).min(SYSTEM_MAX)
}
/// Forward gaps up to this size are skipped on the open connection.
const SKIP_LIMIT: u64 = 256 * 1024;
/// Leading bytes retained so format detection can rewind without reconnecting.
const HEAD_LIMIT: usize = 16 * 1024;
const MAX_TOTAL_RECONNECTS: u64 = 128;
/// Attempts in a row to get a broadcast back, about a minute with the pauses
/// between them, and how long it must last to count as back.
const BROADCAST_RETRIES: u32 = 13;
const BROADCAST_STEADY: Duration = Duration::from_secs(10);
/// Audio between two titles; servers use 8 to 32 KiB.
const MAX_ICY_INTERVAL: usize = 1 << 20;
/// Bytes per second below which a whole resource is given up: 16 kbit/s, less
/// than any audio worth playing. The read timeout alone starts again with every
/// byte, so a server could keep a stream waiting for as long as it liked.
const MIN_BODY_RATE: u64 = 2 * 1024;
/// What a whole resource may take without asking, and the step in which more
/// of it is charged to [`large_bodies`]. Audio segments stay below it.
const FREE_BODY: usize = 1024 * 1024;
/// Memory that larger resources of all streams may hold together, in steps.
const LARGE_BODY_STEPS: usize = 256;

/// The budget of whole resources beyond their first [`FREE_BODY`] bytes.
pub(crate) fn large_bodies() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(LARGE_BODY_STEPS))
}

/// Fails instead of waiting when the budget is used up: those who hold it may
/// be paused for hours.
fn take_steps(budget: &Arc<Semaphore>, steps: usize) -> Result<OwnedSemaphorePermit, AudioError> {
    u32::try_from(steps)
        .ok()
        .and_then(|steps| budget.clone().try_acquire_many_owned(steps).ok())
        .ok_or_else(|| AudioError::Network("too many large resources at once".into()))
}

/// A whole resource, and its share of the budget while it is kept.
#[derive(Debug, Default)]
pub(crate) struct Body {
    pub bytes: Vec<u8>,
    charged: Option<OwnedSemaphorePermit>,
}

impl Body {
    /// Makes room for `more` bytes.
    fn grow(&mut self, more: usize, budget: &Arc<Semaphore>) -> Result<(), AudioError> {
        let steps = self.charged.as_ref().map_or(0, |c| c.num_permits());
        let wanted = (self.bytes.len() + more).div_ceil(FREE_BODY) - 1;
        let Some(missing) = wanted.checked_sub(steps).filter(|m| *m > 0) else {
            return Ok(());
        };
        let permit = take_steps(budget, missing)?;
        match &mut self.charged {
            Some(charged) => charged.merge(permit),
            None => self.charged = Some(permit),
        }
        self.bytes
            .reserve_exact((wanted + 1) * FREE_BODY - self.bytes.len());
        Ok(())
    }

    /// Empties it, keeping only room that is free of charge.
    pub fn clear(&mut self) {
        if self.bytes.capacity() > FREE_BODY {
            self.bytes = Vec::new();
        }
        self.bytes.clear();
        self.charged = None;
    }

    /// Takes over the charge of `other`, whose bytes were copied into this one.
    pub fn charge(&mut self, other: Self) {
        match (&mut self.charged, other.charged) {
            (Some(charged), Some(more)) => charged.merge(more),
            (charged @ None, more) => *charged = more,
            (Some(_), None) => {}
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub reconnects: AtomicU64,
    pub bytes: AtomicU64,
    pub supply: Arc<Supply>,
}

/// Request context shared by every fetch of one media source.
#[derive(Clone)]
pub(crate) struct Fetcher {
    pub client: reqwest::Client,
    /// For what comes after a failure, shared by all streams.
    pub apart: Apart,
    /// This stream had a failure and stays with `apart`.
    pub parted: Arc<AtomicBool>,
    pub handle: Handle,
    pub headers: HeaderMap,
    pub origin: url::Origin,
    pub allow_private: bool,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub max_retries: u32,
    pub retry_backoff: Duration,
    pub expires_at: Option<SystemTime>,
    pub cancel: CancellationToken,
    pub counters: Arc<Counters>,
    /// From `read_ahead_kib`, less once [`Fetcher::measured`] knows better.
    pub read_ahead_kib: Arc<AtomicU32>,
    /// From [`large_bodies`], one for all streams.
    pub large_bodies: Arc<Semaphore>,
    /// From [`piece`].
    pub piece: Option<u64>,
    /// Says whether an advertisement in a live stream is being left out.
    pub adverts: Option<Arc<watch::Sender<bool>>>,
}

pub(crate) fn parse_url(url: &str, allow_private: bool) -> Result<Url, AudioError> {
    let url = Url::parse(url).map_err(|_| AudioError::Blocked("invalid URL".into()))?;
    resonare::net::validate_url(&url, allow_private)
        .map_err(|e| AudioError::Blocked(e.to_string()))?;
    Ok(url)
}

pub(crate) fn header_map(headers: &[(String, String)]) -> Result<HeaderMap, AudioError> {
    let mut map = HeaderMap::with_capacity(headers.len());
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| AudioError::Unsupported("invalid request header name".into()))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| AudioError::Unsupported("invalid request header value".into()))?;
        map.append(name, value);
    }
    Ok(map)
}

/// A client that opens a connection for each request at a time. All requests to a
/// server share one with HTTP/2, so what follows a silent request on it is silent
/// too. Made when it is first needed.
pub(crate) type Apart = Arc<OnceLock<reqwest::Client>>;

fn network_error(error: reqwest::Error) -> AudioError {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    if error.is_redirect() || text.contains("no public address") {
        AudioError::Blocked(text)
    } else {
        AudioError::Network(text)
    }
}

impl Fetcher {
    /// Told the size of the whole resource and how long it plays, which give
    /// the bitrate of a source that did not announce one.
    pub fn measured(&self, bytes: u64, duration: Duration) {
        let bps = (bytes.saturating_mul(8000)).checked_div(duration.as_millis() as u64);
        let kib = read_ahead_kib(bps.and_then(|bps| u32::try_from(bps).ok()));
        self.read_ahead_kib.fetch_min(kib, Ordering::Relaxed);
    }

    /// Runs a future from the decode thread, abandoning it on cancellation.
    pub fn block_on<T>(&self, future: impl Future<Output = T>) -> Result<T, AudioError> {
        crate::pool::waiting(|| {
            self.handle.block_on(async {
                tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => Err(AudioError::Stopped),
                    value = future => Ok(value),
                }
            })
        })
    }

    /// Gives up the connection used until now.
    fn part(&self) {
        self.parted.store(true, Ordering::Relaxed);
    }

    fn client(&self) -> &reqwest::Client {
        if !self.parted.load(Ordering::Relaxed) {
            return &self.client;
        }
        if let Some(client) = self.apart.get() {
            return client;
        }
        let builder = resonare::net::guarded_client_builder(self.allow_private);
        match builder.http1_only().build() {
            Ok(client) => self.apart.get_or_init(|| client),
            Err(error) => {
                tracing::warn!(%error, "cannot leave a connection that failed");
                &self.client
            }
        }
    }

    fn check_expiry(&self) -> Result<(), AudioError> {
        match self.expires_at {
            Some(at) if at <= SystemTime::now() => Err(AudioError::Expired),
            _ => Ok(()),
        }
    }

    /// One attempt. `range` is `(first, last)` inclusive.
    pub async fn send(
        &self,
        url: &Url,
        range: Option<(u64, Option<u64>)>,
        patience: Duration,
    ) -> Result<reqwest::Response, AudioError> {
        // Byte offsets must refer to the stored representation.
        self.send_for(url, range, "identity", patience).await
    }

    async fn send_for(
        &self,
        url: &Url,
        range: Option<(u64, Option<u64>)>,
        encoding: &'static str,
        patience: Duration,
    ) -> Result<reqwest::Response, AudioError> {
        self.check_expiry()?;
        resonare::net::validate_url(url, self.allow_private)
            .map_err(|e| AudioError::Blocked(e.to_string()))?;
        let mut headers = self.headers.clone();
        if url.origin() != self.origin {
            headers.remove(AUTHORIZATION);
            headers.remove(COOKIE);
        }
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static(encoding));
        if let Some((first, last)) = range {
            let value = match last {
                Some(last) => format!("bytes={first}-{last}"),
                None => format!("bytes={first}-"),
            };
            if let Ok(value) = HeaderValue::from_str(&value) {
                headers.insert(RANGE, value);
            }
        }
        let request = self.client().get(url.clone()).headers(headers).send();
        let response = tokio::time::timeout(patience.min(self.connect_timeout), request)
            .await
            .map_err(|_| AudioError::Network("response timed out".into()))?
            .map_err(network_error)?;
        match response.status() {
            s if s.is_success() => Ok(response),
            StatusCode::FORBIDDEN => Err(AudioError::Forbidden),
            StatusCode::GONE => Err(AudioError::Gone),
            s => Err(AudioError::HttpStatus(s.as_u16())),
        }
    }

    /// The share of [`large_bodies`] for `bytes` that are kept beyond the free
    /// ones, for as long as it is held.
    pub fn charge(&self, bytes: usize) -> Result<Option<OwnedSemaphorePermit>, AudioError> {
        let steps = bytes.div_ceil(FREE_BODY).saturating_sub(1);
        (steps > 0)
            .then(|| take_steps(&self.large_bodies, steps))
            .transpose()
    }

    /// Sleeps before retry number `attempt` (from 1).
    pub fn backoff(&self, attempt: u32) -> Result<(), AudioError> {
        self.block_on(self.pause(attempt))
    }

    async fn pause(&self, attempt: u32) {
        // Most errors that go away do so at once.
        let delay = match attempt {
            0 | 1 => self.retry_backoff / 10,
            _ => self.retry_backoff.saturating_mul(1 << (attempt - 2).min(5)),
        };
        tokio::time::sleep(delay).await;
        self.counters.reconnects.fetch_add(1, Ordering::Relaxed);
    }

    pub fn tell_advert(&self, now: bool) {
        if let Some(adverts) = &self.adverts {
            adverts.send_if_modified(|told| std::mem::replace(told, now) != now);
        }
    }

    /// Fetches a whole bounded resource (playlist or segment) with retries.
    /// `range` is `(offset, length)`.
    pub fn get_all(
        &self,
        url: &Url,
        range: Option<(u64, u64)>,
        limit: usize,
    ) -> Result<(Body, Url), AudioError> {
        self.block_on(self.get_patiently(url, range, false, limit))?
    }

    /// The same for text, which may come compressed.
    pub fn get_text(&self, url: &Url, limit: usize) -> Result<(Body, Url), AudioError> {
        self.block_on(self.get_patiently(url, None, true, limit))?
    }

    pub async fn get_text_ahead(&self, url: &Url, limit: usize) -> Result<(Body, Url), AudioError> {
        self.get_patiently(url, None, true, limit).await
    }

    async fn get_patiently(
        &self,
        url: &Url,
        range: Option<(u64, u64)>,
        text: bool,
        limit: usize,
    ) -> Result<(Body, Url), AudioError> {
        let mut attempt = 0;
        loop {
            let patience = match attempt < HURRIED {
                true => STALL,
                false => Duration::MAX,
            };
            match self.get_once(url, range, text, limit, patience).await {
                Err(e) if e.is_transient() && attempt < self.max_retries => {
                    attempt += 1;
                    self.part();
                    self.pause(attempt).await;
                }
                other => return other,
            }
        }
    }

    /// The same for read-ahead tasks: what fails is tried again while there is
    /// still something to play.
    pub async fn get_all_ahead(
        &self,
        resource: &crate::hls::Resource,
        limit: usize,
    ) -> Result<(Body, Url), AudioError> {
        self.get_patiently(&resource.url, resource.range, false, limit)
            .await
    }

    async fn get_once(
        &self,
        url: &Url,
        range: Option<(u64, u64)>,
        text: bool,
        limit: usize,
        patience: Duration,
    ) -> Result<(Body, Url), AudioError> {
        let too_big = || AudioError::Unsupported(format!("resource larger than {limit} bytes"));
        if range.is_some_and(|(_, len)| len > limit as u64) {
            return Err(too_big());
        }
        let wanted = range.map(|(offset, len)| (offset, Some(offset + len.saturating_sub(1))));
        let encoding = if text { "gzip" } else { "identity" };
        let mut response = self.send_for(url, wanted, encoding, patience).await?;
        let packed = (response.headers().get(CONTENT_ENCODING))
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"gzip"));
        let final_url = response.url().clone();
        // A server that ignores `Range` returns the whole resource.
        let partial = response.status() == StatusCode::PARTIAL_CONTENT;
        let mut skip = match range {
            Some((offset, _)) if partial => {
                let value = response.headers().get(CONTENT_RANGE);
                let first = value
                    .and_then(|v| content_range(v.to_str().ok()?))
                    .map(|(first, ..)| first);
                if first != Some(offset) {
                    return Err(AudioError::Network("server returned another range".into()));
                }
                0
            }
            Some((offset, _)) => offset,
            None => 0,
        };
        // What is skipped is downloaded all the same.
        if skip > limit as u64 {
            return Err(too_big());
        }
        let expected = response.content_length();
        if skip == 0 && expected.is_some_and(|len| len > limit as u64) {
            return Err(too_big());
        }
        let mut body = Body {
            bytes: Vec::with_capacity(expected.map_or(0, |len| len.min(FREE_BODY as u64) as usize)),
            charged: None,
        };
        let patience = patience.min(self.read_timeout);
        let (started, mut received) = (Instant::now(), 0);
        loop {
            let allowed = self.read_timeout + Duration::from_secs(received / MIN_BODY_RATE);
            let left = allowed.saturating_sub(started.elapsed());
            let chunk = tokio::time::timeout(left.min(patience), response.chunk())
                .await
                .map_err(|_| AudioError::Network("read timed out".into()))?
                .map_err(network_error)?;
            let Some(mut chunk) = chunk else { break };
            received += chunk.len() as u64;
            self.counters
                .bytes
                .fetch_add(chunk.len() as u64, Ordering::Relaxed);
            let drop = (skip.min(chunk.len() as u64)) as usize;
            chunk.advance(drop);
            skip -= drop as u64;
            // Decide how much belongs to us and that it fits, then append.
            let take = match range {
                Some((_, len)) => (len - body.bytes.len() as u64).min(chunk.len() as u64) as usize,
                None => chunk.len(),
            };
            if take > limit - body.bytes.len() {
                return Err(too_big());
            }
            if take > 0 {
                body.grow(take, &self.large_bodies)?;
            }
            body.bytes.extend_from_slice(&chunk[..take]);
            if range.is_some_and(|(_, len)| body.bytes.len() as u64 >= len) {
                break;
            }
        }
        if let Some((offset, len)) = range
            && (body.bytes.len() as u64) < len
        {
            return Err(AudioError::Truncated {
                received: offset + body.bytes.len() as u64,
                expected: Some(offset + len),
            });
        }
        if text && packed {
            body = self.unpack(&body, limit)?;
        }
        Ok((body, final_url))
    }

    fn unpack(&self, packed: &Body, limit: usize) -> Result<Body, AudioError> {
        let mut plain = Body::default();
        let mut reader = flate2::read::MultiGzDecoder::new(packed.bytes.as_slice());
        let mut chunk = [0; 8192];
        loop {
            let read = (reader.read(&mut chunk))
                .map_err(|e| AudioError::Network(format!("compressed answer: {e}")))?;
            if read == 0 {
                return Ok(plain);
            }
            if read > limit - plain.bytes.len() {
                let error = format!("resource larger than {limit} bytes");
                return Err(AudioError::Unsupported(error));
            }
            plain.grow(read, &self.large_bodies)?;
            plain.bytes.extend_from_slice(&chunk[..read]);
        }
    }
}

/// A chunk and its share of the read-ahead budget, returned when dropped.
type Chunk = (Bytes, OwnedSemaphorePermit);

/// A transfer running in a task of its own, read through a bounded channel.
struct Connection {
    rx: mpsc::Receiver<Result<Chunk, AudioError>>,
    task: AbortHandle,
    /// Absolute offset of the first byte of `chunk`.
    next: u64,
    chunk: Bytes,
    /// Budget held by `chunk`.
    held: Option<OwnedSemaphorePermit>,
}

impl Connection {
    /// Returns the budget of what is used up at once: the transfer may need it
    /// for the next chunk while the reader waits to be told of that.
    fn settle(&mut self) {
        if self.chunk.is_empty() {
            self.held = None;
        } else if let Some(held) = &mut self.held {
            let left = self.chunk.len().div_ceil(1024);
            drop(held.split(held.num_permits().saturating_sub(left)));
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Reads a resource to its end, resuming it when the connection breaks. Runs
/// in the runtime, so that no thread waits for a slow or failing server.
struct Transfer {
    fetch: Fetcher,
    url: Url,
    /// Absolute offset of the next byte to hand over.
    at: u64,
    total: Option<u64>,
    /// Cleared when the server turns out to ignore ranges.
    ranged: Arc<AtomicBool>,
    reconnects: Arc<AtomicU64>,
    failures: u32,
    /// More was needed at once than a limited connection gives.
    hurried: bool,
    /// The resource has no end and no offsets: it goes on at the present.
    broadcast: bool,
    title: String,
    number: u64,
    tx: mpsc::Sender<Result<Chunk, AudioError>>,
}

impl Transfer {
    async fn run(mut self, mut reply: Reply) {
        let mut budget_kib = self.fetch.read_ahead_kib.load(Ordering::Relaxed);
        let budget = Arc::new(Semaphore::new(budget_kib as usize));
        let failure = loop {
            let error = match self.read(&mut reply, &budget, &mut budget_kib).await {
                // Nobody reads any more.
                Ok(false) => return,
                Ok(true) if self.broadcast => {
                    Some(AudioError::Network("the broadcast ended".into()))
                }
                Ok(true) => match self.total {
                    // The server delivered the whole of a partial range.
                    Some(total) if self.at < total && reply.end == Some(self.at) => None,
                    // Premature end: never report it as end-of-stream.
                    Some(total) if self.at < total => Some(self.truncated(total)),
                    _ => break None,
                },
                // A body that breaks off early is a truncation, however the
                // transport words it.
                Err(error) => match self.total {
                    Some(total) if self.at < total => {
                        tracing::debug!(%error, "media body broke off");
                        Some(self.truncated(total))
                    }
                    _ => Some(error),
                },
            };
            match self.resume(error).await {
                Ok(next) => reply = next,
                Err(error) => break Some(error),
            }
        };
        // First, so that the reader comes even if the channel is full.
        self.fetch.counters.supply.end(self.number);
        if let Some(error) = failure {
            let _ = self.tx.send(Err(error)).await;
        }
    }

    fn truncated(&self, total: u64) -> AudioError {
        AudioError::Truncated {
            received: self.at,
            expected: Some(total),
        }
    }

    /// Hands over one body. `Ok(false)` once the reader is gone.
    async fn read(
        &mut self,
        reply: &mut Reply,
        budget: &Arc<Semaphore>,
        budget_kib: &mut u32,
    ) -> Result<bool, AudioError> {
        let supply = self.fetch.counters.supply.clone();
        let since = Instant::now();
        let system = reply.response.extensions().get::<ReceiveBuffer>().cloned();
        let limited = || system.as_ref().is_some_and(|system| system.limited() > 0);
        let mut unpaused = 0;
        loop {
            // As much of a smaller budget as is free now, the rest later.
            let wanted = self.fetch.read_ahead_kib.load(Ordering::Relaxed);
            let excess = budget_kib.saturating_sub(wanted);
            *budget_kib -= budget.forget_permits(excess as usize) as u32;
            // Otherwise all that was read would have to be sent again.
            let replaceable = !self.broadcast
                && self.failures < HURRIED
                && self.total.is_some()
                && self.ranged.load(Ordering::Relaxed);
            let patience = match replaceable {
                true => self.fetch.read_timeout.min(STALL),
                false => self.fetch.read_timeout,
            };
            if unpaused >= HURRY && replaceable && limited() {
                // As if it had asked for no more than this.
                self.hurried = true;
                reply.end = Some(self.at);
                return Ok(true);
            }
            let mut chunk = match tokio::time::timeout(patience, reply.response.chunk()).await {
                Err(_) => return Err(AudioError::Network("read timed out".into())),
                Ok(Err(e)) => return Err(network_error(e)),
                Ok(Ok(None)) => return Ok(true),
                Ok(Ok(Some(chunk))) => chunk,
            };
            // A server that ignored the range sends again what was read.
            let skip = self.at.saturating_sub(reply.at).min(chunk.len() as u64);
            reply.at += chunk.len() as u64;
            chunk.advance(skip as usize);
            if let Some(icy) = &mut reply.icy {
                chunk = icy.strip(chunk, |title| {
                    if title != self.title {
                        self.title.clone_from(&title);
                        supply.titled(self.number, title);
                    }
                });
            }
            if chunk.is_empty() {
                continue;
            }
            if !self.broadcast || since.elapsed() >= BROADCAST_STEADY {
                self.failures = 0;
            }
            // As it is, even a small one keeps the whole block that hyper read
            // it into, and the last piece of a large one all of those before it.
            // Copied before waiting, or the wait would keep it too.
            let pieces: Vec<Bytes> = chunk.chunks(PIECE).map(Bytes::copy_from_slice).collect();
            drop(chunk);
            for piece in pieces {
                unpaused += piece.len();
                let offered = Instant::now();
                if !self.hand_over(piece, budget, *budget_kib).await {
                    return Ok(false);
                }
                if offered.elapsed() >= PAUSE {
                    unpaused = 0;
                    // One of a high or unknown bitrate may need all the speed.
                    if !self.hurried
                        && wanted < READ_AHEAD_MAX_KIB
                        && let Some(system) = &system
                    {
                        system.limit(system_buffer(wanted));
                    }
                }
            }
        }
    }

    /// Waits until there is room for `chunk`, which is until the demuxer has read
    /// enough of what came before. `false` once the reader is gone.
    async fn hand_over(&mut self, chunk: Bytes, budget: &Arc<Semaphore>, budget_kib: u32) -> bool {
        let supply = &self.fetch.counters.supply;
        let bytes = chunk.len();
        let kib = u32::try_from(bytes.div_ceil(1024))
            .unwrap_or(budget_kib)
            .clamp(1, budget_kib);
        // Backpressure in bytes and in chunks. The demuxer is told first, or both
        // would wait.
        let held_back = budget.available_permits() < kib as usize || self.tx.capacity() == 0;
        supply.arrived(self.number, bytes, held_back);
        if held_back {
            // The system goes on receiving meanwhile. For room for one piece at a
            // time, a thread would wake as often as there are pieces.
            let room = refill_kib(budget_kib).max(kib);
            if budget.acquire_many(room).await.is_err() {
                return false;
            }
        }
        let Ok(permit) = budget.clone().acquire_many_owned(kib).await else {
            return false;
        };
        if self.tx.send(Ok((chunk, permit))).await.is_err() {
            return false;
        }
        self.at += bytes as u64;
        if held_back {
            supply.arrived(self.number, 0, false);
        }
        true
    }

    /// Asks for the rest, after `error` if there was one, for as long as
    /// another attempt is allowed.
    async fn resume(&mut self, mut error: Option<AudioError>) -> Result<Reply, AudioError> {
        loop {
            if let Some(error) = error.take() {
                self.failures += 1;
                self.fetch.part();
                let reconnects = self.reconnects.fetch_add(1, Ordering::Relaxed) + 1;
                let given_up = if self.broadcast {
                    // A mount point is missing while its source restarts.
                    let back_soon = error.is_transient() || error == AudioError::HttpStatus(404);
                    !back_soon || self.failures > BROADCAST_RETRIES
                } else {
                    !error.is_transient()
                        || self.failures > self.fetch.max_retries
                        || reconnects > MAX_TOTAL_RECONNECTS
                };
                if given_up {
                    return Err(error);
                }
                tracing::debug!(offset = self.at, %error, "resuming media transfer");
                self.fetch.pause(self.failures).await;
            }
            if self.broadcast {
                match tune_in(&self.fetch, &self.url, self.at).await {
                    Ok(reply) => return Ok(reply),
                    Err(e) => error = Some(e),
                }
                continue;
            }
            // Only what goes on can be hurried: nothing is read ahead at the start.
            let patience = match self.at > 0 && self.failures < HURRIED {
                true => NO_ANSWER,
                false => Duration::MAX,
            };
            match request(&self.fetch, &self.url, self.at, None, patience).await {
                Ok(reply)
                    if self.total.is_some()
                        && reply.total.is_some_and(|t| Some(t) != self.total) =>
                {
                    error = Some(AudioError::Network("resource length changed".into()));
                }
                Ok(reply) => {
                    if self.at == 0 {
                        self.ranged.store(reply.ranged, Ordering::Relaxed);
                    } else if reply.at != self.at {
                        self.ranged.store(false, Ordering::Relaxed);
                    }
                    self.total = self.total.or(reply.total);
                    return Ok(reply);
                }
                Err(e) => error = Some(e),
            }
        }
    }
}

/// The answer to a request for a resource from some offset on.
struct Reply {
    response: reqwest::Response,
    /// Offset of the next byte of the body; 0 when the range was ignored.
    at: u64,
    /// Exclusive end of the range this response covers, when announced.
    end: Option<u64>,
    total: Option<u64>,
    ranged: bool,
    /// Titles are mixed into the body.
    icy: Option<Icy>,
}

/// Asks for a broadcast, which then continues at `offset`.
async fn tune_in(fetch: &Fetcher, url: &Url, offset: u64) -> Result<Reply, AudioError> {
    let response = fetch.send(url, None, Duration::MAX).await?;
    let interval = response
        .headers()
        .get("icy-metaint")
        .and_then(|v| v.to_str().ok()?.trim().parse().ok());
    if interval.is_some_and(|interval| interval > MAX_ICY_INTERVAL) {
        return Err(AudioError::Unsupported("titles too far apart".into()));
    }
    Ok(Reply {
        response,
        at: offset,
        end: None,
        total: None,
        ranged: false,
        icy: interval.filter(|interval| *interval > 0).map(Icy::new),
    })
}

async fn request(
    fetch: &Fetcher,
    url: &Url,
    offset: u64,
    hint: Option<u64>,
    patience: Duration,
) -> Result<Reply, AudioError> {
    let last = fetch.piece.map(|size| offset.saturating_add(size - 1));
    let mut response = fetch.send(url, Some((offset, last)), patience).await?;
    let sized = |r: &reqwest::Response| {
        let range = r.headers().get(CONTENT_RANGE)?.to_str().ok()?;
        content_range(range)?.2
    };
    // The end of a piece can only be told from that of the whole by its size.
    if last.is_some()
        && response.status() == StatusCode::PARTIAL_CONTENT
        && sized(&response).is_none()
    {
        response = fetch.send(url, Some((offset, None)), patience).await?;
    }
    let headers = response.headers();
    let text = |name| {
        headers
            .get(name)
            .and_then(|v: &HeaderValue| v.to_str().ok())
    };
    let (at, end, total, ranged) = if response.status() == StatusCode::PARTIAL_CONTENT {
        let Some((first, last, total)) = text(CONTENT_RANGE).and_then(content_range) else {
            return Err(AudioError::Network("invalid Content-Range".into()));
        };
        if first != offset || last < first {
            return Err(AudioError::Network("server returned another range".into()));
        }
        (first, Some(last.saturating_add(1)), total, true)
    } else {
        let length = text(CONTENT_LENGTH).and_then(|v| v.parse().ok());
        let accepts = text(ACCEPT_RANGES).is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
        // Only a close-delimited body can be cut short unnoticed.
        let close_delimited = length.is_none()
            && text(TRANSFER_ENCODING).is_none()
            && response.version() < Version::HTTP_2;
        let total = length.or(if close_delimited { hint } else { None });
        (0, length, total, accepts && offset == 0)
    };
    Ok(Reply {
        response,
        at,
        end,
        total,
        ranged,
        icy: None,
    })
}

/// `bytes first-last/total`
fn content_range(value: &str) -> Option<(u64, u64, Option<u64>)> {
    let (span, total) = value.trim().strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = span.split_once('-')?;
    Some((
        first.trim().parse().ok()?,
        last.trim().parse().ok()?,
        total.trim().parse().ok(),
    ))
}

/// What whoever opens a demuxer tells the stream under it.
#[derive(Default)]
pub(crate) struct Opening {
    /// The stream must look unseekable while the format is probed.
    pub hide_seek: AtomicBool,
    /// The demuxer is open and does not go back to the head of the file.
    pub done: AtomicBool,
}

pub(crate) struct HttpStream {
    fetch: Fetcher,
    url: Url,
    pos: u64,
    total: Option<u64>,
    hint: Option<u64>,
    ranged: Arc<AtomicBool>,
    connection: Option<Connection>,
    head: Vec<u8>,
    failures: u32,
    reconnects: Arc<AtomicU64>,
    opening: Arc<Opening>,
    seek_allowed: bool,
    broadcast: bool,
    fault: Fault,
}

impl HttpStream {
    /// Opens a resource without an end. It is never an error of the reader to
    /// come late: what was missed is not asked for again.
    pub fn tune_in(mut fetch: Fetcher, url: Url, fault: Fault) -> Result<Self, AudioError> {
        let wanted = HeaderValue::from_static("1");
        fetch.headers.insert("icy-metadata", wanted);
        Self::start(fetch, url, None, false, true, fault)
    }

    pub fn open(
        fetch: Fetcher,
        url: Url,
        length_hint: Option<u64>,
        seek_allowed: bool,
        fault: Fault,
    ) -> Result<Self, AudioError> {
        Self::start(fetch, url, length_hint, seek_allowed, false, fault)
    }

    fn start(
        fetch: Fetcher,
        url: Url,
        length_hint: Option<u64>,
        seek_allowed: bool,
        broadcast: bool,
        fault: Fault,
    ) -> Result<Self, AudioError> {
        let mut stream = Self {
            fetch,
            url,
            pos: 0,
            total: None,
            hint: length_hint,
            ranged: Arc::default(),
            connection: None,
            head: Vec::new(),
            failures: 0,
            reconnects: Arc::default(),
            opening: Arc::default(),
            seek_allowed,
            broadcast,
            fault,
        };
        stream.connect_with_retry(0)?;
        Ok(stream)
    }

    pub fn opening(&self) -> Arc<Opening> {
        self.opening.clone()
    }

    /// Bytes of the whole resource.
    pub fn length(&self) -> Option<u64> {
        self.total
    }

    /// Whether range requests work, independent of the temporary hiding.
    pub fn supports_ranges(&self) -> bool {
        self.seek_allowed && self.ranged.load(Ordering::Relaxed) && self.total.is_some()
    }

    fn connect_once(&mut self, offset: u64) -> Result<(), AudioError> {
        self.connection = None;
        let reply = if self.broadcast {
            let request = tune_in(&self.fetch, &self.url, offset);
            self.fetch.block_on(request)??
        } else {
            let request = request(&self.fetch, &self.url, offset, self.hint, Duration::MAX);
            self.fetch.block_on(request)??
        };
        if let (Some(known), Some(now)) = (self.total, reply.total)
            && known != now
        {
            return Err(AudioError::Network("resource length changed".into()));
        }
        self.total = self.total.or(reply.total);
        if offset == 0 {
            self.ranged.store(reply.ranged, Ordering::Relaxed);
        } else if reply.at != offset {
            // The range was ignored: skip forward from the start instead.
            self.ranged.store(false, Ordering::Relaxed);
        }
        let (tx, rx) = mpsc::channel(READ_AHEAD_CHUNKS);
        let next = reply.at;
        let number = self.fetch.counters.supply.begin();
        let transfer = Transfer {
            fetch: self.fetch.clone(),
            url: self.url.clone(),
            at: next,
            total: self.total,
            ranged: self.ranged.clone(),
            reconnects: self.reconnects.clone(),
            failures: 0,
            hurried: false,
            broadcast: self.broadcast,
            title: String::new(),
            number,
            tx,
        };
        self.connection = Some(Connection {
            rx,
            task: self.fetch.handle.spawn(transfer.run(reply)).abort_handle(),
            next,
            chunk: Bytes::new(),
            held: None,
        });
        Ok(())
    }

    fn connect_with_retry(&mut self, offset: u64) -> Result<(), AudioError> {
        loop {
            match self.connect_once(offset) {
                Ok(()) => return Ok(()),
                Err(e) => self.retry(e)?,
            }
        }
    }

    /// Accounts for a failure; returns `Ok` when another attempt is allowed.
    fn retry(&mut self, error: AudioError) -> Result<(), AudioError> {
        self.connection = None;
        self.failures += 1;
        self.fetch.part();
        let reconnects = self.reconnects.fetch_add(1, Ordering::Relaxed) + 1;
        if !error.is_transient()
            || self.failures > self.fetch.max_retries
            || reconnects > MAX_TOTAL_RECONNECTS
        {
            return Err(error);
        }
        tracing::debug!(offset = self.pos, %error, "resuming media transfer");
        self.fetch.backoff(self.failures)
    }

    fn read_remote(&mut self, buf: &mut [u8]) -> Result<usize, AudioError> {
        loop {
            if self.fetch.cancel.is_cancelled() {
                return Err(AudioError::Stopped);
            }
            if self.total.is_some_and(|total| self.pos >= total) {
                return Ok(0);
            }
            let reusable = self.connection.as_ref().is_some_and(|c| {
                let ranged = self.ranged.load(Ordering::Relaxed);
                c.next <= self.pos && (!ranged || self.pos - c.next <= SKIP_LIMIT)
            });
            if !reusable {
                self.connect_with_retry(self.pos)?;
                continue;
            }
            let Some(connection) = self.connection.as_mut() else {
                continue;
            };
            if !connection.chunk.is_empty() {
                if connection.next < self.pos {
                    let skip = (self.pos - connection.next).min(connection.chunk.len() as u64);
                    connection.chunk.advance(skip as usize);
                    connection.next += skip;
                    self.fetch.counters.supply.taken(skip as usize);
                    connection.settle();
                    continue;
                }
                let n = buf.len().min(connection.chunk.len());
                connection.chunk.copy_to_slice(&mut buf[..n]);
                connection.next += n as u64;
                self.fetch.counters.supply.taken(n);
                connection.settle();
                self.pos += n as u64;
                self.failures = 0;
                return Ok(n);
            }
            match self.fetch.block_on(connection.rx.recv())? {
                Some(Ok((chunk, permit))) => {
                    self.fetch
                        .counters
                        .bytes
                        .fetch_add(chunk.len() as u64, Ordering::Relaxed);
                    connection.chunk = chunk;
                    connection.held = Some(permit);
                }
                // The transfer has tried again for as long as it may.
                Some(Err(e)) => {
                    self.connection = None;
                    return Err(e);
                }
                None => return Ok(0),
            }
        }
    }
}

impl Read for HttpStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.fault.check().map_err(|e| self.fault.set(e))?;
        if buf.is_empty() {
            return Ok(0);
        }
        let pos = self.pos as usize;
        if self.pos < self.head.len() as u64 {
            let n = buf.len().min(self.head.len() - pos);
            buf[..n].copy_from_slice(&self.head[pos..pos + n]);
            self.pos += n as u64;
            self.fetch.counters.supply.read(n);
            return Ok(n);
        }
        let n = self.read_remote(buf).map_err(|e| self.fault.set(e))?;
        if self.opening.done.load(Ordering::Relaxed) {
            self.head = Vec::new();
        } else if pos == self.head.len() && pos < HEAD_LIMIT {
            let keep = n.min(HEAD_LIMIT - pos);
            self.head.extend_from_slice(&buf[..keep]);
        }
        self.fetch.counters.supply.read(n);
        Ok(n)
    }
}

impl Seek for HttpStream {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let target = match from {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(d) => self.total.and_then(|t| t.checked_add_signed(d)),
        };
        self.pos = target.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.pos)
    }
}

impl SymphoniaSource for HttpStream {
    fn is_seekable(&self) -> bool {
        !self.opening.hide_seek.load(Ordering::Relaxed) && self.supports_ranges()
    }

    fn byte_len(&self) -> Option<u64> {
        self.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_range() {
        assert_eq!(content_range("bytes 5-9/10"), Some((5, 9, Some(10))));
        assert_eq!(content_range("bytes 5-9/*"), Some((5, 9, None)));
        assert_eq!(content_range("bytes */10"), None);
    }

    /// One response carrying `body`, whatever was asked for.
    fn serve(body: &'static [u8]) -> Url {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.read(&mut [0; 4096]);
            // No Content-Length, so only the body loop can enforce the limit.
            let _ = socket.write_all(b"HTTP/1.1 206 Partial Content\r\nConnection: close\r\n\r\n");
            let _ = socket.write_all(body);
        });
        Url::parse(&format!("http://{address}/segment")).unwrap()
    }

    fn fetcher(handle: Handle, url: &Url) -> Fetcher {
        Fetcher {
            client: resonare::net::guarded_client_builder(true).build().unwrap(),
            apart: Apart::default(),
            parted: Arc::default(),
            handle,
            headers: HeaderMap::new(),
            origin: url.origin(),
            allow_private: true,
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(5),
            max_retries: 0,
            retry_backoff: Duration::from_millis(1),
            expires_at: None,
            cancel: CancellationToken::new(),
            counters: Arc::new(Counters::default()),
            read_ahead_kib: Arc::new(READ_AHEAD_MAX_KIB.into()),
            large_bodies: large_bodies(),
            piece: None,
            adverts: None,
        }
    }

    /// What a playlist lists takes several times the room of its text.
    #[test]
    fn a_long_playlist_is_charged_to_the_budget_of_all_streams() {
        let text = format!("#EXTM3U\n{}", "#EXTINF:1,\na/b/c/d\n".repeat(20_000));
        let over = format!("{text}#EXT-X-ENDLIST\n");
        let [text, over] = [text, over]
            .map(|text| -> &'static [u8] { Box::leak(text.into_bytes().into_boxed_slice()) });
        assert!(over.len() < FREE_BODY);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let load = |text: &'static [u8], budget: &Arc<Semaphore>| {
            let url = serve(text);
            let fetch = Fetcher {
                large_bodies: budget.clone(),
                ..fetcher(runtime.handle().clone(), &url)
            };
            crate::hls::HlsSource::load(&fetch, &url, false)
        };
        assert!(load(over, &Arc::new(Semaphore::new(1))).is_err());
        // Of one that goes on, only the end is kept.
        load(text, &Arc::new(Semaphore::new(1))).unwrap();
        let budget = large_bodies();
        let playlist = load(over, &budget).unwrap();
        assert!(budget.available_permits() < LARGE_BODY_STEPS);
        drop(playlist);
        assert_eq!(budget.available_permits(), LARGE_BODY_STEPS);
    }

    type Queued = mpsc::Receiver<Result<(Bytes, OwnedSemaphorePermit), AudioError>>;

    /// A transfer of chunks of this size that a server sends at once.
    fn pump(limit: Arc<AtomicU32>, chunk_kib: usize) -> (Queued, tokio::task::JoinHandle<()>) {
        // Each is a slice of a larger block, as hyper reads them.
        let size = chunk_kib * 1024;
        let chunk = move |_| Bytes::from(vec![7u8; size.max(32 * 1024)]).slice(..size);
        let chunks = (0..256).map(move |n| Ok::<_, io::Error>(chunk(n)));
        let body = reqwest::Body::wrap_stream(futures_util::stream::iter(chunks));
        let response = reqwest::Response::from(http::Response::new(body));
        let (tx, rx) = mpsc::channel(READ_AHEAD_CHUNKS);
        let url = Url::parse("http://127.0.0.1/track").unwrap();
        let reply = Reply {
            response,
            at: 0,
            end: None,
            total: None,
            ranged: false,
            icy: None,
        };
        let transfer = Transfer {
            fetch: Fetcher {
                read_ahead_kib: limit,
                ..fetcher(Handle::current(), &url)
            },
            url,
            at: 0,
            total: None,
            ranged: Arc::default(),
            reconnects: Arc::default(),
            failures: 0,
            hurried: false,
            number: 0,
            tx,
            broadcast: false,
            title: String::new(),
        };
        let task = tokio::spawn(transfer.run(reply));
        (rx, task)
    }

    /// Bytes the pump queues for a reader that never reads, or that reads what
    /// was queued once and lowers the budget to `then`.
    fn queued_ahead(budget_kib: u32, chunk_kib: usize, then: Option<u32>) -> usize {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let limit = Arc::new(AtomicU32::new(budget_kib));
            let (mut rx, task) = pump(limit.clone(), chunk_kib);
            // Give the pump time to fill whatever it may.
            tokio::time::sleep(Duration::from_millis(200)).await;
            if let Some(then) = then {
                limit.store(then, Ordering::Relaxed);
                for _ in 0..rx.len() {
                    drop(rx.recv().await.unwrap().unwrap());
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            // Held until counted: a dropped chunk gives its budget back and
            // the pump would queue another while this loop still reads.
            let mut held = Vec::new();
            while let Ok(item) = rx.try_recv() {
                held.push(item.unwrap());
            }
            task.abort();
            let mut queued = 0;
            for (chunk, _) in held {
                let size = chunk.len();
                queued += size;
                // As a vector it has all of the block, also what is before it.
                let block = Vec::from(chunk).capacity();
                assert_eq!(block, size, "a chunk keeps the block it came in");
            }
            queued
        })
    }

    /// A server that sends as fast as it can: the byte at each offset is that of
    /// `offset / 1024`. Counts the bytes it got rid of and the requests.
    fn fast_server(runtime: &tokio::runtime::Runtime) -> (Url, Arc<AtomicU64>, Arc<AtomicU64>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const SIZE: u64 = 1 << 30;
        let (sent, requests) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let counted = (sent.clone(), requests.clone());
        let address = runtime.block_on(async move {
            let socket = tokio::net::TcpSocket::new_v4().unwrap();
            // What the server itself holds would be counted as sent.
            socket.set_send_buffer_size(16 * 1024).unwrap();
            socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            let listener = socket.listen(4).unwrap();
            let address = listener.local_addr().unwrap();
            tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    let (sent, requests) = counted.clone();
                    tokio::spawn(async move {
                        let mut request = vec![0; 4096];
                        let n = socket.read(&mut request).await.unwrap();
                        requests.fetch_add(1, Ordering::Relaxed);
                        let request = String::from_utf8_lossy(&request[..n]).to_lowercase();
                        let range = request.split("bytes=").nth(1).unwrap();
                        let mut at: u64 = range.split('-').next().unwrap().parse().unwrap();
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\n\
                             Content-Range: bytes {at}-{}/{SIZE}\r\n\r\n",
                            SIZE - at,
                            SIZE - 1,
                        );
                        socket.write_all(head.as_bytes()).await.unwrap();
                        loop {
                            let left = 1024 - (at % 1024) as usize;
                            let block = [(at / 1024) as u8; 1024];
                            let Ok(n) = socket.write(&block[..left]).await else {
                                return;
                            };
                            at += n as u64;
                            sent.fetch_add(n as u64, Ordering::Relaxed);
                        }
                    });
                }
            });
            address
        });
        let url = Url::parse(&format!("http://{address}/song")).unwrap();
        (url, sent, requests)
    }

    /// A song from there, whose bitrate is known to be low.
    fn song(runtime: &tokio::runtime::Runtime, url: Url) -> HttpStream {
        let fetch = Fetcher {
            read_ahead_kib: Arc::new(READ_AHEAD_MIN_KIB.into()),
            ..fetcher(runtime.handle().clone(), &url)
        };
        HttpStream::open(fetch, url, None, true, Fault::default()).unwrap()
    }

    /// The system kept up to 6 MiB of each song, which no count of the bot's own
    /// memory shows: 436 MiB with 600 of them.
    #[test]
    fn the_system_holds_little_of_a_song_that_a_fast_server_sends() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let songs: Vec<_> = (0..4)
            .map(|_| {
                let (url, sent, _) = fast_server(&runtime);
                let mut stream = song(&runtime, url);
                std::thread::spawn(move || {
                    // What came before the limit is read first: how much that
                    // is depends on the speed of the machine.
                    let (mut taken, mut ahead) = (0, u64::MAX);
                    for _ in 0..128 {
                        stream.read_exact(&mut [0; 128 * 1024]).unwrap();
                        taken += 128 * 1024;
                        std::thread::sleep(PAUSE * 2);
                        ahead = (sent.load(Ordering::Relaxed) - taken) / 1024;
                        if taken >= 4 << 20 && ahead < 1500 {
                            break;
                        }
                    }
                    ahead
                })
            })
            .collect();
        let ahead: Vec<_> = songs.into_iter().map(|song| song.join().unwrap()).collect();
        let little = ahead.iter().all(|kib| *kib < 1500);
        assert!(little, "{ahead:?} KiB of the songs ahead of their readers");
    }

    /// The index of the next song may be long, and its server far.
    #[test]
    fn a_limited_connection_is_left_when_much_is_needed_at_once() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (url, _, requests) = fast_server(&runtime);
        let mut stream = song(&runtime, url);
        let mut read = |from: usize, to: usize| {
            let mut bytes = vec![0; to - from];
            stream.read_exact(&mut bytes).unwrap();
            for (n, byte) in bytes.into_iter().enumerate() {
                assert_eq!(byte, ((from + n) / 1024) as u8, "at {}", from + n);
            }
        };
        // Much at once on a connection without a limit is nothing special.
        read(0, 1 << 20);
        assert_eq!(requests.load(Ordering::Relaxed), 1);
        std::thread::sleep(PAUSE * 4);
        read(1 << 20, 3 << 20);
        assert_eq!(requests.load(Ordering::Relaxed), 2);
        // Not again and again.
        std::thread::sleep(PAUSE * 4);
        read(3 << 20, 5 << 20);
        assert_eq!(requests.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_fast_server_cannot_park_more_than_the_read_ahead_budget() {
        // Regression: read-ahead was bounded in chunks only, and a fast media
        // server gives hyper reads of hundreds of KiB, so 32 queued chunks
        // held megabytes per stream (harness: 14.2 MiB anonymous with two
        // guilds playing, 8.4 with the byte budget).
        let queued = queued_ahead(READ_AHEAD_MAX_KIB, 400, None);
        assert!(queued > 0);
        // A chunk larger than the budget takes all of it: one chunk at most.
        assert!(queued <= 400 * 1024, "{queued} bytes queued ahead");
        // Chunks the size of TLS records fill the budget and no more.
        let queued = queued_ahead(READ_AHEAD_MIN_KIB, 16, None);
        assert_eq!(queued, READ_AHEAD_MIN_KIB as usize * 1024);
        // So do those the size of a segment. 32 chunks were once the most.
        let queued = queued_ahead(READ_AHEAD_MIN_KIB, 1, None);
        assert_eq!(queued, READ_AHEAD_MIN_KIB as usize * 1024);
    }

    /// What was read ahead came in a few large chunks, each of which waited until
    /// there was room for all of it: a silent connection found the music almost
    /// at its end instead of seconds before it.
    #[test]
    fn what_is_read_ahead_does_not_depend_on_the_size_of_the_chunks() {
        for chunk_kib in [16, 64, 100, 400] {
            assert_eq!(queued_ahead(80, chunk_kib, None), 80 * 1024, "{chunk_kib}");
        }
        // The rest after the last whole piece kept all of the chunk: a third of
        // what was read ahead was held twice, and not counted.
        assert_eq!(queued_ahead(96, 24, None), 96 * 1024);
    }

    /// It was filled again for every piece that was read, and a thread woke for
    /// each of them.
    #[test]
    fn a_full_read_ahead_is_filled_again_in_large_steps() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let limit = Arc::new(AtomicU32::new(READ_AHEAD_MAX_KIB));
            let (mut rx, task) = pump(limit, 16);
            let (full, step) = (
                READ_AHEAD_MAX_KIB as usize * 1024 / PIECE,
                64 * 1024 / PIECE,
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(rx.len(), full);
            for left in (full - step + 1..full).rev() {
                drop(rx.recv().await.unwrap().unwrap());
                tokio::time::sleep(Duration::from_millis(5)).await;
                assert_eq!(rx.len(), left);
            }
            drop(rx.recv().await.unwrap().unwrap());
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(rx.len(), full);
            task.abort();
        });
    }

    #[test]
    fn a_chunk_gives_back_room_as_it_is_read() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let budget = Arc::new(Semaphore::new(16));
        let held = budget.clone().try_acquire_many_owned(16).unwrap();
        let mut connection = Connection {
            rx: mpsc::channel(1).1,
            task: runtime.spawn(async {}).abort_handle(),
            next: 0,
            chunk: Bytes::from(vec![7; 16 * 1024]),
            held: Some(held),
        };
        for (read, free) in [(1, 0), (1023, 1), (8 * 1024, 9), (7 * 1024, 16)] {
            connection.chunk.advance(read);
            connection.settle();
            assert_eq!(budget.available_permits(), free, "after {read} more");
        }
    }

    #[test]
    fn a_stream_reads_less_ahead_once_its_bitrate_is_known() {
        let queued = queued_ahead(READ_AHEAD_MAX_KIB, 16, Some(READ_AHEAD_MIN_KIB));
        assert_eq!(queued, READ_AHEAD_MIN_KIB as usize * 1024);

        let url = Url::parse("http://127.0.0.1/track").unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let fetch = fetcher(runtime.handle().clone(), &url);
        let kib = || fetch.read_ahead_kib.load(Ordering::Relaxed);
        fetch.measured(u64::MAX, Duration::from_secs(60));
        fetch.measured(1 << 20, Duration::ZERO);
        assert_eq!(kib(), READ_AHEAD_MAX_KIB);
        // 128 kbit/s for a minute, then a claim that would raise it again.
        fetch.measured(960_000, Duration::from_secs(60));
        assert_eq!(kib(), 110);
        fetch.measured(9_600_000, Duration::from_secs(60));
        assert_eq!(kib(), 110);
    }

    #[test]
    fn a_usual_stream_outlasts_a_silent_connection_and_a_new_one() {
        // YouTube's Opus is at 128 to 160 kbit/s.
        let queued = crate::EngineConfig::default().passthrough_buffer.as_secs();
        for bps in [48_000, 128_000, 160_000] {
            let ahead = read_ahead_kib(Some(bps));
            let bits = u64::from(ahead - refill_kib(ahead)) * 1024 * 8;
            let seconds = bits / u64::from(bps);
            assert!(seconds + queued >= 2 * STALL.as_secs(), "{seconds} s");
        }
    }

    #[test]
    fn a_usual_stream_outlasts_a_source_that_hangs_for_25_seconds() {
        let queued = crate::EngineConfig::default().passthrough_buffer.as_secs();
        for bps in [48_000, 96_000, 128_000] {
            let ahead = read_ahead_kib(Some(bps));
            let bytes = (ahead - refill_kib(ahead)) as usize * 1024 + system_buffer(ahead);
            let seconds = bytes as u64 * 8 / u64::from(bps);
            assert!(seconds + queued >= 25, "{seconds} s at {bps} bit/s");
        }
        assert_eq!(system_buffer(READ_AHEAD_MAX_KIB), SYSTEM_MAX);
    }

    #[test]
    fn read_ahead_covers_seconds_of_audio_within_bounds() {
        assert_eq!(read_ahead_kib(Some(16_000)), READ_AHEAD_MIN_KIB);
        assert_eq!(read_ahead_kib(Some(160_000)), 137);
        assert_eq!(read_ahead_kib(Some(300_000)), READ_AHEAD_MAX_KIB);
        assert_eq!(read_ahead_kib(Some(900_000)), READ_AHEAD_MAX_KIB);
        assert_eq!(read_ahead_kib(None), READ_AHEAD_MAX_KIB);
    }

    #[test]
    fn a_body_in_chunks_larger_than_the_budget_is_read_to_the_end() {
        // Regression: the reader kept a chunk's budget until the next chunk
        // arrived, so a chunk that took the whole budget blocked the next one
        // and playback stalled, then restarted the source over and over.
        use std::io::Write;
        const SIZE: usize = 8 * 1024 * 1024;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.read(&mut [0; 4096]);
            let head =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {SIZE}\r\nConnection: close\r\n\r\n");
            let _ = socket.write_all(head.as_bytes());
            let _ = socket.write_all(&vec![7u8; SIZE]);
        });
        let url = Url::parse(&format!("http://{address}/track")).unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let fetch = fetcher(runtime.handle().clone(), &url);
            let mut stream = HttpStream::open(fetch, url, None, false, Fault::default()).unwrap();
            let mut read = Vec::new();
            let _ = done.send(stream.read_to_end(&mut read).map(|_| read.len()));
        });
        let read = finished
            .recv_timeout(Duration::from_secs(30))
            .expect("the read stalled");
        assert_eq!(read.unwrap(), SIZE);
    }

    /// Reads a track whose first connection goes silent half way and stays
    /// open. Returns how long that took and how many requests it needed.
    fn read_past_a_silence(ranged: bool) -> (Duration, usize) {
        use std::io::Write;
        const SIZE: usize = 64 * 1024;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = requests.clone();
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for mut socket in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let n = socket.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..n]).to_lowercase();
                let first = seen.fetch_add(1, Ordering::SeqCst) == 0;
                let from = request.split("range: bytes=").nth(1);
                let from = from.and_then(|r| r.split('-').next()?.parse().ok());
                let from: usize = from.filter(|_| ranged).unwrap_or(0);
                let head = if ranged {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{SIZE}",
                        SIZE - 1
                    )
                } else {
                    "HTTP/1.1 200 OK".to_owned()
                };
                let length = SIZE - from;
                let head = format!("{head}\r\nContent-Length: {length}\r\n\r\n");
                let _ = socket.write_all(head.as_bytes());
                let sent = if first { SIZE / 2 } else { length };
                let _ = socket.write_all(&vec![7u8; sent]);
                if first {
                    // The rest comes in the end, as after a retransmission.
                    let mut late = socket.try_clone().unwrap();
                    std::thread::spawn(move || {
                        std::thread::sleep(STALL + Duration::from_secs(2));
                        let _ = late.write_all(&vec![7u8; SIZE - sent]);
                    });
                }
                open.push(socket);
            }
        });
        let url = Url::parse(&format!("http://{address}/track")).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let fetch = Fetcher {
            read_timeout: Duration::from_secs(15),
            max_retries: 5,
            ..fetcher(runtime.handle().clone(), &url)
        };
        let start = Instant::now();
        let mut stream = HttpStream::open(fetch, url, None, true, Fault::default()).unwrap();
        let mut read = Vec::new();
        stream.read_to_end(&mut read).unwrap();
        assert_eq!(read.len(), SIZE);
        (start.elapsed(), requests.load(Ordering::SeqCst))
    }

    #[test]
    fn a_connection_that_goes_silent_is_replaced_before_the_music_runs_out() {
        // A server waits up to 12.8 s before it sends a lost segment again,
        // which is longer than what is read ahead.
        let (took, requests) = read_past_a_silence(true);
        assert_eq!(requests, 2);
        assert!(took < STALL + Duration::from_secs(1), "{took:?}");
        let ahead = crate::EngineConfig::default().passthrough_buffer;
        assert!(ahead + Duration::from_secs(READ_AHEAD_SECONDS) >= STALL * 2);
    }

    /// Serves a resource in ranges, and never answers the requests of `silent`,
    /// counted from 0. Returns how long reading all of it through `read` took.
    fn read_past_no_answer(
        silent: std::ops::Range<usize>,
        piece: Option<u64>,
        read: impl FnOnce(Fetcher, Url, usize),
    ) -> Duration {
        use std::io::Write;
        const SIZE: usize = 64 * 1024;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let (requests, silent) = (requests.clone(), silent.clone());
                std::thread::spawn(move || {
                    let mut request = [0; 4096];
                    while let Ok(n @ 1..) = socket.read(&mut request) {
                        if silent.contains(&requests.fetch_add(1, Ordering::SeqCst)) {
                            // Open, and not another word.
                            std::thread::sleep(Duration::from_secs(60));
                            return;
                        }
                        let text = String::from_utf8_lossy(&request[..n]).to_lowercase();
                        let range = text.split("range: bytes=").nth(1).unwrap_or("0-");
                        let mut ends = range.split(['-', '\r']).map(|n| n.parse().ok());
                        let from: usize = ends.next().flatten().unwrap_or(0);
                        let last = ends.next().flatten().unwrap_or(SIZE - 1).min(SIZE - 1);
                        let length = last + 1 - from;
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{last}/{SIZE}\r\nContent-Length: {length}\r\n\r\n"
                        );
                        let _ = socket.write_all(head.as_bytes());
                        let _ = socket.write_all(&vec![7u8; length]);
                    }
                });
            }
        });
        let url = Url::parse(&format!("http://{address}/track")).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let fetch = Fetcher {
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(15),
            max_retries: 5,
            piece,
            ..fetcher(runtime.handle().clone(), &url)
        };
        let start = Instant::now();
        let apart = fetch.apart.clone();
        read(fetch, url, SIZE);
        // HTTP/2 would have asked again on the connection that is silent.
        assert!(apart.get().is_some());
        start.elapsed()
    }

    /// The next piece of a song was waited for longer than what is read ahead.
    #[test]
    fn an_answer_that_does_not_come_is_asked_for_again_before_the_music_runs_out() {
        for silent in [1..2, 1..3] {
            let took = read_past_no_answer(silent, Some(32 * 1024), |fetch, url, size| {
                let mut stream =
                    HttpStream::open(fetch, url, None, true, Fault::default()).unwrap();
                let mut read = Vec::new();
                stream.read_to_end(&mut read).unwrap();
                assert_eq!(read.len(), size);
            });
            assert!(took < Duration::from_secs(READ_AHEAD_SECONDS), "{took:?}");
        }
    }

    #[test]
    fn a_segment_fetched_ahead_is_asked_for_again_in_time() {
        let took = read_past_no_answer(0..2, None, |fetch, url, size| {
            let resource = crate::hls::Resource { url, range: None };
            let handle = fetch.handle.clone();
            let ahead = fetch.get_all_ahead(&resource, 1 << 20);
            assert_eq!(handle.block_on(ahead).unwrap().0.bytes.len(), size);
        });
        assert!(took < STALL * 2 + Duration::from_secs(1), "{took:?}");
    }

    #[test]
    fn a_silent_server_that_cannot_resume_is_waited_for() {
        // It would send everything from the start again.
        assert_eq!(read_past_a_silence(false).1, 1);
    }

    #[test]
    fn large_bodies_share_one_budget() {
        let budget = Arc::new(Semaphore::new(3));
        let fill = |body: &mut Body, bytes: usize| {
            body.grow(bytes, &budget)?;
            body.bytes.resize(body.bytes.len() + bytes, 0);
            Ok::<_, AudioError>(())
        };
        // A segment of ordinary audio costs nothing.
        let (mut small, mut first, mut second) = <(Body, Body, Body)>::default();
        fill(&mut small, FREE_BODY).unwrap();
        assert_eq!(budget.available_permits(), 3);
        for _ in 0..3 {
            fill(&mut first, FREE_BODY).unwrap();
        }
        assert_eq!(budget.available_permits(), 1);
        assert!(fill(&mut second, 3 * FREE_BODY).is_err());
        // Kept by whatever its bytes were copied into, until that is emptied.
        small.charge(first);
        assert_eq!(budget.available_permits(), 1);
        small.clear();
        fill(&mut second, 3 * FREE_BODY).unwrap();
        drop(second);
        assert_eq!(budget.available_permits(), 3);
    }

    #[test]
    fn a_body_that_only_drips_is_given_up() {
        // Regression: every byte restarted the timeout, so a server could
        // hold a decode thread and a stream slot for as long as it liked.
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.read(&mut [0; 4096]);
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 400\r\n\r\n");
            for _ in 0..400 {
                if socket.write_all(b"x").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let url = Url::parse(&format!("http://{address}/segment")).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let fetch = Fetcher {
            read_timeout: Duration::from_millis(300),
            ..fetcher(runtime.handle().clone(), &url)
        };
        let result = fetch.get_all(&url, None, 1024);
        assert!(matches!(result, Err(AudioError::Network(_))));
    }

    #[test]
    fn a_range_longer_than_the_limit_is_refused() {
        // Regression: the range check ran before the limit check and returned
        // up to the range length.
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let url = serve(&[7; 64]);
        let fetch = fetcher(runtime.handle().clone(), &url);
        let result = fetch.get_all(&url, Some((0, 64)), 16);
        assert!(
            matches!(result, Err(AudioError::Unsupported(_))),
            "{:?}",
            result.map(|(body, _)| body.bytes.len())
        );
    }
}
