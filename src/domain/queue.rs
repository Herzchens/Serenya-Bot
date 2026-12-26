//! Pure playback queue: current entry, waiting entries, session history and
//! loop behaviour. No I/O, no clocks.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};

use rand::RngExt;
use resonare::{MatchMode, TrackInfo};

pub type UserId = u64;

/// Bounded session history used by `previous` and autoplay exclusions. It holds
/// what actually played, not what a skip or jump passed over.
pub const SESSION_HISTORY_LIMIT: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntryId(pub u64);

impl EntryId {
    /// Never the same twice while the bot runs, so that a control left over
    /// from a session that ended finds nothing in the next one.
    fn next() -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Self(LAST.fetch_add(1, Ordering::Relaxed) + 1)
    }
}

/// One queued playback of a track. Identity is the entry, not the track.
#[derive(Debug, Clone)]
pub struct Entry {
    pub id: EntryId,
    pub track: TrackInfo,
    /// Controls the entry and supplies the filter profile.
    pub owner: UserId,
    /// Who asked for it (differs for autoplay and administrative additions).
    pub requester: UserId,
    /// The command invocation that created it.
    pub order: u64,
    pub mode: MatchMode,
    pub autoplay: bool,
}

/// Request to create entries; ids are assigned by the queue.
#[derive(Debug, Clone)]
pub struct NewEntry {
    pub track: TrackInfo,
    pub owner: UserId,
    pub requester: UserId,
    pub mode: MatchMode,
    pub autoplay: bool,
}

