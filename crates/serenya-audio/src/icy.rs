//! Song titles that radio servers mix into a broadcast: after every `interval`
//! bytes of audio comes one byte with the length of a text, in units of 16,
//! and then the text.

use bytes::{Buf, Bytes, BytesMut};
use resonare::html::unescape;

#[derive(Debug)]
pub(crate) struct Icy {
    interval: usize,
    /// Audio left before the next text.
    audio: usize,
    /// Rest of a text that is arriving, and what is here of it.
    text_left: usize,
    text: Vec<u8>,
}

impl Icy {
    pub fn new(interval: usize) -> Self {
        Self {
            interval,
            audio: interval,
            text_left: 0,
            text: Vec::new(),
        }
    }

    /// Takes the texts out of `chunk` and hands their titles to `titled`.
    pub fn strip(&mut self, mut chunk: Bytes, mut titled: impl FnMut(String)) -> Bytes {
        // Nearly every chunk is audio only, or ends before the next text.
        if self.text_left == 0 && chunk.len() <= self.audio {
            self.audio -= chunk.len();
            return chunk;
        }
        let mut out = BytesMut::with_capacity(chunk.len());
        while chunk.has_remaining() {
            if self.text_left > 0 {
                let n = self.text_left.min(chunk.len());
                self.text.extend_from_slice(&chunk[..n]);
                chunk.advance(n);
                self.text_left -= n;
                if self.text_left == 0 {
                    if let Some(title) = title(&self.text) {
                        titled(title);
                    }
                    self.text.clear();
                }
            } else if self.audio > 0 {
                let n = self.audio.min(chunk.len());
                out.extend_from_slice(&chunk[..n]);
                chunk.advance(n);
                self.audio -= n;
            } else {
                self.text_left = usize::from(chunk.get_u8()) * 16;
                self.audio = self.interval;
            }
        }
        out.freeze()
    }
}

/// `StreamTitle='...';`, where the title may have quotes of its own.
fn title(text: &[u8]) -> Option<String> {
    let text = match str::from_utf8(text) {
        Ok(text) => text.to_owned(),
        // Older stations send Latin-1.
        Err(_) => text.iter().map(|&b| char::from(b)).collect(),
    };
    let (_, rest) = text.split_once("StreamTitle='")?;
    let end = rest.find("';").or_else(|| rest.rfind('\''))?;
    // Some stations take their titles out of a page as they are.
    Some(unescape(rest[..end].trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(text: &str) -> Vec<u8> {
        let units = text.len().div_ceil(16);
        let mut out = vec![units as u8];
        out.extend_from_slice(text.as_bytes());
        out.resize(1 + units * 16, 0);
        out
    }

    #[test]
    fn texts_are_taken_out_however_the_chunks_fall() {
        let mut stream = b"abcd".to_vec();
        stream.extend(framed("StreamTitle='It's on - Now';StreamUrl='';"));
        stream.extend(b"efgh\0ijkl");
        stream.extend(framed("StreamTitle='';"));
        stream.extend(b"mn");
        for size in 1..=stream.len() {
            let mut icy = Icy::new(4);
            let (mut audio, mut titles) = (Vec::new(), Vec::new());
            for chunk in stream.chunks(size) {
                let chunk = Bytes::copy_from_slice(chunk);
                audio.extend(icy.strip(chunk, |title| titles.push(title)));
            }
            assert_eq!(audio, b"abcdefghijklmn", "{size}");
            assert_eq!(titles, ["It's on - Now", ""], "{size}");
        }
    }

    #[test]
    fn reads_latin_1_and_ignores_other_texts() {
        assert_eq!(
            title(b"StreamTitle='Caf\xe9';").as_deref(),
            Some("Caf\u{e9}")
        );
        assert_eq!(title(b"StreamUrl='x';"), None);
        assert_eq!(
            title(b"StreamTitle='&#49457;&#51204; &amp; more';").as_deref(),
            Some("\u{c131}\u{c804} & more")
        );
    }
}
