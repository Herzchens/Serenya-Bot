//! HLS delivery: playlists and segments presented as one continuous,
//! forward-only elementary or fragmented-MP4 stream.

mod kind;
mod playlist;
mod ts;

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use aes::Aes128;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit};
use reqwest::Url;
use symphonia::core::io::MediaSource as SymphoniaSource;
use tokio::task::JoinHandle;

use self::kind::Kind;
pub(crate) use self::playlist::Resource;
use self::playlist::{Init, Key, MediaPlaylist, Playlist, Segment};
use self::ts::TsDemuxer;
use crate::error::{AudioError, Fault};
use crate::http::{Body, Fetcher};

const MAX_PLAYLIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_SEGMENT_BYTES: usize = 32 * 1024 * 1024;
/// A live stream starts this many segments behind its edge.
const LIVE_EDGE_SEGMENTS: usize = 3;
const KEY_BYTES: usize = 16;
const MIN_STALL: Duration = Duration::from_secs(15);
/// The playlist names its segment length, and so how long a live stream may
/// have nothing new. This is the most that is believed.
const MAX_STALL: Duration = Duration::from_secs(120);
/// Segments without any audio, one after the other, before giving up.
const MAX_SILENT_SEGMENTS: u32 = 10;

/// How long a live playlist may stay as it is.
fn stall_after(target: Duration) -> Duration {
    target.saturating_mul(3).clamp(MIN_STALL, MAX_STALL)
}

/// A resolved media playlist, reusable across seeks.
#[derive(Debug, Clone)]
pub(crate) struct HlsSource {
    url: Url,
    media: Arc<MediaPlaylist>,
}

impl HlsSource {
    pub fn load(fetch: &Fetcher, url: &Url) -> Result<Self, AudioError> {
        let mut url = url.clone();
        // At most master -> media.
        for _ in 0..3 {
            let (playlist, final_url) = fetch_playlist(fetch, &url)?;
            match playlist {
                Playlist::Master(next) => url = next,
                Playlist::Media(media) => {
                    if media.segments.is_empty() && media.ended {
                        return Err(AudioError::Unsupported("empty HLS playlist".into()));
                    }
                    return Ok(Self {
                        url: final_url,
                        media: Arc::new(media),
                    });
                }
            }
        }
        Err(AudioError::Unsupported("nested master playlists".into()))
    }

    pub fn is_live(&self) -> bool {
        !self.media.ended
    }

    pub fn duration(&self) -> Option<Duration> {
        let total: f64 = self.media.segments.iter().map(|s| s.duration).sum();
        self.media
            .ended
            .then(|| Duration::try_from_secs_f64(total).ok())
            .flatten()
    }

    /// Segment containing `at` and the time at which it starts.
    pub fn locate(&self, at: Duration) -> (usize, Duration) {
        let mut start = 0.0;
        let mut index = 0;
        while let Some(segment) = self.media.segments.get(index) {
            // A segment may claim to last no time at all.
            let at = at.as_secs_f64();
            if index + 1 == self.media.segments.len()
                || at < start + segment.duration
                || at <= start
            {
                break;
            }
            start += segment.duration;
            index += 1;
        }
        (
            index,
            Duration::try_from_secs_f64(start).unwrap_or_default(),
        )
    }
}

fn fetch_playlist(fetch: &Fetcher, url: &Url) -> Result<(Playlist, Url), AudioError> {
    let (body, final_url) = fetch.get_all(url, None, MAX_PLAYLIST_BYTES)?;
    let mut playlist = playlist::parse(&String::from_utf8_lossy(&body.bytes), &final_url)?;
    drop(body);
    if let Playlist::Media(media) = &mut playlist {
        media.charged = fetch.charge(media.weight())?.map(Arc::new);
    }
    Ok((playlist, final_url))
}

fn decrypt(key: [u8; 16], iv: [u8; 16], mut data: Vec<u8>) -> Result<Vec<u8>, AudioError> {
    let plain = cbc::Decryptor::<Aes128>::new(&key.into(), &iv.into())
        .decrypt_padded::<Pkcs7>(&mut data)
        .map_err(|_| AudioError::Unsupported("HLS segment does not decrypt".into()))?
        .len();
    data.truncate(plain);
    Ok(data)
}

type Prefetch = JoinHandle<Result<(Body, Url), AudioError>>;

pub(crate) struct HlsStream {
    fetch: Fetcher,
    url: Url,
    media: Arc<MediaPlaylist>,
    next_sequence: u64,
    buffer: Body,
    cursor: usize,
    /// Segments in a row that held no audio.
    silent: u32,
    demuxer: TsDemuxer,
    init: Option<Arc<Init>>,
    /// What the last segment held, as far as that was to be seen.
    kind: Option<Kind>,
    /// The buffer holds audio of another kind, which takes another demuxer.
    /// Until there is one, this is the end.
    cut: bool,
    /// The last key fetched, by address.
    key: Option<(Url, [u8; 16])>,
    prefetch: Option<(Resource, Prefetch)>,
    last_progress: Instant,
    fault: Fault,
}

