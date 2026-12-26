//! Whether the music arrives as it should, and what is to blame when not.
//!
//! Discord's voice server reports how many packets it did not get. What happens
//! between it and the listeners cannot be seen from here; how it answers
//! heartbeats, whether packets leave in time and whether there is audio to put
//! into them can.

use std::collections::VecDeque;
use std::time::Duration;

/// Heartbeats looked at together. Discord asks for one every 14 seconds or so.
const WINDOW: usize = 4;
/// As many bad ones among them are not a coincidence any more.
const BAD: usize = 2;
/// An answer that takes this much longer than the fastest one was sent again
/// on the way: TCP waits 200 ms and more before it does that.
const RESENT: Duration = Duration::from_millis(150);
/// Always slow, also when no faster answer is known.
const SLOW: Duration = Duration::from_millis(600);
/// Heartbeats without anything wrong, about two minutes of them, before that is
/// worth telling: losses come in bursts, with half a minute or more in between.
const CALM: usize = 9;
/// The share of packets from which on their loss can be heard.
const AUDIBLE: f32 = 0.02;
/// Steps of 20 ms that may go wrong between two heartbeats.
const STEPS: u64 = 5;

/// Counted since the start of the process, or of the song for `gaps`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    /// How long the voice server took to answer; `None` if it did not.
    pub round_trip: Option<Duration>,
    /// Steps sent too late because the host did not run the bot in time.
    pub woken_late: u64,
    /// Steps sent too late because the bot did not finish them in time.
    pub worked_late: u64,
    /// Steps without audio because the source did not deliver it.
    pub gaps: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The host is too busy to run the bot in time.
    Host,
    /// Answers of the voice server are late or missing.
    Network,
    /// The voice server did not get this many percent of the packets.
    Loss(u8),
    /// The source is slower than the song.
    Source,
    /// The bot itself is late, and nothing here explains why.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Worse(Cause),
    /// Nothing went wrong for as long as [`CALM`] says.
    Calm,
}

#[derive(Debug, Default)]
pub struct Quality {
    recent: VecDeque<Option<Cause>>,
    /// The fastest answer on this connection.
    fastest: Option<Duration>,
    last: Option<Sample>,
    /// What the listeners were told is wrong.
    told: Option<Cause>,
    /// Heartbeats in a row without anything wrong.
    calm: usize,
}

impl Quality {
    /// Another voice server, or another way to it.
    pub fn new_connection(&mut self) {
        self.fastest = None;
        self.recent.clear();
    }

    /// Takes the numbers of one heartbeat. While nothing plays, they only
    /// serve to compare the next ones with.
    pub fn take(&mut self, sample: Sample, playing: bool) -> Option<Change> {
        let last = self.last.replace(sample);
        if let Some(took) = sample.round_trip {
            self.fastest = Some(self.fastest.map_or(took, |fastest| fastest.min(took)));
        }
        if !playing {
            self.recent.clear();
            return None;
        }
        let cause = self.blame(sample, last?);
        if let Some(cause) = cause {
            tracing::warn!(?cause, ?sample, fastest = ?self.fastest, "the music may stutter");
        }
        if self.recent.len() == WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back(cause);
        self.calm = if cause.is_none() { self.calm + 1 } else { 0 };
        if self.told.is_some() {
            return (self.calm >= CALM).then(|| {
                self.told = None;
                Change::Calm
            });
        }
        if self.recent.iter().flatten().count() < BAD {
            return None;
        }
        self.told = self.recent.iter().rev().flatten().next().copied();
        self.told.map(Change::Worse)
    }

    /// Takes the share of packets that the voice server missed for some seconds.
    /// This is measured where the other causes are guessed, so it replaces them.
    pub fn lost(&mut self, share: f32, playing: bool) -> Option<Change> {
        self.calm = 0;
        if !playing || share < AUDIBLE || matches!(self.told, Some(Cause::Loss(_))) {
            return None;
        }
        let cause = Cause::Loss((share * 100.0).round() as u8);
        self.told = Some(cause);
        Some(Change::Worse(cause))
    }

