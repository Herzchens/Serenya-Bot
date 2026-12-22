//! The subset of RFC 8216 needed for audio playback.

use std::sync::Arc;

use reqwest::Url;
use tokio::sync::OwnedSemaphorePermit;

use crate::error::AudioError;

const MAX_SEGMENTS: usize = 50_000;
/// Of all addresses together. Each is written out in full, so that a short
/// line can stand for one as long as that of the playlist.
const MAX_URL_BYTES: usize = 32 * 1024 * 1024;

/// `(offset, length)` inside a resource.
pub(crate) type ByteRange = (u64, u64);

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Resource {
    pub url: Url,
    pub range: Option<ByteRange>,
}

/// An `AES-128` key and, for what it was declared on, the vector to use.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Key {
    pub url: Url,
    /// Without one, a segment uses its media sequence number.
    pub iv: Option<[u8; 16]>,
}

/// An initialisation section and the key it was declared under.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Init {
    pub resource: Resource,
    pub key: Option<Arc<Key>>,
}

#[derive(Debug, Clone)]
pub(crate) struct Segment {
    pub resource: Resource,
    pub duration: f64,
    pub sequence: u64,
    pub init: Option<Arc<Init>>,
    pub key: Option<Arc<Key>>,
    /// An advertisement the host put in place of the programme.
    pub advert: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct MediaPlaylist {
    pub segments: Vec<Segment>,
    pub target_duration: f64,
    pub ended: bool,
    /// Its share of the memory all streams may hold in large resources.
    pub charged: Option<Arc<OwnedSemaphorePermit>>,
}

impl MediaPlaylist {
    /// Approximate footprint. The segments share their keys and sections.
    pub fn weight(&self) -> usize {
        let addresses = self.segments.iter().map(|s| s.resource.url.as_str().len());
        self.segments.len() * size_of::<Segment>() + addresses.sum::<usize>()
    }
}

#[derive(Debug)]
pub(crate) enum Playlist {
    Media(MediaPlaylist),
    /// The chosen media playlist of a master playlist.
    Master(Url),
}

/// The value of `key` in `KEY=value,KEY="quoted,value"`. Nothing is collected:
/// a playlist of a few megabytes may be one list of a million attributes.
fn attribute<'a>(list: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = list;
    while let Some((name, tail)) = rest.split_once('=') {
        let (value, next) = if let Some(quoted) = tail.strip_prefix('"') {
            let (value, next) = quoted.split_once('"').unwrap_or((quoted, ""));
            (value, next.strip_prefix(',').unwrap_or(next))
        } else {
            tail.split_once(',').unwrap_or((tail, ""))
        };
        if name.trim() == key {
            return Some(value);
        }
        rest = next;
    }
    None
}

/// `length[@offset]`, as offset and length; without an offset the range starts
/// at `follows`. There has to be such a place, and something in the range.
fn byte_range(text: &str, follows: Option<u64>) -> Result<ByteRange, AudioError> {
    let range = match text.split_once('@') {
        Some((len, offset)) => offset.trim().parse().ok().zip(len.trim().parse().ok()),
        None => follows.zip(text.trim().parse().ok()),
    };
    range
        .filter(|(offset, len): &ByteRange| *len > 0 && offset.checked_add(*len).is_some())
        .ok_or_else(|| AudioError::Unsupported("invalid byte range in playlist".into()))
}

/// `0x` followed by 32 hexadecimal digits.
fn vector(text: &str) -> Option<[u8; 16]> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    if digits.len() != 32 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(digits, 16).ok().map(u128::to_be_bytes)
}

/// Resolves addresses against that of the playlist, up to `MAX_URL_BYTES`.
struct Addresses<'a> {
    base: &'a Url,
    left: usize,
}

impl Addresses<'_> {
    fn join(&mut self, uri: &str) -> Result<Url, AudioError> {
        let url = self
            .base
            .join(uri.trim())
            .map_err(|_| AudioError::Unsupported("invalid URI in playlist".into()))?;
        self.left = self
            .left
            .checked_sub(url.as_str().len())
            .ok_or_else(|| AudioError::Unsupported("playlist too long".into()))?;
        Ok(url)
    }
}

