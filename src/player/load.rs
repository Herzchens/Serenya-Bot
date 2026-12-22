//! What the streams of every account are doing, so that a measurement can say
//! what it measured.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;
use serenya_audio::Mode;

/// Streams at one moment, each counted once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Streams {
    /// Opus of the source forwarded as it is.
    pub passthrough: usize,
    /// Decoded and encoded again.
    pub transcoding: usize,
    /// The same, with effects.
    pub effects: usize,
    pub paused: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Passthrough,
    Transcoding,
    Effects,
    Paused,
}

#[derive(Default)]
pub struct Load([AtomicUsize; 4]);

impl Load {
    pub fn streams(&self) -> Streams {
        let count = |kind: Kind| self.0[kind as usize].load(Ordering::Relaxed);
        Streams {
            passthrough: count(Kind::Passthrough),
            transcoding: count(Kind::Transcoding),
            effects: count(Kind::Effects),
            paused: count(Kind::Paused),
        }
    }
}

/// One stream, counted for as long as this lives.
pub struct Counted {
    load: Arc<Load>,
    kind: Kind,
}

impl Counted {
    pub fn new(load: &Arc<Load>, mode: Mode, effects: bool, paused: bool) -> Self {
        let kind = Self::kind(mode, effects, paused);
        load.0[kind as usize].fetch_add(1, Ordering::Relaxed);
        Self {
            load: load.clone(),
            kind,
        }
    }

    fn kind(mode: Mode, effects: bool, paused: bool) -> Kind {
        match (paused, effects, mode) {
            (true, ..) => Kind::Paused,
            (_, true, _) => Kind::Effects,
            (_, _, Mode::Passthrough) => Kind::Passthrough,
            (_, _, Mode::Transcode | Mode::Encode) => Kind::Transcoding,
        }
    }

    pub fn update(&mut self, mode: Mode, effects: bool, paused: bool) {
        let kind = Self::kind(mode, effects, paused);
        if kind != self.kind {
            self.load.0[kind as usize].fetch_add(1, Ordering::Relaxed);
            self.load.0[self.kind as usize].fetch_sub(1, Ordering::Relaxed);
            self.kind = kind;
        }
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.load.0[self.kind as usize].fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_is_counted_once_for_as_long_as_it_lives() {
        let load = Arc::new(Load::default());
        let mut stream = Counted::new(&load, Mode::Passthrough, false, false);
        let other = Counted::new(&load, Mode::Encode, false, false);
        assert_eq!(
            (load.streams().passthrough, load.streams().transcoding),
            (1, 1)
        );
        stream.update(Mode::Encode, true, false);
        assert_eq!((load.streams().passthrough, load.streams().effects), (0, 1));
        stream.update(Mode::Encode, true, true);
        assert_eq!((load.streams().effects, load.streams().paused), (0, 1));
        drop((stream, other));
        assert_eq!(load.streams(), Streams::default());
    }
}
