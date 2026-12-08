//! How long starting and playing took, for the benchmark command.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Samples the percentiles are taken over.
const KEPT: usize = 200;

#[derive(Clone, Copy, Debug)]
pub enum Stage {
    /// Turning what was typed into a track.
    Query,
    /// Finding the stream of a track.
    Resolve,
    /// Opening that stream.
    Open,
}

#[derive(Default)]
struct Series {
    first: Duration,
    count: u64,
    recent: VecDeque<Duration>,
}

/// One stage so far; the percentiles cover the latest samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub count: u64,
    /// The cold one.
    pub first: Duration,
    pub median: Duration,
    pub p95: Duration,
}

pub struct Timings {
    began: Instant,
    checked: OnceLock<Duration>,
    ready: OnceLock<Duration>,
    stages: Mutex<[Series; 3]>,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            began: Instant::now(),
            checked: OnceLock::new(),
            ready: OnceLock::new(),
            stages: Mutex::default(),
        }
    }
}

impl Timings {
    fn stages(&self) -> MutexGuard<'_, [Series; 3]> {
        self.stages.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The startup checks have passed.
    pub fn mark_checked(&self) {
        // Only the first time is the startup.
        let _ = self.checked.set(self.began.elapsed());
    }

    /// Discord accepts commands.
    pub fn mark_ready(&self) {
        let _ = self.ready.set(self.began.elapsed());
    }

    pub fn checked(&self) -> Option<Duration> {
        self.checked.get().copied()
    }

    pub fn ready(&self) -> Option<Duration> {
        self.ready.get().copied()
    }

    pub fn record(&self, stage: Stage, took: Duration) {
        let series = &mut self.stages()[stage as usize];
        if series.count == 0 {
            series.first = took;
        }
        series.count += 1;
        if series.recent.len() == KEPT {
            series.recent.pop_front();
        }
        series.recent.push_back(took);
    }

    pub fn summary(&self, stage: Stage) -> Option<Summary> {
        let stages = self.stages();
        let series = &stages[stage as usize];
        let mut sorted: Vec<Duration> = series.recent.iter().copied().collect();
        let (count, first) = (series.count, series.first);
        drop(stages);
        sorted.sort_unstable();
        // Nearest rank.
        let rank = |percent: usize| {
            let index = (sorted.len() * percent).div_ceil(100).saturating_sub(1);
            sorted.get(index).copied()
        };
        Some(Summary {
            count,
            first,
            median: rank(50)?,
            p95: rank(95)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_first_sample_is_kept_apart_from_the_recent_percentiles() {
        let timings = Timings::default();
        assert_eq!(timings.summary(Stage::Query), None);
        timings.record(Stage::Query, ms(900));
        for n in 1..=KEPT as u64 {
            timings.record(Stage::Query, ms(n));
        }
        assert_eq!(
            timings.summary(Stage::Query),
            Some(Summary {
                count: KEPT as u64 + 1,
                first: ms(900),
                median: ms(100),
                p95: ms(190),
            })
        );
        assert_eq!(timings.summary(Stage::Open), None);
    }
}