impl NewEntry {
    pub fn by(user: UserId, track: TrackInfo, mode: MatchMode) -> Self {
        Self {
            track,
            owner: user,
            requester: user,
            mode,
            autoplay: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoopMode {
    #[default]
    Off,
    Track,
    /// "queue" and "all" are the same mode.
    Queue,
}

impl LoopMode {
    /// What follows when nobody says which mode to take.
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Track,
            Self::Track => Self::Queue,
            Self::Queue => Self::Off,
        }
    }
}

/// Why the current entry stopped being current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Played to the end.
    Natural,
    /// Skip, jump or seek past the end.
    Skipped,
    /// Could not be played.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerPosition {
    Now,
    Next,
    /// 1-based waiting position.
    Index(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueueError {
    #[error("{}", crate::tr!("error.nothing_playing"))]
    NothingPlaying,
    #[error("{}", crate::tr!("error.queue_empty"))]
    Empty,
    #[error("{}", crate::tr!("error.position_out", position = .0))]
    OutOfRange(usize),
    #[error("{}", crate::tr!("error.skip_limit", available = .available))]
    NotEnough { available: usize },
    #[error("{}", crate::tr!("error.queue_full", limit = .0))]
    Full(usize),
    #[error("{}", crate::tr!("error.queue_changed"))]
    Stale,
}

/// Room an emptied queue keeps; a large import gives the rest back.
const KEPT_CAPACITY: usize = 64;

#[derive(Debug, Default)]
pub struct Queue {
    current: Option<Entry>,
    waiting: VecDeque<Entry>,
    history: VecDeque<Entry>,
    pub loop_mode: LoopMode,
    next_order: u64,
    revision: u64,
    /// The newest entry when waiting entries were last added or put back.
    grown: u64,
}

impl Queue {
    pub fn current(&self) -> Option<&Entry> {
        self.current.as_ref()
    }

    /// To add what is only known once it plays.
    pub fn current_track(&mut self) -> Option<&mut TrackInfo> {
        self.current.as_mut().map(|entry| &mut entry.track)
    }

    pub fn waiting(&self) -> impl ExactSizeIterator<Item = &Entry> + DoubleEndedIterator {
        self.waiting.iter()
    }

    pub fn len(&self) -> usize {
        self.waiting.len()
    }

    pub fn is_empty(&self) -> bool {
        self.current.is_none() && self.waiting.is_empty()
    }

    pub fn history(&self) -> impl DoubleEndedIterator<Item = &Entry> {
        self.history.iter()
    }

    /// Changes whenever waiting positions may refer to different entries.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn touch(&mut self) {
        self.revision += 1;
    }

    /// Changes whenever the queue gains entries, and is never the same in two
    /// sessions. Playing on or removing entries leaves it as it is.
    pub fn grown(&self) -> u64 {
        self.grown
    }

    fn grow(&mut self) {
        self.grown = EntryId::next().0;
        self.touch();
    }

    /// Fills in the entries that knew only the link of `track`.
    pub fn describe(&mut self, track: &TrackInfo) {
        let entries = self.current.iter_mut().chain(&mut self.waiting);
        for entry in entries.chain(&mut self.history) {
            let known = &mut entry.track;
            if known.title.is_empty() && known.provider == track.provider && known.id == track.id {
                *known = track.clone();
            }
        }
    }

    /// Entry at a 1-based waiting position.
    pub fn at(&self, position: usize) -> Result<&Entry, QueueError> {
        position
            .checked_sub(1)
            .and_then(|i| self.waiting.get(i))
            .ok_or(QueueError::OutOfRange(position))
    }

    fn make(&mut self, new: NewEntry, order: u64) -> Entry {
        Entry {
            id: EntryId::next(),
            order,
            track: new.track,
            owner: new.owner,
            requester: new.requester,
            mode: new.mode,
            autoplay: new.autoplay,
        }
    }

    fn room(&self, adding: usize, limit: usize) -> Result<(), QueueError> {
        (self.waiting.len() + adding <= limit)
            .then_some(())
            .ok_or(QueueError::Full(limit))
    }

    /// Appends one order. Rejected as a whole when it would exceed `limit`.
    /// User-added entries take precedence over pending autoplay entries.
    pub fn push(
        &mut self,
        entries: Vec<NewEntry>,
        limit: usize,
    ) -> Result<Vec<EntryId>, QueueError> {
        let user_order = entries.iter().any(|e| !e.autoplay);
        let autoplay_waiting = self.waiting.iter().filter(|e| e.autoplay).count();
        if user_order {
            self.room(entries.len().saturating_sub(autoplay_waiting), limit)?;
            self.waiting.retain(|e| !e.autoplay);
        } else {
            self.room(entries.len(), limit)?;
        }
        self.next_order += 1;
        let order = self.next_order;
        let mut ids = Vec::with_capacity(entries.len());
        for new in entries {
            let entry = self.make(new, order);
            ids.push(entry.id);
            self.waiting.push_back(entry);
        }
        self.grow();
        Ok(ids)
    }

    /// Makes the first waiting entry current when idle.
    pub fn start(&mut self) -> Option<&Entry> {
        if self.current.is_none() {
            self.current = self.waiting.pop_front();
            if self.current.is_some() {
                self.touch();
            }
        }
        self.current.as_ref()
    }

    fn remember(&mut self, entry: Entry) {
        if self.history.len() == SESSION_HISTORY_LIMIT {
            self.history.pop_front();
        }
        self.history.push_back(entry);
    }

    fn retire(&mut self, entry: Entry, ending: Ending) {
        match ending {
            Ending::Failed => {}
            Ending::Skipped => self.remember(entry),
            Ending::Natural => {
                if self.loop_mode == LoopMode::Queue {
                    self.waiting.push_back(entry.clone());
                }
                self.remember(entry);
            }
        }
    }

    /// The entry [`advance`](Self::advance) would play after a natural end.
    pub fn upcoming(&self) -> Option<&Entry> {
        let current = self.current.as_ref()?;
        match self.loop_mode {
            LoopMode::Track => Some(current),
            LoopMode::Queue => self.waiting.front().or(Some(current)),
            LoopMode::Off => self.waiting.front(),
        }
    }

    /// The first `count` entries that would play after a natural end.
    pub fn following(&self, count: usize) -> Vec<Entry> {
        match self.loop_mode {
            LoopMode::Off | LoopMode::Queue if !self.waiting.is_empty() => {
                self.waiting.iter().take(count).cloned().collect()
            }
            _ => self.upcoming().into_iter().cloned().collect(),
        }
    }

    /// Drops what autoplay added and has not played.
    pub fn drop_suggestions(&mut self) {
        let before = self.waiting.len();
        self.waiting.retain(|e| !e.autoplay);
        if self.waiting.len() != before {
            self.touch();
        }
    }

    /// Ends the current entry and returns the one to play next, which is the
    /// same entry when it loops.
    pub fn advance(&mut self, ending: Ending) -> Option<&Entry> {
        if ending == Ending::Natural && self.loop_mode == LoopMode::Track && self.current.is_some()
        {
            return self.current.as_ref();
        }
        if let Some(entry) = self.current.take() {
            self.retire(entry, ending);
        }
        self.current = self.waiting.pop_front();
        self.touch();
        self.current.as_ref()
    }

    /// Entries a skip of `amount` would pass over: current first.
    pub fn skip_targets(&self, amount: usize) -> Result<Vec<&Entry>, QueueError> {
        let Some(current) = &self.current else {
            return Err(QueueError::NothingPlaying);
        };
        let available = 1 + self.waiting.len();
        if amount == 0 || amount > available {
            return Err(QueueError::NotEnough { available });
        }
        Ok(std::iter::once(current)
            .chain(self.waiting.iter().take(amount - 1))
            .collect())
    }

    pub fn skip(&mut self, amount: usize) -> Result<Option<&Entry>, QueueError> {
        self.skip_targets(amount)?;
        if let Some(entry) = self.current.take() {
            self.remember(entry);
        }
        // Passed over, never played: not part of what `previous` goes back to.
        self.waiting.drain(..amount - 1);
        self.current = self.waiting.pop_front();
        self.touch();
        Ok(self.current.as_ref())
    }

    /// Starts the waiting entry at `position`.
    pub fn jump(&mut self, position: usize) -> Result<Option<&Entry>, QueueError> {
        self.at(position)?;
        if self.current.is_some() {
            // Passes the current entry plus `position - 1` waiting ones.
            self.skip(position)?;
        } else {
            self.waiting.drain(..position - 1);
            self.current = self.waiting.pop_front();
            self.touch();
        }
        Ok(self.current.as_ref())
    }

    /// Goes back `amount` entries in session history. The interrupted entry
    /// returns to the front of the queue. Refused as a whole when the queue
    /// would grow past `limit`.
    pub fn previous(&mut self, amount: usize, limit: usize) -> Result<&Entry, QueueError> {
        let available = self.history.len();
        if amount == 0 || amount > available {
            return Err(QueueError::NotEnough { available });
        }
        // Under queue looping an entry can have played more than once, be
        // waiting again and be current: it comes back once, where it is due
        // first.
        let back = self.history.len() - amount;
        let mut due: HashSet<EntryId> = self.history.range(back..).map(|e| e.id).collect();
        let interrupted = self.current.as_ref().is_some_and(|e| !due.contains(&e.id));
        let staying = self.waiting.iter().filter(|w| !due.contains(&w.id)).count();
        // One of them becomes current.
        let waiting = staying + usize::from(interrupted) + due.len() - 1;
        if waiting > limit.max(self.waiting.len()) {
            return Err(QueueError::Full(limit));
        }

        self.waiting.retain(|w| !due.contains(&w.id));
        let interrupted = self.current.take().filter(|_| interrupted);
        // Restored entries leave history, so repeating the command moves
        // further back instead of oscillating.
        let mut restored: VecDeque<Entry> = self.history.split_off(back);
        restored.retain(|e| due.remove(&e.id));
        let target = restored
            .pop_front()
            .ok_or(QueueError::NotEnough { available })?;
        for entry in restored.into_iter().chain(interrupted).rev() {
            self.waiting.push_front(entry);
        }
        self.grow();
        Ok(self.current.insert(target))
    }

    /// Restarts the current entry, or revives the last one when idle.
    pub fn replay(&mut self) -> Result<&Entry, QueueError> {
        if self.current.is_none() {
            let last = self.history.pop_back().ok_or(QueueError::NothingPlaying)?;
            self.waiting.retain(|w| w.id != last.id);
            self.current = Some(last);
            self.touch();
        }
        self.current.as_ref().ok_or(QueueError::NothingPlaying)
    }

    /// Inserts one already resolved entry. Returns true when it must start now.
    pub fn steer(
        &mut self,
        new: NewEntry,
        position: SteerPosition,
        limit: usize,
    ) -> Result<bool, QueueError> {
        let index = match position {
            SteerPosition::Now | SteerPosition::Next => 0,
            SteerPosition::Index(p) => {
                if p == 0 || p > self.waiting.len() + 1 {
                    return Err(QueueError::OutOfRange(p));
                }
                p - 1
            }
        };
        self.room(1, limit)?;
        self.next_order += 1;
        let entry = self.make(new, self.next_order);
        self.grow();
        if position == SteerPosition::Now {
            if let Some(interrupted) = self.current.replace(entry) {
                self.waiting.push_front(interrupted);
            }
            return Ok(true);
        }
        self.waiting.insert(index, entry);
        Ok(false)
    }

    /// Validates 1-based positions and returns them sorted and unique.
    pub fn positions(&self, positions: &[usize]) -> Result<Vec<usize>, QueueError> {
        let mut sorted = positions.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        match sorted.iter().find(|p| **p == 0 || **p > self.waiting.len()) {
            Some(bad) => Err(QueueError::OutOfRange(*bad)),
            None if sorted.is_empty() => Err(QueueError::Empty),
            None => Ok(sorted),
        }
    }

    pub fn remove(&mut self, positions: &[usize]) -> Result<Vec<Entry>, QueueError> {
        let sorted = self.positions(positions)?;
        let mut removed: Vec<Entry> = sorted
            .iter()
            .rev()
            .filter_map(|p| self.waiting.remove(p - 1))
            .collect();
        removed.reverse();
        self.touch();
        Ok(removed)
    }

    /// Waiting positions owned by `user`.
    pub fn owned_positions(&self, user: UserId) -> Vec<usize> {
        self.waiting
            .iter()
            .enumerate()
            .filter(|(_, e)| e.owner == user)
            .map(|(i, _)| i + 1)
            .collect()
    }

    pub fn move_entry(&mut self, from: usize, to: usize) -> Result<(), QueueError> {
        self.at(from)?;
        self.at(to)?;
        if let Some(entry) = self.waiting.remove(from - 1) {
            self.waiting.insert(to - 1, entry);
            self.touch();
        }
        Ok(())
    }

    pub fn swap(&mut self, a: usize, b: usize) -> Result<(), QueueError> {
        self.at(a)?;
        self.at(b)?;
        self.waiting.swap(a - 1, b - 1);
        self.touch();
        Ok(())
    }

    /// Clears waiting entries only.
    pub fn clear(&mut self) -> usize {
        let count = self.waiting.len();
        self.waiting.clear();
        self.waiting.shrink_to(KEPT_CAPACITY);
        self.touch();
        count
    }

    /// Unbiased Fisher-Yates over waiting entries.
    pub fn shuffle(&mut self, rng: &mut impl RngExt) {
        let slice = self.waiting.make_contiguous();
        for i in (1..slice.len()).rev() {
            let j = rng.random_range(0..=i);
            slice.swap(i, j);
        }
        self.touch();
    }

    /// Removes waiting entries that repeat an earlier one (including the current
    /// entry): the same item of a provider, or the same ISRC. The current entry
    /// never changes.
    pub fn deduplicate(&mut self) -> usize {
        let before = self.waiting.len();
        let (mut items, mut codes) = (HashSet::new(), HashSet::new());
        let mut new = |track: &TrackInfo| {
            let item = (track.provider, track.id.clone());
            let known = items.contains(&item)
                || track.isrc.as_ref().is_some_and(|code| codes.contains(code));
            if !known {
                items.insert(item);
                codes.extend(track.isrc.clone());
            }
            !known
        };
        if let Some(current) = &self.current {
            new(&current.track);
        }
        self.waiting.retain(|entry| new(&entry.track));
        let removed = before - self.waiting.len();
        if removed > 0 {
            self.touch();
        }
        removed
    }

    /// Stop: drop the current and waiting entries and reset looping. Session
    /// history is retained for `previous` and `replay`.
    pub fn stop(&mut self) {
        if let Some(entry) = self.current.take() {
            self.remember(entry);
        }
        self.waiting.clear();
        self.waiting.shrink_to(KEPT_CAPACITY);
        self.loop_mode = LoopMode::Off;
        self.touch();
    }

    /// Forget everything (leave or join without keeping the session).
    pub fn reset(&mut self) {
        let (next_order, revision) = (self.next_order, self.revision);
        *self = Self {
            next_order,
            revision: revision + 1,
            ..Self::default()
        };
    }
}

#[cfg(test)]
mod tests;