    /// A busy host also delays answers and audio, so it is looked at first.
    fn blame(&self, now: Sample, last: Sample) -> Option<Cause> {
        // Another song counts from zero.
        let since = |now: u64, last: u64| now.checked_sub(last).unwrap_or(now);
        let slow = now.round_trip.is_none_or(|took| {
            took >= SLOW || self.fastest.is_some_and(|fastest| took >= fastest + RESENT)
        });
        if since(now.woken_late, last.woken_late) >= STEPS {
            Some(Cause::Host)
        } else if slow {
            Some(Cause::Network)
        } else if since(now.gaps, last.gaps) >= STEPS {
            Some(Cause::Source)
        } else if since(now.worked_late, last.worked_late) >= STEPS {
            Some(Cause::Unknown)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(ms: u64) -> Sample {
        Sample {
            round_trip: Some(Duration::from_millis(ms)),
            ..Sample::default()
        }
    }

    fn changes(quality: &mut Quality, samples: &[Sample]) -> Vec<Option<Change>> {
        samples.iter().map(|s| quality.take(*s, true)).collect()
    }

    #[test]
    fn lost_answers_are_reported_once_and_so_is_the_recovery() {
        let mut quality = Quality::default();
        let lost = Sample::default();
        let good = answered(40);
        // One slow answer is no reason to speak.
        let single = [good, good, answered(260), good, good, good, good];
        assert!(changes(&mut quality, &single).iter().all(Option::is_none));
        let bad = changes(&mut quality, &[lost, answered(300), lost, lost]);
        assert_eq!(bad, [None, Some(Change::Worse(Cause::Network)), None, None]);
        let mut after = changes(&mut quality, &[good; CALM + 1]);
        assert_eq!(after.remove(CALM - 1), Some(Change::Calm));
        assert_eq!(after, [None; CALM]);
    }

    /// The bot said that all was well between two bursts of losses.
    #[test]
    fn a_pause_between_two_bursts_of_losses_is_not_their_end() {
        let mut quality = Quality::default();
        let good = answered(40);
        assert_eq!(quality.lost(0.01, true), None, "too few to hear");
        let loss = Some(Change::Worse(Cause::Loss(23)));
        assert_eq!(quality.lost(0.228, true), loss);
        for _ in 0..3 {
            assert_eq!(changes(&mut quality, &[good; CALM - 1]), [None; CALM - 1]);
            assert_eq!(quality.lost(0.3, true), None, "told already");
        }
        let after = changes(&mut quality, &[good; CALM]);
        assert_eq!(after.last(), Some(&Some(Change::Calm)));
    }

    #[test]
    fn a_measured_loss_replaces_a_guess() {
        let mut quality = Quality::default();
        let missing = Sample::default();
        let guess = changes(&mut quality, &[answered(40), missing, missing]);
        assert_eq!(guess.last(), Some(&Some(Change::Worse(Cause::Network))));
        let loss = Some(Change::Worse(Cause::Loss(12)));
        assert_eq!(quality.lost(0.12, true), loss);
        assert_eq!(quality.lost(0.12, false), None);
    }

    #[test]
    fn what_goes_wrong_is_blamed_on_its_cause() {
        let blamed = |wrong: fn(&mut Sample, u64)| {
            let mut quality = Quality::default();
            let samples = [0, 10, 20].map(|count| {
                let mut sample = answered(40);
                wrong(&mut sample, count);
                sample
            });
            changes(&mut quality, &samples).pop().flatten()
        };
        let worse = |cause| Some(Change::Worse(cause));
        assert_eq!(blamed(|s, n| s.woken_late = n), worse(Cause::Host));
        assert_eq!(blamed(|s, n| s.gaps = n), worse(Cause::Source));
        assert_eq!(blamed(|s, n| s.worked_late = n), worse(Cause::Unknown));
        // Too few to hear.
        assert_eq!(blamed(|s, n| s.gaps = n / 5), None);
        // A host that is late makes everything late.
        let busy = |s: &mut Sample, n| {
            (s.woken_late, s.worked_late, s.gaps) = (n, n, n);
            s.round_trip = None;
        };
        assert_eq!(blamed(busy), worse(Cause::Host));
    }

    #[test]
    fn nothing_is_said_while_nothing_plays_or_about_the_connection_before() {
        let mut quality = Quality::default();
        for _ in 0..5 {
            assert_eq!(quality.take(Sample::default(), false), None);
        }
        assert_eq!(quality.take(answered(20), true), None);
        // Farther away, but steady.
        quality.new_connection();
        assert_eq!(changes(&mut quality, &[answered(250); 6]), [None; 6]);
    }
}
