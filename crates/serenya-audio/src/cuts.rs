//! Parts of a track that are not played.

use std::ops::Range;
use std::time::Duration;

use crate::pipeline::{to_duration, to_frames};

/// Parts of a source to leave out, in 48 kHz frames.
#[derive(Debug, Clone, Default)]
pub struct Cuts {
    /// Apart from each other and in order.
    parts: Vec<Range<u64>>,
    /// The first that is still ahead.
    next: usize,
}

impl Cuts {
    /// The end of a cut after which nothing is played any more.
    pub(crate) const END: u64 = u64::MAX;

    /// An end of [`Duration::MAX`] ends the track. Empty parts count for
    /// nothing, and those that touch are one.
    pub fn new(parts: impl IntoIterator<Item = Range<Duration>>) -> Self {
        let mut sorted: Vec<Range<u64>> = parts
            .into_iter()
            .map(|part| {
                let end = match part.end {
                    Duration::MAX => Self::END,
                    end => to_frames(end),
                };
                to_frames(part.start)..end
            })
            .filter(|part| !part.is_empty())
            .collect();
        sorted.sort_by_key(|part| part.start);
        let mut parts: Vec<Range<u64>> = Vec::new();
        for part in sorted {
            match parts.last_mut() {
                Some(last) if part.start <= last.end => last.end = last.end.max(part.end),
                _ => parts.push(part),
            }
        }
        Self { parts, next: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// Where a track that is played from `position` on really starts.
    pub fn start(&self, position: Duration) -> Duration {
        let at = to_frames(position);
        let cut = self.parts.iter().find(|part| part.start == at);
        cut.filter(|cut| cut.end != Self::END)
            .map_or(position, |cut| to_duration(cut.end))
    }

    /// Where a track of `length` is over.
    pub fn end(&self, length: Duration) -> Duration {
        let last = self.parts.last().filter(|part| part.end == Self::END);
        last.map_or(length, |part| to_duration(part.start).min(length))
    }

    /// Where `heard` of the track are left to be heard until `end`.
    pub fn before(&self, end: Duration, heard: Duration) -> Duration {
        let (mut at, mut left) = (to_frames(end), to_frames(heard));
        for cut in self.parts.iter().rev().filter(|cut| cut.end != Self::END) {
            if cut.start >= at {
                continue;
            }
            let after = at.saturating_sub(cut.end);
            if after >= left {
                break;
            }
            left -= after;
            at = cut.start;
        }
        to_duration(at.saturating_sub(left))
    }

    /// How much of a track of `length` is not played.
    pub fn total(&self, length: Duration) -> Duration {
        let end = to_frames(length);
        let parts = self.parts.iter();
        let left_out = parts.map(|p| p.end.min(end).saturating_sub(p.start.min(end)));
        to_duration(left_out.sum())
    }

    /// Playback goes on at `position`: what began before that is heard.
    pub(crate) fn from(&mut self, position: u64) {
        self.next = self.parts.partition_point(|part| part.start < position);
    }

    pub(crate) fn next(&self) -> Option<&Range<u64>> {
        self.parts.get(self.next)
    }

    /// The next cut if audio that ends at `end` runs into it, which is over then.
    pub(crate) fn reached(&mut self, end: u64) -> Option<Range<u64>> {
        let cut = self.next().filter(|cut| cut.start < end)?.clone();
        self.next += 1;
        Some(cut)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cuts(parts: &[(u64, u64)]) -> Cuts {
        let seconds = Duration::from_secs;
        Cuts::new(parts.iter().map(|part| seconds(part.0)..seconds(part.1)))
    }

    #[test]
    fn parts_are_put_in_order_and_together() {
        let joined = cuts(&[(8, 9), (1, 3), (2, 4), (4, 5), (7, 7)]);
        let second = 48_000;
        let expected = [second..5 * second, 8 * second..9 * second];
        assert_eq!(joined.parts, expected);
        let open = Cuts::new([Duration::from_secs(5)..Duration::MAX]);
        assert_eq!(open.parts[0].end, Cuts::END);
    }

    #[test]
    fn the_track_is_measured_without_its_cuts() {
        let s = Duration::from_secs;
        let cuts = Cuts::new([s(0)..s(10), s(50)..s(60), s(90)..Duration::MAX]);
        assert_eq!(cuts.start(s(0)), s(10));
        assert_eq!(cuts.start(s(5)), s(5));
        assert_eq!(cuts.end(s(100)), s(90));
        assert_eq!(cuts.before(s(90), s(20)), s(70));
        assert_eq!(cuts.before(s(90), s(30)), s(60));
        assert_eq!(cuts.before(s(90), s(35)), s(45));
        assert_eq!(cuts.before(s(90), s(500)), s(0));
        assert_eq!(cuts.total(s(100)), s(30));
        assert_eq!(Cuts::default().before(s(90), s(20)), s(70));
        assert_eq!(Cuts::default().end(s(90)), s(90));
    }

    #[test]
    fn a_cut_counts_only_from_its_start_on() {
        let mut two = cuts(&[(1, 2), (5, 6)]);
        assert_eq!(two.reached(48_000), None);
        assert_eq!(two.reached(48_001).unwrap().end, 96_000);
        two.from(48_000);
        assert_eq!(two.next().unwrap().start, 48_000);
        two.from(48_001);
        assert_eq!(two.next().unwrap().start, 5 * 48_000);
        two.from(5 * 48_000 + 1);
        assert_eq!(two.next(), None);
    }
}
