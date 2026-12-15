//! Guarded HTTP delivery: a blocking `Read + Seek` view of one remote resource,
//! driven from a decode thread, with bounded read-ahead and resumption.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use bytes::{Buf, Bytes};
use reqwest::header::{
    ACCEPT_ENCODING, ACCEPT_RANGES, AUTHORIZATION, CONTENT_LENGTH, CONTENT_RANGE, COOKIE,
    HeaderMap, HeaderName, HeaderValue, RANGE, TRANSFER_ENCODING,
};
use reqwest::{StatusCode, Url, Version};
use symphonia::core::io::MediaSource as SymphoniaSource;
use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use crate::error::{AudioError, Fault};

/// Response chunks buffered ahead of the demuxer.
const READ_AHEAD_CHUNKS: usize = 32;
/// Seconds of audio buffered ahead of the demuxer when the bitrate is known.
/// The pipeline queues more audio after the demuxer, and a reconnect takes well
/// under a second, so this rides out network hiccups with room to spare.
const READ_AHEAD_SECONDS: u64 = 6;
/// Bounds of the read-ahead, in KiB. A limit in chunks alone let a fast server
/// park whole tracks in memory; the upper bound is also the budget of a source
/// of unknown bitrate. A chunk larger than the budget takes all of it.
const READ_AHEAD_MIN_KIB: u32 = 64;
const READ_AHEAD_MAX_KIB: u32 = 256;

/// Read-ahead budget in KiB for a source of `bitrate_bps`.
pub(crate) fn read_ahead_kib(bitrate_bps: Option<u32>) -> u32 {
    bitrate_bps.map_or(READ_AHEAD_MAX_KIB, |bps| {
        let kib = u64::from(bps) * READ_AHEAD_SECONDS / 8 / 1024;
        u32::try_from(kib)
            .unwrap_or(READ_AHEAD_MAX_KIB)
            .clamp(READ_AHEAD_MIN_KIB, READ_AHEAD_MAX_KIB)
    })
}
/// Forward gaps up to this size are skipped on the open connection.
const SKIP_LIMIT: u64 = 256 * 1024;
/// Leading bytes retained so format detection can rewind without reconnecting.
const HEAD_LIMIT: usize = 16 * 1024;
const MAX_TOTAL_RECONNECTS: u64 = 128;

#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub reconnects: AtomicU64,
    pub bytes: AtomicU64,
}