impl Drop for HlsStream {
    fn drop(&mut self) {
        if let Some((_, task)) = self.prefetch.take() {
            task.abort();
        }
    }
}

impl HlsStream {
    /// Opens at segment `index` (ignored for live streams) and loads it.
    pub fn open(
        fetch: Fetcher,
        source: &HlsSource,
        index: usize,
        fault: Fault,
    ) -> Result<Self, AudioError> {
        let segments = &source.media.segments;
        let index = if source.is_live() {
            segments.len().saturating_sub(LIVE_EDGE_SEGMENTS)
        } else {
            index
        };
        let mut stream = Self {
            fetch,
            url: source.url.clone(),
            next_sequence: segments.get(index).map_or(0, |s| s.sequence),
            media: source.media.clone(),
            buffer: Body::default(),
            cursor: 0,
            silent: 0,
            demuxer: TsDemuxer::default(),
            init: None,
            kind: None,
            cut: false,
            key: None,
            prefetch: None,
            last_progress: Instant::now(),
            fault,
        };
        while stream.buffer.bytes.is_empty() {
            if !stream.advance()? {
                return Err(AudioError::Unsupported("HLS stream has no audio".into()));
            }
        }
        Ok(stream)
    }

    /// Container hint for the demuxer, from the buffered first segment.
    pub fn extension(&self) -> &'static str {
        let buffer = &self.buffer.bytes;
        if self.init.is_some() {
            "mp4"
        } else if buffer.len() > 1 && buffer[0] == 0xff && buffer[1] & 0xf6 == 0xf0 {
            "aac"
        } else {
            "mp3"
        }
    }

    fn pending_segment(&mut self) -> Option<Segment> {
        let next = self.next_sequence;
        let found = self.media.segments.iter().find(|s| s.sequence >= next)?;
        Some(found.clone())
    }

    /// Reloads a live playlist until it has something new.
    fn refresh(&mut self) -> Result<Option<Segment>, AudioError> {
        loop {
            while let Some(segment) = self.pending_segment() {
                if !segment.advert {
                    return Ok(Some(segment));
                }
                self.next_sequence = segment.sequence + 1;
                self.last_progress = Instant::now();
            }
            if self.media.ended {
                return Ok(None);
            }
            let target =
                Duration::try_from_secs_f64(self.media.target_duration).unwrap_or_default();
            if self.last_progress.elapsed() > stall_after(target) {
                return Err(AudioError::Network("live playlist stalled".into()));
            }
            let pause = (target / 2).clamp(Duration::from_millis(250), Duration::from_secs(10));
            self.fetch
                .block_on(async { tokio::time::sleep(pause).await })?;
            match fetch_playlist(&self.fetch, &self.url)? {
                (Playlist::Media(media), url) => {
                    self.media = Arc::new(media);
                    self.url = url;
                }
                (Playlist::Master(_), _) => {
                    return Err(AudioError::Unsupported("playlist changed type".into()));
                }
            }
        }
    }

    fn download(&mut self, resource: &Resource) -> Result<Body, AudioError> {
        if let Some((wanted, task)) = self.prefetch.take() {
            if wanted == *resource {
                if let Ok(Ok((body, _))) = self.fetch.block_on(task)? {
                    return Ok(body);
                }
                // Retry synchronously so the error is classified once.
            } else {
                task.abort();
            }
        }
        let (body, _) = self
            .fetch
            .get_all(&resource.url, resource.range, MAX_SEGMENT_BYTES)?;
        Ok(body)
    }

    fn decrypt(&mut self, key: &Key, sequence: u64, data: Vec<u8>) -> Result<Vec<u8>, AudioError> {
        let secret = match &self.key {
            Some((url, secret)) if *url == key.url => *secret,
            _ => {
                let (body, _) = self.fetch.get_all(&key.url, None, KEY_BYTES)?;
                let secret = <[u8; KEY_BYTES]>::try_from(body.bytes)
                    .map_err(|_| AudioError::Unsupported("HLS key of the wrong size".into()))?;
                self.key = Some((key.url.clone(), secret));
                secret
            }
        };
        let iv = key.iv.unwrap_or_else(|| u128::from(sequence).to_be_bytes());
        decrypt(secret, iv, data)
    }

    fn prefetch_next(&mut self) {
        let Some(segment) = self.pending_segment().filter(|s| !s.advert) else {
            return;
        };
        let resource = segment.resource;
        let fetch = self.fetch.clone();
        let wanted = resource.clone();
        let task = self.fetch.handle.spawn(async move {
            tokio::select! {
                () = fetch.cancel.cancelled() => Err(AudioError::Stopped),
                result = fetch.get_all_ahead(&wanted, MAX_SEGMENT_BYTES) => result,
            }
        });
        self.prefetch = Some((resource, task));
    }

    /// Loads the next segment into the buffer. `false` at the end of a stream.
    fn advance(&mut self) -> Result<bool, AudioError> {
        // All of it was read; what it held is not kept while waiting.
        self.buffer.clear();
        self.cursor = 0;
        let (segment, body, data) = loop {
            let Some(segment) = self.refresh()? else {
                return Ok(false);
            };
            self.next_sequence = segment.sequence + 1;
            match self.download(&segment.resource) {
                Ok(mut body) => {
                    let mut data = std::mem::take(&mut body.bytes);
                    if let Some(key) = &segment.key {
                        data = self.decrypt(key, segment.sequence, data)?;
                    }
                    break (segment, body, data);
                }
                // A live segment can leave the window before it is fetched.
                Err(AudioError::HttpStatus(404)) if !self.media.ended => continue,
                Err(e) => return Err(e),
            }
        };
        self.buffer.charge(body);
        if let Some(init) = &segment.init {
            if self.init.as_ref() != Some(init) {
                let mut body = self.download(&init.resource)?;
                let mut head = std::mem::take(&mut body.bytes);
                if let Some(key) = &init.key {
                    head = self.decrypt(key, segment.sequence, head)?;
                }
                self.buffer.charge(body);
                self.buffer.bytes.append(&mut head);
                self.init = Some(init.clone());
            }
            self.buffer.bytes.extend_from_slice(&data);
        } else if ts::is_transport_stream(&data) {
            self.demuxer.demux(&data, &mut self.buffer.bytes)?;
        } else {
            let audio = ts::strip_id3(&data);
            if audio.len() >= 8 && matches!(&audio[4..8], b"ftyp" | b"styp" | b"moof") {
                return Err(AudioError::Unsupported(
                    "fragmented MP4 segments without EXT-X-MAP".into(),
                ));
            }
            self.buffer.bytes.extend_from_slice(audio);
        }
        let kind = match &segment.init {
            Some(init) => Some(Kind::Mp4(init.clone())),
            None => {
                self.init = None;
                Kind::of(&self.buffer.bytes)
            }
        };
        if kind.is_some() && self.kind != kind {
            self.cut = self.kind.is_some();
            self.kind = kind;
        }
        if self.buffer.bytes.is_empty() {
            self.silent += 1;
            if self.silent >= MAX_SILENT_SEGMENTS {
                return Err(AudioError::Unsupported("HLS stream has no audio".into()));
            }
        } else {
            self.silent = 0;
        }
        self.last_progress = Instant::now();
        self.prefetch_next();
        Ok(true)
    }
}

