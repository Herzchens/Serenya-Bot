//! The parts of YouTube videos that are not music, as told by SponsorBlock.
//! Nothing ever waits for its answer: a track starts whole if there is none yet.

use std::fmt::Write;
use std::ops::Range;
use std::time::{Duration, Instant};

use resonare::{ProviderId, TrackInfo};
use serde::{Deserialize, Serialize};
use serenya_audio::Cuts;
use serenya_store::Store;
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use tokio::sync::{Semaphore, oneshot};
use tokio::task::JoinHandle;

use super::{Services, lock};

/// What is asked for. Intros and outros are left alone: they are often music.
const QUERY: &str = "categories=[%22music_offtopic%22,%22sponsor%22,%22selfpromo%22,\
                     %22interaction%22]&actionTypes=[%22skip%22]";
const CATEGORIES: [&str; 4] = ["music_offtopic", "sponsor", "selfpromo", "interaction"];
const TIMEOUT: Duration = Duration::from_secs(5);
/// An answer covers every video whose hash begins like the one asked for.
const LARGEST_ANSWER: usize = 1024 * 1024;
const AT_ONCE: usize = 2;
/// After that many failures in a row nobody is asked for a while.
const FAILURES: u32 = 3;
const REST: Duration = Duration::from_mins(5);
/// How long an answer is relied on, with segments and without.
const FOUND_LASTS: Duration = Duration::from_hours(7 * 24);
const NOTHING_LASTS: Duration = Duration::from_hours(24);

/// The video was as long as this when its segments were marked, or they are
/// for another cut of it.
const SAME_LENGTH: Duration = Duration::from_secs(2);
/// A shorter part is less of a nuisance than the jump over it.
const SHORTEST: Duration = Duration::from_secs(1);
/// What is left between two parts, or before the first, is left out with them.
const EDGE: Duration = Duration::from_millis(500);
/// The same after the last one. The length is known in whole seconds only.
const TAIL: Duration = Duration::from_millis(1500);
/// Marks that leave less of the track than this are not believed.
const LEAST_LEFT: Duration = Duration::from_mins(1);
const MOST_CUT_PERCENT: u32 = 70;

/// A marked part, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) struct Segment {
    start: f64,
    end: f64,
    /// Length of the video it was marked in. 0 when that is not known.
    video: f64,
}

#[derive(Deserialize)]
struct Video {
    #[serde(rename = "videoID")]
    id: String,
    segments: Vec<Marked>,
}

#[derive(Deserialize)]
struct Marked {
    category: String,
    #[serde(rename = "actionType")]
    action: String,
    segment: (f64, f64),
    #[serde(rename = "videoDuration", default)]
    video: f64,
}

/// What to leave out of a track of `length`.
pub(super) fn cuts(segments: &[Segment], length: Duration) -> Cuts {
    let time = |s: f64| Duration::try_from_secs_f64(s).ok();
    let mut parts: Vec<Range<Duration>> = segments
        .iter()
        .filter_map(|segment| {
            let (start, end) = (time(segment.start)?, time(segment.end)?);
            let video = time(segment.video)?;
            let fits = match video.is_zero() {
                true => end <= length + SAME_LENGTH,
                false => video.abs_diff(length) <= SAME_LENGTH,
            };
            (fits && start < end && start < length).then(|| start..end.min(length))
        })
        .collect();
    parts.sort_by_key(|part| part.start);
    let mut joined: Vec<Range<Duration>> = Vec::new();
    for part in parts {
        match joined.last_mut() {
            Some(last) if part.start <= last.end + EDGE => last.end = last.end.max(part.end),
            _ => joined.push(part),
        }
    }
    joined.retain(|part| part.end - part.start >= SHORTEST);
    let cut: Duration = joined.iter().map(|part| part.end - part.start).sum();
    if cut * 100 > length * MOST_CUT_PERCENT || length.saturating_sub(cut) < LEAST_LEFT {
        return Cuts::default();
    }
    Cuts::new(joined.into_iter().map(|part| {
        let start = match part.start {
            start if start < EDGE => Duration::ZERO,
            start => start,
        };
        let end = match part.end {
            end if end + TAIL >= length => Duration::MAX,
            end => end,
        };
        start..end
    }))
}

/// The video that `track` is, if it is one.
fn video_of(track: &TrackInfo) -> Option<&str> {
    let youtube = matches!(
        track.provider,
        ProviderId::YouTube | ProviderId::YouTubeMusic
    );
    (youtube && !track.live && !track.id.is_empty()).then_some(track.id.as_str())
}

#[derive(Default)]
struct Trouble {
    failures: u32,
    until: Option<Instant>,
}