struct Variant {
    url: Url,
    bandwidth: u64,
    audio_only: bool,
    audio_group: Option<String>,
}

fn is_audio_only(codecs: &str) -> bool {
    !codecs.is_empty()
        && codecs.split(',').all(|c| {
            let c = c.trim();
            c.starts_with("mp4a") || c.starts_with("opus") || c.starts_with("flac")
        })
}

fn choose(variants: &[Variant], renditions: &[(String, bool, Url)]) -> Option<Url> {
    // Audio-only variants: best quality. Muxed variants carry the same audio at
    // several video sizes, so take the cheapest.
    let best = variants
        .iter()
        .filter(|v| v.audio_only)
        .max_by_key(|v| v.bandwidth)
        .or_else(|| variants.iter().min_by_key(|v| v.bandwidth))?;
    if let Some(group) = &best.audio_group {
        let mut matching = renditions.iter().filter(|r| &r.0 == group).peekable();
        let first = matching.peek().map(|r| r.2.clone());
        if let Some(url) = matching.find(|r| r.1).map(|r| r.2.clone()).or(first) {
            return Some(url);
        }
    }
    Some(best.url.clone())
}

pub(crate) fn parse(text: &str, base: &Url) -> Result<Playlist, AudioError> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    if !lines
        .next()
        .is_some_and(|l| l.trim_start_matches('\u{feff}').starts_with("#EXTM3U"))
    {
        return Err(AudioError::Unsupported("not an HLS playlist".into()));
    }
    let mut media = MediaPlaylist::default();
    let mut variants = Vec::new();
    let mut renditions = Vec::new();
    let mut pending_variant = None;
    let mut duration = None;
    let mut programme = false;
    let mut adverts = false;
    let mut range = None;
    let mut addresses = Addresses {
        base,
        left: MAX_URL_BYTES,
    };
    let mut sequence = 0u64;
    let mut init: Option<Arc<Init>> = None;
    let mut key: Option<Arc<Key>> = None;
    for line in lines {
        if let Some(value) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending_variant = Some((
                attribute(value, "BANDWIDTH")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
                is_audio_only(attribute(value, "CODECS").unwrap_or("")),
                attribute(value, "AUDIO").map(str::to_owned),
            ));
        } else if let Some(value) = line.strip_prefix("#EXT-X-MEDIA:") {
            if attribute(value, "TYPE") == Some("AUDIO")
                && let (Some(group), Some(uri)) =
                    (attribute(value, "GROUP-ID"), attribute(value, "URI"))
            {
                let default = attribute(value, "DEFAULT") == Some("YES");
                renditions.push((group.to_owned(), default, addresses.join(uri)?));
            }
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            let (seconds, title) = value.split_once(',').unwrap_or((value, ""));
            let seconds = seconds.trim();
            programme = title.trim() == "live";
            duration = Some(
                seconds
                    .parse::<f64>()
                    .ok()
                    .filter(|d| d.is_finite() && *d >= 0.0)
                    .ok_or_else(|| AudioError::Unsupported("invalid EXTINF".into()))?,
            );
        } else if let Some(value) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            media.target_duration = value.parse::<u32>().map_or(0.0, f64::from);
        } else if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            sequence = value
                .trim()
                .parse()
                .map_err(|_| AudioError::Unsupported("invalid EXT-X-MEDIA-SEQUENCE".into()))?;
        } else if let Some(value) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            range = Some(value);
        } else if let Some(value) = line.strip_prefix("#EXT-X-KEY:") {
            let method = attribute(value, "METHOD").unwrap_or("");
            let plain = attribute(value, "KEYFORMAT").is_none_or(|f| f == "identity");
            key = match method {
                "NONE" => None,
                // The standard cipher with a key the host hands to whoever it
                // serves; DRM key formats are refused.
                "AES-128" if plain => {
                    let uri = attribute(value, "URI")
                        .ok_or_else(|| AudioError::Unsupported("EXT-X-KEY without URI".into()))?;
                    let iv = match attribute(value, "IV") {
                        Some(text) => Some(vector(text).ok_or_else(|| {
                            AudioError::Unsupported("invalid EXT-X-KEY IV".into())
                        })?),
                        None => None,
                    };
                    Some(Arc::new(Key {
                        url: addresses.join(uri)?,
                        iv,
                    }))
                }
                _ => return Err(AudioError::Unsupported(format!("encrypted HLS ({method})"))),
            };
        } else if let Some(value) = line.strip_prefix("#EXT-X-MAP:") {
            let uri = attribute(value, "URI")
                .ok_or_else(|| AudioError::Unsupported("EXT-X-MAP without URI".into()))?;
            init = Some(Arc::new(Init {
                resource: Resource {
                    url: addresses.join(uri)?,
                    range: attribute(value, "BYTERANGE")
                        .map(|v| byte_range(v, Some(0)))
                        .transpose()?,
                },
                key: key.clone(),
            }));
        } else if let Some(value) = line.strip_prefix("#EXT-X-DATERANGE:") {
            adverts |= attribute(value, "CLASS") == Some("twitch-stitched-ad");
        } else if line == "#EXT-X-ENDLIST" {
            media.ended = true;
        } else if line.starts_with('#') {
            continue;
        } else if let Some((bandwidth, audio_only, audio_group)) = pending_variant.take() {
            variants.push(Variant {
                url: addresses.join(line)?,
                bandwidth,
                audio_only,
                audio_group,
            });
        } else if let Some(duration) = duration.take() {
            if media.segments.len() >= MAX_SEGMENTS {
                return Err(AudioError::Unsupported("playlist too long".into()));
            }
            let url = addresses.join(line)?;
            // A range without an offset continues the last one of the same
            // resource.
            let last = media.segments.last().map(|s| &s.resource);
            let follows = last
                .filter(|last| last.url == url)
                .and_then(|last| last.range)
                .map(|(offset, len)| offset + len);
            let range = range.take().map(|v| byte_range(v, follows)).transpose()?;
            media.segments.push(Segment {
                resource: Resource { url, range },
                duration,
                sequence,
                init: init.clone(),
                key: key.clone(),
                advert: !programme,
            });
            // The number of the next segment, there being one or not.
            sequence = sequence
                .checked_add(1)
                .ok_or_else(|| AudioError::Unsupported("invalid EXT-X-MEDIA-SEQUENCE".into()))?;
        }
    }
    media.segments.shrink_to_fit();
    if !variants.is_empty() {
        return choose(&variants, &renditions)
            .map(Playlist::Master)
            .ok_or_else(|| AudioError::Unsupported("empty master playlist".into()));
    }
    // Twitch titles its programme `live`, which says nothing about a playlist
    // that does not name advertisements.
    if !adverts {
        for segment in &mut media.segments {
            segment.advert = false;
        }
    }
    Ok(Playlist::Media(media))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://cdn.example.com/a/index.m3u8").unwrap()
    }

    #[test]
    fn parses_media_playlist_with_byte_ranges() {
        let text = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:7\n\
                    #EXT-X-MAP:URI=\"all.mp4\",BYTERANGE=\"100@0\"\n\
                    #EXTINF:3.5,\n#EXT-X-BYTERANGE:50@100\nall.mp4\n\
                    #EXTINF:4,\n#EXT-X-BYTERANGE:60\nall.mp4\n#EXT-X-ENDLIST\n";
        let Playlist::Media(media) = parse(text, &base()).unwrap() else {
            panic!("expected media playlist")
        };
        assert!(media.ended);
        assert_eq!(media.segments[0].sequence, 7);
        assert_eq!(media.segments[1].resource.range, Some((150, 60)));
        assert_eq!(
            media.segments[0].init.as_ref().unwrap().resource.range,
            Some((0, 100))
        );
    }

    #[test]
    fn master_prefers_audio_rendition() {
        let text = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"x\",DEFAULT=YES,URI=\"audio.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"avc1.4d,mp4a.40.2\",AUDIO=\"a\"\nv.m3u8\n";
        let Playlist::Master(url) = parse(text, &base()).unwrap() else {
            panic!("expected master playlist")
        };
        assert_eq!(url.as_str(), "https://cdn.example.com/a/audio.m3u8");
    }

    #[test]
    fn encryption_is_unsupported() {
        let text = "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"k\"\n#EXTINF:1,\na.ts\n";
        assert!(matches!(
            parse(text, &base()),
            Err(AudioError::Unsupported(_))
        ));
    }

    #[test]
    fn keys_apply_to_what_follows_them() {
        let text = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:3\n\
                    #EXT-X-KEY:METHOD=AES-128,URI=\"k\",IV=0x000000000000000000000000000000ff\n\
                    #EXT-X-MAP:URI=\"i.mp4\"\n#EXTINF:1,\na\n\
                    #EXT-X-KEY:METHOD=NONE\n#EXTINF:1,\nb\n#EXT-X-ENDLIST\n";
        let Playlist::Media(media) = parse(text, &base()).unwrap() else {
            panic!("expected media playlist")
        };
        let key = media.segments[0].key.as_ref().unwrap();
        assert_eq!(key.url.as_str(), "https://cdn.example.com/a/k");
        assert_eq!(key.iv.unwrap()[15], 0xff);
        assert_eq!(
            media.segments[0].init.as_ref().unwrap().key.as_ref(),
            Some(key)
        );
        assert!(media.segments[1].key.is_none());
    }

    fn refused(lines: &str) {
        let text = format!("#EXTM3U\n{lines}\n#EXT-X-ENDLIST\n");
        let parsed = parse(&text, &base());
        assert!(
            matches!(parsed, Err(AudioError::Unsupported(_))),
            "{lines}: {parsed:?}"
        );
    }

    #[test]
    fn byte_ranges_that_mean_nothing_are_refused() {
        for range in ["garbage", "0@5", "5@x", "2@18446744073709551615"] {
            refused(&format!("#EXTINF:1,\n#EXT-X-BYTERANGE:{range}\na.ts"));
            refused(&format!(
                "#EXT-X-MAP:URI=\"i\",BYTERANGE=\"{range}\"\n#EXTINF:1,\na"
            ));
        }
        // One without an offset follows a range of the same resource.
        refused("#EXTINF:1,\n#EXT-X-BYTERANGE:4\na.ts");
        refused("#EXTINF:1,\n#EXT-X-BYTERANGE:4@0\na.ts\n#EXTINF:1,\n#EXT-X-BYTERANGE:4\nb.ts");
        refused("#EXTINF:1,\na.ts\n#EXTINF:1,\n#EXT-X-BYTERANGE:4\na.ts");
    }

    #[test]
    fn sequence_numbers_do_not_run_out() {
        refused("#EXT-X-MEDIA-SEQUENCE:x\n#EXTINF:1,\na.ts");
        refused("#EXT-X-MEDIA-SEQUENCE:18446744073709551615\n#EXTINF:1,\na.ts\n#EXTINF:1,\nb.ts");
    }

    #[test]
    fn a_small_playlist_does_not_take_much_memory() {
        // A long key is held once, however many segments it is for.
        let long = "x".repeat(16 * 1024);
        let key = format!("#EXT-X-KEY:METHOD=AES-128,URI=\"{long}\"\n");
        let map = format!("#EXT-X-MAP:URI=\"{long}\"\n");
        let segments = "#EXTINF:1,\na.ts\n".repeat(4096);
        let text = format!("#EXTM3U\n{key}{map}{segments}#EXT-X-ENDLIST\n");
        let Playlist::Media(media) = parse(&text, &base()).unwrap() else {
            panic!("expected media playlist")
        };
        let (first, last) = (&media.segments[0], media.segments.last().unwrap());
        let url = |s: &Segment| s.key.as_ref().unwrap().url.as_str().as_ptr();
        assert_eq!(url(first), url(last));
        let url = |s: &Segment| s.init.as_ref().unwrap().resource.url.as_str().as_ptr();
        assert_eq!(url(first), url(last));

        // The address of the playlist is repeated in that of every segment.
        let far = base().join(&format!("{long}/index.m3u8")).unwrap();
        assert!(parse(&text, &far).is_err());
    }
}
