//! Several bot accounts run by one process, so that a server can listen in
//! more than one voice channel. Slash commands, controls and mentions name
//! their bot; a prefix command reaches all of them and exactly one must answer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serenity::all::{Cache, ChannelId, GuildId};

/// Longer than it takes one message to reach every account.
const CLAIM_KEPT: Duration = Duration::from_secs(60);

/// Where an account stands in a server: `None` when it is not a member,
/// otherwise the voice channel it is in, if any.
type Standing = Option<Option<u64>>;

pub struct Fleet {
    members: Vec<OnceLock<Arc<Cache>>>,
    /// Message to the account that answers it.
    claims: Mutex<HashMap<u64, (Instant, usize)>>,
}

/// The account in the caller's voice channel, else the first one free to join
/// it, else the first one present.
fn elect(accounts: &[Standing], caller: Option<u64>) -> Option<usize> {
    let find = |wanted: Standing| accounts.iter().position(|a| *a == wanted);
    caller
        .and_then(|channel| find(Some(Some(channel))).or_else(|| find(Some(None))))
        .or_else(|| accounts.iter().position(Option::is_some))
}

impl Fleet {
    pub fn new(size: usize) -> Self {
        Self {
            members: (0..size).map(|_| OnceLock::new()).collect(),
            claims: Mutex::default(),
        }
    }

    pub fn attach(&self, index: usize, cache: Arc<Cache>) {
        if let Some(member) = self.members.get(index) {
            // Attached once, right after the client is built.
            let _ = member.set(cache);
        }
    }

    /// The user ids of the accounts.
    pub(super) fn ids(&self) -> Vec<u64> {
        self.members
            .iter()
            .filter_map(OnceLock::get)
            .map(|cache| cache.current_user().id.get())
            .collect()
    }

    fn standing(&self, guild: GuildId) -> Vec<Standing> {
        self.members
            .iter()
            .map(|member| {
                let cache = member.get()?;
                let own = cache.current_user().id;
                let guild = cache.guild(guild)?;
                Some(
                    guild
                        .voice_states
                        .get(&own)
                        .and_then(|s| s.channel_id)
                        .map(ChannelId::get),
                )
            })
            .collect()
    }

    /// Decided once per message: the first account to ask settles it, so that
    /// what that account then does cannot change the answer for the others.
    fn claim(&self, message: u64, decide: impl FnOnce() -> usize) -> usize {
        let mut claims = self.claims.lock().unwrap_or_else(PoisonError::into_inner);
        claims.retain(|_, (made, _)| made.elapsed() < CLAIM_KEPT);
        claims
            .entry(message)
            .or_insert_with(|| (Instant::now(), decide()))
            .1
    }

    /// Whether account `index` is the one to answer a prefix command.
    pub(super) fn answers(
        &self,
        index: usize,
        message: u64,
        guild: GuildId,
        caller: Option<u64>,
    ) -> bool {
        self.members.len() < 2
            || self.claim(message, || {
                elect(&self.standing(guild), caller).unwrap_or(index)
            }) == index
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABSENT: Standing = None;
    const FREE: Standing = Some(None);

    #[test]
    fn the_account_in_the_callers_channel_answers_then_a_free_one() {
        let busy = |channel| Some(Some(channel));
        assert_eq!(elect(&[FREE, busy(7)], Some(7)), Some(1));
        assert_eq!(elect(&[busy(8), FREE, FREE], Some(7)), Some(1));
        assert_eq!(elect(&[ABSENT, busy(8), FREE], Some(7)), Some(2));
        // Everyone is taken: one of them still has to say so.
        assert_eq!(elect(&[ABSENT, busy(8), busy(9)], Some(7)), Some(1));
        // A caller outside voice gets the first account present.
        assert_eq!(elect(&[ABSENT, busy(8), FREE], None), Some(1));
        assert_eq!(elect(&[ABSENT], Some(7)), None);
    }

    #[test]
    fn a_message_is_decided_once() {
        let fleet = Fleet::new(2);
        assert_eq!(fleet.claim(1, || 0), 0);
        assert_eq!(fleet.claim(1, || 1), 0);
        assert_eq!(fleet.claim(2, || 1), 1);
    }
}