/// A client of the SponsorBlock API.
pub struct Segments {
    client: reqwest::Client,
    /// Without a slash at its end.
    server: String,
    places: Semaphore,
    trouble: Mutex<Trouble>,
}

#[derive(Debug, thiserror::Error)]
enum Unanswered {
    #[error("{0}")]
    Request(reqwest::Error),
    #[error("the server answered with status {0}")]
    Status(reqwest::StatusCode),
    #[error("the answer is too large")]
    TooLarge,
    #[error("the answer cannot be read: {0}")]
    Unreadable(#[from] serde_json::Error),
}

impl From<reqwest::Error> for Unanswered {
    fn from(error: reqwest::Error) -> Self {
        Self::Request(error.without_url())
    }
}

impl Segments {
    pub fn new(client: reqwest::Client, server: &str) -> Self {
        Self {
            client,
            server: server.trim_end_matches('/').to_owned(),
            places: Semaphore::new(AT_ONCE),
            trouble: Mutex::default(),
        }
    }

    fn rests(&self) -> bool {
        let trouble = lock(&self.trouble);
        trouble.until.is_some_and(|until| Instant::now() < until)
    }

    /// The server learns the beginning of a hash, not which video plays.
    async fn ask(&self, video: &str) -> Result<Vec<Segment>, Unanswered> {
        let hash = Sha256::digest(video.as_bytes());
        let mut url = format!("{}/api/skipSegments/", self.server);
        for byte in &hash[..2] {
            let _ = write!(url, "{byte:02x}");
        }
        url.push('?');
        url.push_str(QUERY);
        let mut response = self.client.get(url).timeout(TIMEOUT).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(Vec::new());
        }
        if !response.status().is_success() {
            return Err(Unanswered::Status(response.status()));
        }
        let mut body = Vec::new();
        while let Some(part) = response.chunk().await? {
            if body.len() + part.len() > LARGEST_ANSWER {
                return Err(Unanswered::TooLarge);
            }
            body.extend_from_slice(&part);
        }
        let videos: Vec<Video> = serde_json::from_slice(&body)?;
        let marked = videos.into_iter().filter(|v| v.id == video);
        Ok(marked
            .flat_map(|video| video.segments)
            .filter(|m| m.action == "skip" && CATEGORIES.contains(&m.category.as_str()))
            .map(|m| Segment {
                start: m.segment.0,
                end: m.segment.1,
                video: m.video,
            })
            .collect())
    }

    /// Asks the server and remembers its answer. `None` when there is none.
    async fn fetch(&self, store: &Store, video: String) -> Option<Vec<Segment>> {
        let _place = self.places.acquire().await.ok()?;
        if self.rests() {
            return None;
        }
        let answer = self.ask(&video).await;
        {
            let mut trouble = lock(&self.trouble);
            match &answer {
                Ok(_) => *trouble = Trouble::default(),
                Err(_) => {
                    trouble.failures += 1;
                    if trouble.failures >= FAILURES {
                        *trouble = Trouble {
                            failures: 0,
                            until: Some(Instant::now() + REST),
                        };
                    }
                }
            }
        }
        let found = answer
            .inspect_err(|error| {
                tracing::warn!(%error, "SponsorBlock does not answer; the video plays whole");
            })
            .ok()?;
        match serde_json::to_string(&found) {
            Ok(text) => {
                if let Err(error) = store.keep_segments(video, text).await {
                    tracing::warn!(%error, "cannot remember what SponsorBlock said");
                }
            }
            Err(error) => tracing::warn!(%error, "cannot write down what SponsorBlock said"),
        }
        Some(found)
    }
}

