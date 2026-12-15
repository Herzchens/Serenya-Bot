//! The subset of RFC 8216 needed for audio playback.

use std::sync::Arc;

use reqwest::Url;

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
}

#[derive(Debug, Clone, Default)]
pub(crate) struct MediaPlaylist {
    pub segments: Vec<Segment>,
    pub target_duration: f64,
    pub ended: bool,
}

#[derive(Debug)]
pub(crate) enum Playlist {
    Media(MediaPlaylist),
    /// The chosen media playlist of a master playlist.
    Master(Url),
}

/// Splits `KEY=value,KEY="quoted,value"`.
fn attributes(list: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = list;
    while let Some((key, tail)) = rest.split_once('=') {
        let (value, next) = if let Some(quoted) = tail.strip_prefix('"') {
            let (value, next) = quoted.split_once('"').unwrap_or((quoted, ""));
            (value, next.strip_prefix(',').unwrap_or(next))
        } else {
            tail.split_once(',').unwrap_or((tail, ""))
        };
        out.push((key.trim(), value));
        rest = next;
    }
    out
}

fn attribute<'a>(list: &[(&str, &'a str)], key: &str) -> Option<&'a str> {
    list.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// `length[@offset]`; without an offset the range follows the previous one.
fn byte_range(text: &str, previous_end: u64) -> Option<ByteRange> {
    match text.split_once('@') {
        Some((len, offset)) => Some((offset.trim().parse().ok()?, len.trim().parse().ok()?)),
        None => Some((previous_end, text.trim().parse().ok()?)),
    }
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
    let mut range = None;
    let mut previous_end = 0;
    let mut addresses = Addresses {
        base,
        left: MAX_URL_BYTES,
    };
    let mut sequence = 0u64;
    let mut init: Option<Arc<Init>> = None;
    let mut key: Option<Arc<Key>> = None;
    for line in lines {
        if let Some(value) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let attrs = attributes(value);
            pending_variant = Some((
                attribute(&attrs, "BANDWIDTH")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
                is_audio_only(attribute(&attrs, "CODECS").unwrap_or("")),
                attribute(&attrs, "AUDIO").map(str::to_owned),
            ));
        } else if let Some(value) = line.strip_prefix("#EXT-X-MEDIA:") {
            let attrs = attributes(value);
            if attribute(&attrs, "TYPE") == Some("AUDIO")
                && let (Some(group), Some(uri)) =
                    (attribute(&attrs, "GROUP-ID"), attribute(&attrs, "URI"))
            {
                let default = attribute(&attrs, "DEFAULT") == Some("YES");
                renditions.push((group.to_owned(), default, addresses.join(uri)?));
            }
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            let seconds = value.split(',').next().unwrap_or("").trim();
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
            sequence = value.parse().unwrap_or(0);
        } else if let Some(value) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            range = byte_range(value, previous_end);
        } else if let Some(value) = line.strip_prefix("#EXT-X-KEY:") {
            let attrs = attributes(value);
            let method = attribute(&attrs, "METHOD").unwrap_or("");
            let plain = attribute(&attrs, "KEYFORMAT").is_none_or(|f| f == "identity");
            key = match method {
                "NONE" => None,
                // The standard cipher with a key the host hands to whoever it
                // serves; DRM key formats are refused.
                "AES-128" if plain => {
                    let uri = attribute(&attrs, "URI")
                        .ok_or_else(|| AudioError::Unsupported("EXT-X-KEY without URI".into()))?;
                    let iv = match attribute(&attrs, "IV") {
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
            let attrs = attributes(value);
            let uri = attribute(&attrs, "URI")
                .ok_or_else(|| AudioError::Unsupported("EXT-X-MAP without URI".into()))?;
            init = Some(Arc::new(Init {
                resource: Resource {
                    url: addresses.join(uri)?,
                    range: attribute(&attrs, "BYTERANGE").and_then(|v| byte_range(v, 0)),
                },
                key: key.clone(),
            }));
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
            let range = range.take();
            previous_end = range.map_or(0, |(o, l): ByteRange| o.saturating_add(l));
            media.segments.push(Segment {
                resource: Resource {
                    url: addresses.join(line)?,
                    range,
                },
                duration,
                sequence,
                init: init.clone(),
                key: key.clone(),
            });
            sequence = sequence.saturating_add(1);
        }
    }
    if !variants.is_empty() {
        return choose(&variants, &renditions)
            .map(Playlist::Master)
            .ok_or_else(|| AudioError::Unsupported("empty master playlist".into()));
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