/// The stream as one demuxer after the other reads it, each to the end of what
/// is of one kind.
pub(crate) struct HlsPart(Arc<Mutex<HlsStream>>);

/// The stream behind an [`HlsPart`], for as long as somebody reads that.
pub(crate) type HlsRest = Weak<Mutex<HlsStream>>;

impl HlsPart {
    pub fn first(stream: HlsStream) -> (Self, HlsRest) {
        let stream = Arc::new(Mutex::new(stream));
        let rest = Arc::downgrade(&stream);
        (Self(stream), rest)
    }

    /// What follows a part that was read to its end, and its container.
    pub fn after(rest: &HlsRest) -> Option<(Self, &'static str, Fault)> {
        let stream = rest.upgrade()?;
        let mut open = stream.lock().unwrap_or_else(PoisonError::into_inner);
        if !std::mem::take(&mut open.cut) {
            return None;
        }
        let (kind, fault) = (open.extension(), open.fault.clone());
        drop(open);
        Some((Self(stream), kind, fault))
    }
}

impl Read for HlsPart {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut stream = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        stream.read(buf)
    }
}

impl Read for HlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.fault.check().map_err(|e| self.fault.set(e))?;
        while self.cursor >= self.buffer.bytes.len() && !self.cut {
            match self.advance() {
                Ok(true) => {}
                Ok(false) => return Ok(0),
                Err(e) => return Err(self.fault.set(e)),
            }
        }
        if self.cut {
            return Ok(0);
        }
        let left = &self.buffer.bytes[self.cursor..];
        let n = buf.len().min(left.len());
        buf[..n].copy_from_slice(&left[..n]);
        self.cursor += n;
        Ok(n)
    }
}

impl Seek for HlsPart {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl SymphoniaSource for HlsPart {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::BlockModeEncrypt;

    #[test]
    fn a_playlist_cannot_ask_for_endless_patience() {
        assert_eq!(stall_after(Duration::from_secs(2)), MIN_STALL);
        assert_eq!(
            stall_after(Duration::from_secs(10)),
            Duration::from_secs(30)
        );
        assert_eq!(stall_after(Duration::from_secs(u32::MAX.into())), MAX_STALL);
    }

    #[test]
    fn a_segment_decrypts_to_what_was_encrypted() {
        let (key, iv) = ([7u8; 16], [9u8; 16]);
        let clear = b"twenty-one bytes here".to_vec();
        let mut data = clear.clone();
        data.resize(32, 0);
        cbc::Encryptor::<Aes128>::new(&key.into(), &iv.into())
            .encrypt_padded::<Pkcs7>(&mut data, clear.len())
            .unwrap();
        assert_eq!(decrypt(key, iv, data.clone()).unwrap(), clear);
        data.pop();
        assert!(decrypt(key, iv, data).is_err());
    }
}
