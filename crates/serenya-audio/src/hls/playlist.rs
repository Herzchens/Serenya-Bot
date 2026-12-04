//! The subset of RFC 8216 needed for audio playback.

use reqwest::Url;

use crate::error::AudioError;

const MAX_SEGMENTS: usize = 50_000;

/// `(offset, length)` inside a resource.
pub(crate) type ByteRange = (u64, u64);

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Resource {
    pub url: Url,
    pub range: Option<ByteRange>,
}

#[derive(Debug, Clone)]
pub(crate) struct Segment {
    pub resource: Resource,
    pub duration: f64,
    pub sequence: u64,
    pub init: Option<Resource>,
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

fn join(base: &Url, uri: &str) -> Result<Url, AudioError> {
    base.join(uri.trim())
        .map_err(|_| AudioError::Unsupported("invalid URI in playlist".into()))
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
    let mut sequence = 0u64;
    let mut init: Option<Resource> = None;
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
                renditions.push((group.to_owned(), default, join(base, uri)?));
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
            let method = attribute(&attributes(value), "METHOD").unwrap_or("");
            if method != "NONE" {
                return Err(AudioError::Unsupported(format!("encrypted HLS ({method})")));
            }
        } else if let Some(value) = line.strip_prefix("#EXT-X-MAP:") {
            let attrs = attributes(value);
            let uri = attribute(&attrs, "URI")
                .ok_or_else(|| AudioError::Unsupported("EXT-X-MAP without URI".into()))?;
            init = Some(Resource {
                url: join(base, uri)?,
                range: attribute(&attrs, "BYTERANGE").and_then(|v| byte_range(v, 0)),
            });
        } else if line == "#EXT-X-ENDLIST" {
            media.ended = true;
        } else if line.starts_with('#') {
            continue;
        } else if let Some((bandwidth, audio_only, audio_group)) = pending_variant.take() {
            variants.push(Variant {
                url: join(base, line)?,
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
                    url: join(base, line)?,
                    range,
                },
                duration,
                sequence,
                init: init.clone(),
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
            media.segments[0].init.as_ref().unwrap().range,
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
}