/// Request context shared by every fetch of one media source.
#[derive(Clone)]
pub(crate) struct Fetcher {
    pub client: reqwest::Client,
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
    /// From `read_ahead_kib`.
    pub read_ahead_kib: u32,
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
    /// Runs a future from the decode thread, abandoning it on cancellation.
    pub fn block_on<T>(&self, future: impl Future<Output = T>) -> Result<T, AudioError> {
        self.handle.block_on(async {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => Err(AudioError::Stopped),
                value = future => Ok(value),
            }
        })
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
    ) -> Result<reqwest::Response, AudioError> {
        self.check_expiry()?;
        resonare::net::validate_url(url, self.allow_private)
            .map_err(|e| AudioError::Blocked(e.to_string()))?;
        let mut headers = self.headers.clone();
        if url.origin() != self.origin {
            headers.remove(AUTHORIZATION);
            headers.remove(COOKIE);
        }
        // Byte offsets must refer to the stored representation.
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        if let Some((first, last)) = range {
            let value = match last {
                Some(last) => format!("bytes={first}-{last}"),
                None => format!("bytes={first}-"),
            };
            if let Ok(value) = HeaderValue::from_str(&value) {
                headers.insert(RANGE, value);
            }
        }
        let request = self.client.get(url.clone()).headers(headers).send();
        let response = tokio::time::timeout(self.connect_timeout, request)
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

    /// Sleeps before retry number `attempt` (from 1).
    pub fn backoff(&self, attempt: u32) -> Result<(), AudioError> {
        let delay = self
            .retry_backoff
            .saturating_mul(1 << attempt.saturating_sub(1).min(5));
        // The timer must be created inside the runtime, not on this thread.
        self.block_on(async { tokio::time::sleep(delay).await })?;
        self.counters.reconnects.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Fetches a whole bounded resource (playlist or segment) with retries.
    /// `range` is `(offset, length)`.
    pub fn get_all(
        &self,
        url: &Url,
        range: Option<(u64, u64)>,
        limit: usize,
    ) -> Result<(Vec<u8>, Url), AudioError> {
        let mut attempt = 0;
        loop {
            let result = self.block_on(self.get_once(url, range, limit))?;
            match result {
                Err(e) if e.is_transient() && attempt < self.max_retries => {
                    attempt += 1;
                    self.backoff(attempt)?;
                }
                other => return other,
            }
        }
    }

    /// Single attempt at a whole resource, for read-ahead tasks.
    pub async fn get_all_once(
        &self,
        resource: &crate::hls::Resource,
        limit: usize,
    ) -> Result<(Vec<u8>, Url), AudioError> {
        self.get_once(&resource.url, resource.range, limit).await
    }

    async fn get_once(
        &self,
        url: &Url,
        range: Option<(u64, u64)>,
        limit: usize,
    ) -> Result<(Vec<u8>, Url), AudioError> {
        let wanted = range.map(|(offset, len)| (offset, Some(offset + len.saturating_sub(1))));
        let mut response = self.send(url, wanted).await?;
        let final_url = response.url().clone();
        let too_big = || AudioError::Unsupported(format!("resource larger than {limit} bytes"));
        // A server that ignores `Range` returns the whole resource.
        let mut skip = match range {
            Some((offset, _)) if response.status() == StatusCode::OK => offset,
            _ => 0,
        };
        let expected = response.content_length();
        if skip == 0 && expected.is_some_and(|len| len > limit as u64) {
            return Err(too_big());
        }
        let mut body = Vec::with_capacity(expected.map_or(0, |len| len.min(limit as u64) as usize));
        loop {
            let chunk = tokio::time::timeout(self.read_timeout, response.chunk())
                .await
                .map_err(|_| AudioError::Network("read timed out".into()))?
                .map_err(network_error)?;
            let Some(mut chunk) = chunk else { break };
            self.counters
                .bytes
                .fetch_add(chunk.len() as u64, Ordering::Relaxed);
            let drop = (skip.min(chunk.len() as u64)) as usize;
            chunk.advance(drop);
            skip -= drop as u64;
            // Decide how much belongs to us and that it fits, then append.
            let take = match range {
                Some((_, len)) => (len - body.len() as u64).min(chunk.len() as u64) as usize,
                None => chunk.len(),
            };
            if take > limit - body.len() {
                return Err(too_big());
            }
            body.extend_from_slice(&chunk[..take]);
            if range.is_some_and(|(_, len)| body.len() as u64 >= len) {
                break;
            }
        }
        if let Some((offset, len)) = range
            && (body.len() as u64) < len
        {
            return Err(AudioError::Truncated {
                received: offset + body.len() as u64,
                expected: Some(offset + len),
            });
        }
        Ok((body, final_url))
    }
}

/// An open response being pumped into a bounded channel.
/// A chunk and its share of the read-ahead budget, returned when dropped.
type Chunk = (Bytes, OwnedSemaphorePermit);

struct Connection {
    rx: mpsc::Receiver<Result<Chunk, AudioError>>,
    task: AbortHandle,
    /// Absolute offset of the first byte of `chunk`.
    next: u64,
    chunk: Bytes,
    /// Budget held by `chunk`.
    held: Option<OwnedSemaphorePermit>,
    /// Exclusive end of the range this response covers, when announced.
    end: Option<u64>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn pump(
    mut response: reqwest::Response,
    tx: mpsc::Sender<Result<Chunk, AudioError>>,
    read_timeout: Duration,
    budget_kib: u32,
) {
    let budget = Arc::new(Semaphore::new(budget_kib as usize));
    loop {
        let item = match tokio::time::timeout(read_timeout, response.chunk()).await {
            Err(_) => Err(AudioError::Network("read timed out".into())),
            Ok(Err(e)) => Err(network_error(e)),
            Ok(Ok(Some(chunk))) => {
                let kib = u32::try_from(chunk.len().div_ceil(1024))
                    .unwrap_or(budget_kib)
                    .clamp(1, budget_kib);
                // Backpressure in bytes: waits while the demuxer is behind.
                let Ok(permit) = budget.clone().acquire_many_owned(kib).await else {
                    return;
                };
                Ok((chunk, permit))
            }
            Ok(Ok(None)) => return,
        };
        let failed = item.is_err();
        // Backpressure: waits while the demuxer is behind.
        if tx.send(item).await.is_err() || failed {
            return;
        }
    }
}

struct Opened {
    connection: Connection,
    total: Option<u64>,
    ranged: bool,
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

pub(crate) struct HttpStream {
    fetch: Fetcher,
    url: Url,
    pos: u64,
    total: Option<u64>,
    hint: Option<u64>,
    ranged: bool,
    connection: Option<Connection>,
    head: Vec<u8>,
    failures: u32,
    reconnects: u64,
    /// Set while a demuxer must treat the stream as unseekable during probing.
    hide_seek: Arc<AtomicBool>,
    seek_allowed: bool,
    fault: Fault,
}

impl HttpStream {
    pub fn open(
        fetch: Fetcher,
        url: Url,
        length_hint: Option<u64>,
        seek_allowed: bool,
        fault: Fault,
    ) -> Result<Self, AudioError> {
        let mut stream = Self {
            fetch,
            url,
            pos: 0,
            total: None,
            hint: length_hint,
            ranged: false,
            connection: None,
            head: Vec::new(),
            failures: 0,
            reconnects: 0,
            hide_seek: Arc::new(AtomicBool::new(false)),
            seek_allowed,
            fault,
        };
        stream.connect_with_retry(0)?;
        Ok(stream)
    }

    pub fn seek_hider(&self) -> Arc<AtomicBool> {
        self.hide_seek.clone()
    }

    /// Whether range requests work, independent of the temporary hiding.
    pub fn supports_ranges(&self) -> bool {
        self.seek_allowed && self.ranged && self.total.is_some()
    }

    async fn request(&self, offset: u64) -> Result<Opened, AudioError> {
        let response = self.fetch.send(&self.url, Some((offset, None))).await?;
        let headers = response.headers();
        let text = |name| {
            headers
                .get(name)
                .and_then(|v: &HeaderValue| v.to_str().ok())
        };
        let (start, end, total, ranged) = if response.status() == StatusCode::PARTIAL_CONTENT {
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
            let total = length.or(if close_delimited { self.hint } else { None });
            (0, length, total, accepts && offset == 0)
        };
        let (tx, rx) = mpsc::channel(READ_AHEAD_CHUNKS);
        let task = self
            .fetch
            .handle
            .spawn(pump(
                response,
                tx,
                self.fetch.read_timeout,
                self.fetch.read_ahead_kib,
            ))
            .abort_handle();
        Ok(Opened {
            connection: Connection {
                rx,
                task,
                next: start,
                chunk: Bytes::new(),
                held: None,
                end,
            },
            total,
            ranged,
        })
    }

    fn connect_once(&mut self, offset: u64) -> Result<(), AudioError> {
        self.connection = None;
        let opened = self.fetch.block_on(self.request(offset))??;
        if let (Some(known), Some(now)) = (self.total, opened.total)
            && known != now
        {
            return Err(AudioError::Network("resource length changed".into()));
        }
        self.total = self.total.or(opened.total);
        if offset == 0 {
            self.ranged = opened.ranged;
        } else if opened.connection.next != offset {
            // The range was ignored: skip forward from the start instead.
            self.ranged = false;
        }
        self.connection = Some(opened.connection);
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
        self.reconnects += 1;
        if !error.is_transient()
            || self.failures > self.fetch.max_retries
            || self.reconnects > MAX_TOTAL_RECONNECTS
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
                c.next <= self.pos && (!self.ranged || self.pos - c.next <= SKIP_LIMIT)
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
                    continue;
                }
                let n = buf.len().min(connection.chunk.len());
                connection.chunk.copy_to_slice(&mut buf[..n]);
                connection.next += n as u64;
                self.pos += n as u64;
                self.failures = 0;
                return Ok(n);
            }
            let received = connection.next;
            let range_end = connection.end;
            // The chunk is used up: its budget goes back before the next one
            // is awaited, or a chunk as large as the budget would block it.
            connection.held = None;
            match self.fetch.block_on(connection.rx.recv())? {
                Some(Ok((chunk, permit))) => {
                    self.fetch
                        .counters
                        .bytes
                        .fetch_add(chunk.len() as u64, Ordering::Relaxed);
                    connection.chunk = chunk;
                    connection.held = Some(permit);
                }
                // A body that breaks off early is a truncation, however
                // the transport words it.
                Some(Err(e)) => match self.total {
                    Some(total) if received < total => {
                        tracing::debug!(error = %e, "media body broke off");
                        self.retry(AudioError::Truncated {
                            received,
                            expected: Some(total),
                        })?
                    }
                    _ => self.retry(e)?,
                },
                None => match self.total {
                    // The server delivered the whole of a partial range.
                    Some(total) if received < total && range_end == Some(received) => {
                        self.connection = None;
                    }
                    // Premature end: never report it as end-of-stream.
                    Some(total) if received < total => self.retry(AudioError::Truncated {
                        received,
                        expected: Some(total),
                    })?,
                    _ => return Ok(0),
                },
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
            return Ok(n);
        }
        let n = self.read_remote(buf).map_err(|e| self.fault.set(e))?;
        if pos == self.head.len() && pos < HEAD_LIMIT {
            let keep = n.min(HEAD_LIMIT - pos);
            self.head.extend_from_slice(&buf[..keep]);
        }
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
        !self.hide_seek.load(Ordering::Relaxed) && self.supports_ranges()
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

    /// Bytes the pump queues for a reader that never reads.
    fn queued_ahead(budget_kib: u32, chunk_kib: usize) -> usize {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let chunks =
                (0..64).map(move |_| Ok::<_, io::Error>(Bytes::from(vec![7u8; chunk_kib * 1024])));
            let body = reqwest::Body::wrap_stream(futures_util::stream::iter(chunks));
            let response = reqwest::Response::from(http::Response::new(body));
            let (tx, mut rx) = mpsc::channel(READ_AHEAD_CHUNKS);
            let task = tokio::spawn(pump(response, tx, Duration::from_secs(5), budget_kib));
            // Give the pump time to fill whatever it may.
            tokio::time::sleep(Duration::from_millis(200)).await;
            // Held until counted: a dropped chunk gives its budget back and
            // the pump would queue another while this loop still reads.
            let mut held = Vec::new();
            while let Ok(item) = rx.try_recv() {
                held.push(item.unwrap());
            }
            task.abort();
            held.iter().map(|(chunk, _)| chunk.len()).sum()
        })
    }

    #[test]
    fn a_fast_server_cannot_park_more_than_the_read_ahead_budget() {
        // Regression: read-ahead was bounded in chunks only, and a fast media
        // server gives hyper reads of hundreds of KiB, so 32 queued chunks
        // held megabytes per stream (harness: 14.2 MiB anonymous with two
        // guilds playing, 8.4 with the byte budget).
        let queued = queued_ahead(READ_AHEAD_MAX_KIB, 400);
        assert!(queued > 0);
        // A chunk larger than the budget takes all of it: one chunk at most.
        assert!(queued <= 400 * 1024, "{queued} bytes queued ahead");
        // Chunks the size of TLS records fill the budget and no more.
        let queued = queued_ahead(READ_AHEAD_MIN_KIB, 16);
        assert_eq!(queued, READ_AHEAD_MIN_KIB as usize * 1024);
    }

    #[test]
    fn read_ahead_covers_seconds_of_audio_within_bounds() {
        // YouTube's Opus at 128 and 160 kbit/s: six seconds.
        assert_eq!(read_ahead_kib(Some(128_000)), 93);
        assert_eq!(read_ahead_kib(Some(160_000)), 117);
        assert_eq!(read_ahead_kib(Some(48_000)), READ_AHEAD_MIN_KIB);
        assert_eq!(read_ahead_kib(Some(1_411_200)), READ_AHEAD_MAX_KIB);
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
            let fetch = Fetcher {
                client: resonare::net::guarded_client_builder(true).build().unwrap(),
                handle: runtime.handle().clone(),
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
                read_ahead_kib: READ_AHEAD_MAX_KIB,
            };
            let mut stream = HttpStream::open(fetch, url, None, false, Fault::default()).unwrap();
            let mut read = Vec::new();
            let _ = done.send(stream.read_to_end(&mut read).map(|_| read.len()));
        });
        let read = finished
            .recv_timeout(Duration::from_secs(30))
            .expect("the read stalled");
        assert_eq!(read.unwrap(), SIZE);
    }

    #[test]
    fn a_range_longer_than_the_limit_is_refused() {
        // Regression: the range check ran before the limit check and returned
        // up to the range length.
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let url = serve(&[7; 64]);
        let fetch = Fetcher {
            client: resonare::net::guarded_client_builder(true).build().unwrap(),
            handle: runtime.handle().clone(),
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
            read_ahead_kib: READ_AHEAD_MAX_KIB,
        };
        let result = fetch.get_all(&url, Some((0, 64)), 16);
        assert!(
            matches!(result, Err(AudioError::Unsupported(_))),
            "{:?}",
            result.map(|(body, _)| body.len())
        );
    }
}