/// A recent answer from the database, which takes well under a millisecond.
async fn remembered(store: &Store, video: &str) -> Option<Vec<Segment>> {
    let known = store
        .segments(video.to_owned())
        .await
        .inspect_err(|error| tracing::warn!(%error, "cannot read what SponsorBlock said"))
        .ok()??;
    let segments: Vec<Segment> = serde_json::from_str(&known.found)
        .inspect_err(|error| tracing::warn!(%error, "cannot read what SponsorBlock said"))
        .ok()?;
    let lasts = match segments.is_empty() {
        true => NOTHING_LASTS,
        false => FOUND_LASTS,
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let age = now
        .ok()?
        .as_secs()
        .checked_sub(known.asked_at.try_into().ok()?)?;
    (age < lasts.as_secs()).then_some(segments)
}

/// Work that is given up with whatever wanted its result.
pub(super) struct Task(JoinHandle<()>);

impl Task {
    pub fn spawn(work: impl Future<Output = ()> + Send + 'static) -> Self {
        Self(crate::logging::spawn(work))
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// An answer that is still to come.
pub(super) struct Pending {
    pub answer: oneshot::Receiver<Vec<Segment>>,
    pub task: Task,
}

/// What is known about the parts of one video.
pub(super) enum Asked {
    Known(Vec<Segment>),
    Pending(Pending),
}

impl Asked {
    /// Waits for nothing.
    pub fn now(self) -> (Vec<Segment>, Option<Pending>) {
        match self {
            Self::Known(segments) => (segments, None),
            Self::Pending(mut pending) => match pending.answer.try_recv() {
                Ok(segments) => (segments, None),
                Err(oneshot::error::TryRecvError::Empty) => (Vec::new(), Some(pending)),
                Err(oneshot::error::TryRecvError::Closed) => (Vec::new(), None),
            },
        }
    }
}

impl Services {
    /// Begins to find out what is not music in `track`, unless `guild` wants
    /// all of it.
    pub(super) async fn ask_segments(&self, guild: u64, track: &TrackInfo) -> Option<Asked> {
        let segments = self.segments.clone()?;
        let video = video_of(track)?.to_owned();
        match self.store.guild_settings(guild).await {
            Ok(settings) if !settings.skip_segments => return None,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "cannot read server settings");
                return None;
            }
        }
        if let Some(known) = remembered(&self.store, &video).await {
            return Some(Asked::Known(known));
        }
        if segments.rests() {
            return None;
        }
        let store = self.store.clone();
        let (reply, answer) = oneshot::channel();
        let task = Task::spawn(async move {
            if let Some(found) = segments.fetch(&store, video).await {
                // Nobody waits any more when the track was skipped.
                let _ = reply.send(found);
            }
        });
        Some(Asked::Pending(Pending { answer, task }))
    }

    /// Asks for a track whose turn comes later, so that the answer is there.
    pub(super) async fn foresee_segments(&self, guild: u64, track: &TrackInfo) {
        if let Some(Asked::Pending(pending)) = self.ask_segments(guild, track).await {
            // Why there is none was reported where it was asked for.
            let _ = pending.answer.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn segment(start: f64, end: f64, video: f64) -> Segment {
        Segment { start, end, video }
    }

    fn left_out(segments: &[Segment], length: u64) -> (Duration, Duration) {
        let length = SECOND * length as u32;
        let cuts = cuts(segments, length);
        (cuts.start(Duration::ZERO), cuts.total(length))
    }

    #[test]
    fn the_parts_of_a_music_video_are_left_out() {
        // What is marked in a real one.
        let marked = [
            segment(268.1, 292.9, 293.0),
            segment(0.0, 35.0, 293.0),
            segment(245.1, 253.0, 293.0),
        ];
        let (start, total) = left_out(&marked, 293);
        assert_eq!(start, SECOND * 35);
        assert!(total.abs_diff(Duration::from_secs_f64(67.8)) < SECOND / 2);
        let all = cuts(&marked, SECOND * 293);
        assert_eq!(all.end(SECOND * 293), Duration::from_secs_f64(268.1));
    }

    /// YouTube tells whole seconds, and more than there are.
    #[test]
    fn nothing_is_left_after_a_part_at_the_end() {
        let length = SECOND * 321;
        let cuts = cuts(&[segment(279.604, 320.441, 320.441)], length);
        assert_eq!(cuts.end(length), Duration::from_secs_f64(279.604));
    }

    #[test]
    fn marks_of_another_version_or_without_sense_are_not_believed() {
        let nothing = (Duration::ZERO, Duration::ZERO);
        // The video was longer then.
        assert_eq!(left_out(&[segment(0.0, 30.0, 240.0)], 200), nothing);
        // Nobody knows how long it was, but not that short.
        assert_eq!(left_out(&[segment(150.0, 230.0, 0.0)], 200), nothing);
        assert_eq!(left_out(&[segment(0.0, 30.0, 0.0)], 200).0, SECOND * 30);
        for bad in [
            segment(30.0, 30.0, 200.0),
            segment(40.0, 30.0, 200.0),
            segment(-5.0, 30.0, 200.0),
            segment(f64::NAN, 30.0, 200.0),
            segment(0.0, f64::INFINITY, 200.0),
            segment(0.0, 0.7, 200.0),
        ] {
            assert_eq!(left_out(&[bad], 200), nothing, "{bad:?}");
        }
    }

    #[test]
    fn too_much_is_not_left_out() {
        let nothing = (Duration::ZERO, Duration::ZERO);
        assert_eq!(left_out(&[segment(0.0, 150.0, 200.0)], 200), nothing);
        assert_eq!(left_out(&[segment(0.0, 40.0, 90.0)], 90), nothing);
        // Those that overlap count once.
        let twice = [segment(0.0, 120.0, 200.0), segment(10.0, 130.0, 200.0)];
        assert_eq!(left_out(&twice, 200).1, SECOND * 130);
    }
}
