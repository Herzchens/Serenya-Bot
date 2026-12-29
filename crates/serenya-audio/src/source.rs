//! Turning a `resonare::MediaSource` into an open demuxer, repeatably.

use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::Ordering;
use std::time::Duration;

use reqwest::Url;
use resonare::{Container, Delivery, MediaSource};

use crate::demux::{Media, RING, ring_for};
use crate::error::{AudioError, Fault};
use crate::hls::{HlsPart, HlsRest, HlsSource, HlsStream};
use crate::http::{Fetcher, HttpStream};

const SNIFF_BYTES: usize = 4 * 1024;

pub(crate) struct SourceSpec {
    fetch: Fetcher,
    url: Url,
    delivery: Delivery,
    container: Container,
    content_length: Option<u64>,
    seekable: bool,
    /// Whether to begin at the end of an HLS playlist that is over.
    pub live: bool,
    hls: Option<HlsSource>,
    rest: HlsRest,
}

pub(crate) struct OpenedMedia {
    pub media: Media,
    /// Source time of the demuxer's timestamp zero (HLS segment start).
    pub base: Duration,
    /// The demuxer can jump using range requests.
    pub jumpable: bool,
    pub live: bool,
    pub duration: Option<Duration>,
}

fn extension(container: Container) -> Result<Option<&'static str>, AudioError> {
    Ok(match container {
        Container::WebM => Some("webm"),
        Container::Ogg => Some("ogg"),
        Container::Mp4 => Some("mp4"),
        Container::Mp3 => Some("mp3"),
        Container::Aac => Some("aac"),
        Container::Flac => Some("flac"),
        Container::Wav => Some("wav"),
        Container::Aiff => Some("aiff"),
        Container::Caf => Some("caf"),
        Container::MpegTs => {
            return Err(AudioError::Unsupported("progressive MPEG-TS".into()));
        }
        // Not stated, or newer than this player: the content decides.
        _ => None,
    })
}

/// True for an MP4 whose index precedes its media, so it streams front to back.
fn moov_first(head: &[u8]) -> bool {
    if head.get(4..8) != Some(b"ftyp") {
        return false;
    }
    let mut at = 0usize;
    while let Some(header) = head.get(at..at.saturating_add(8)) {
        match &header[4..8] {
            b"moov" => return true,
            b"mdat" | b"moof" => return false,
            _ => {}
        }
        let size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        if size < 8 {
            return false;
        }
        at = at.saturating_add(size);
    }
    false
}

fn sniff(stream: &mut HttpStream, fault: &Fault) -> Result<Vec<u8>, AudioError> {
    let mut head = vec![0; SNIFF_BYTES];
    let mut filled = 0;
    let failed = |e: std::io::Error| fault.get().unwrap_or(AudioError::Network(e.to_string()));
    while filled < head.len() {
        match stream.read(&mut head[filled..]).map_err(failed)? {
            0 => break,
            n => filled += n,
        }
    }
    head.truncate(filled);
    stream.seek(SeekFrom::Start(0)).map_err(failed)?;
    Ok(head)
}

impl SourceSpec {
    pub fn new(source: &MediaSource, fetch: Fetcher, url: Url) -> Self {
        Self {
            fetch,
            url,
            delivery: source.delivery,
            container: source.container,
            content_length: source.content_length,
            seekable: source.seekable,
            live: false,
            hls: None,
            rest: HlsRest::new(),
        }
    }

    pub fn is_hls(&self) -> bool {
        self.delivery == Delivery::Hls
    }

    /// The demuxer for what follows, once another one has read to the end of
    /// what it can read. To be called while that one is still there.
    pub fn next_part(&self) -> Result<Option<Media>, AudioError> {
        HlsPart::after(&self.rest)
            .map(|(part, kind, fault)| Media::open(Box::new(part), Some(kind), fault, false, RING))
            .transpose()
    }

    /// Opens a fresh transport and demuxer. For HLS the stream starts at the
    /// segment containing `at`; progressive sources always start at zero.
    pub fn open(&mut self, at: Duration) -> Result<OpenedMedia, AudioError> {
        let fault = Fault::default();
        if self.delivery == Delivery::Hls {
            let source = match &self.hls {
                Some(source) => source.clone(),
                None => HlsSource::load(&self.fetch, &self.url, self.live)?,
            };
            let (index, base) = source.locate(at);
            let stream = HlsStream::open(self.fetch.clone(), &source, index, fault.clone())?;
            let kind = stream.extension();
            // Not gapless: the first segment's length tag would trim all the rest.
            let (part, rest) = HlsPart::first(stream);
            let media = Media::open(Box::new(part), Some(kind), fault, false, RING)?;
            self.rest = rest;
            let (live, duration) = (source.is_live(), source.duration());
            self.hls = Some(source);
            return Ok(OpenedMedia {
                media,
                base: if live { Duration::ZERO } else { base },
                jumpable: false,
                live,
                duration,
            });
        }
        let mut hint = extension(self.container)?;
        let live = self.delivery == Delivery::Broadcast;
        let (fetch, url) = (self.fetch.clone(), self.url.clone());
        let mut stream = if live {
            HttpStream::tune_in(fetch, url, fault.clone())?
        } else {
            let (length, seekable) = (self.content_length, self.seekable);
            HttpStream::open(fetch, url, length, seekable, fault.clone())?
        };
        let head = sniff(&mut stream, &fault)?;
        let adts = head.len() > 1 && head[0] == 0xff && head[1] & 0xf6 == 0xf0;
        if hint.is_none() && head.starts_with(b"ID3") {
            hint = Some("mp3");
        }
        let jumpable = stream.supports_ranges();
        let opening = stream.opening();
        let length = stream.length();
        // Seekable probing would walk the whole file for fragmented MP4 and
        // ADTS; both can be parsed front to back instead.
        opening
            .hide_seek
            .store(moov_first(&head) || adts, Ordering::Relaxed);
        let media = Media::open(Box::new(stream), hint, fault, !live, ring_for(&head))?;
        opening.hide_seek.store(false, Ordering::Relaxed);
        opening.done.store(true, Ordering::Relaxed);
        let duration = media.details.duration.filter(|_| !live);
        if let (Some(length), Some(duration)) = (length, duration) {
            self.fetch.measured(length, duration);
        }
        let jumpable = jumpable && media.details.exact_seek;
        Ok(OpenedMedia {
            media,
            base: Duration::ZERO,
            jumpable,
            live,
            duration,
        })
    }
}
