//! Several bot accounts run by one process, so that a server can listen in
//! more than one voice channel. Slash commands, controls and mentions name
//! their bot; a prefix command reaches all of them and exactly one must answer:
//! the one already with the caller, else the first free one in the order of the
//! configuration (`bot-token`, then the instance slots).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use serenity::all::{Cache, Event, GuildId, Http};

use super::servers::Servers;
use crate::app::{App, Reach};

/// Longer than it takes one message to reach every account.
const CLAIM_KEPT: Duration = Duration::from_secs(60);
/// Far more messages than the accounts of one process see within a second,
/// which is all the time they need to agree.
const CLAIMS_KEPT: usize = 4_096;

/// How long an account chosen to join a channel counts as being there, until
/// Discord shows it. A failed join frees it again after this.
const RESERVED: Duration = Duration::from_secs(10);

/// Where an account stands in a server: `None` when it is not a member,
/// otherwise the voice channel it is in, if any.
type Standing = Option<Option<u64>>;

/// (server, account) to the channel it is about to join.
type Reservations = HashMap<(u64, usize), (Instant, u64)>;

#[derive(Default)]
struct Claims {
    by_message: HashMap<u64, usize>,
    order: VecDeque<(Instant, u64)>,
}

/// What an account that is connected is reached by.
#[derive(Clone)]
pub(super) struct Client {
    pub cache: Arc<Cache>,
    pub http: Arc<Http>,
}

pub struct Fleet {
    /// Each account that is connected right now.
    members: Vec<RwLock<Option<Client>>>,
    apps: Vec<OnceLock<Weak<App>>>,
    /// Message to the account that answers it.
    claims: Mutex<Claims>,
    reserved: Mutex<Reservations>,
    pub(super) servers: Servers,
}

/// Whether no account is with the caller or free to come.
fn exhausted(accounts: &[Standing], caller: u64) -> bool {
    !accounts
        .iter()
        .any(|a| *a == Some(None) || *a == Some(Some(caller)))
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
            members: (0..size).map(|_| RwLock::default()).collect(),
            apps: (0..size).map(|_| OnceLock::new()).collect(),
            claims: Mutex::default(),
            reserved: Mutex::default(),
            servers: Servers::new(size),
        }
    }

    pub fn attach(&self, index: usize, cache: Arc<Cache>, http: Arc<Http>) {
        self.set(index, Some(Client { cache, http }));
    }

    /// What `index` does its work with. It stays the same.
    pub(super) fn introduce(&self, index: usize, app: Weak<App>) {
        if let Some(place) = self.apps.get(index) {
            place.get_or_init(|| app);
        }
    }

    /// A free account, held for `channel`, unless one is there already.
    fn spare(
        &self,
        guild: u64,
        standing: impl FnOnce() -> Vec<Standing>,
        channel: u64,
    ) -> Option<usize> {
        let accounts = self.expected(guild, standing);
        if accounts.contains(&Some(Some(channel))) {
            return None;
        }
        let spare = accounts.iter().position(|a| *a == Some(None))?;
        self.reserve(guild, spare, channel);
        Some(spare)
    }

    pub(super) fn stand_in(&self, guild: u64, channel: u64) -> Option<Arc<App>> {
        let index = self.spare(guild, || self.standing(GuildId::new(guild)), channel)?;
        self.apps[index].get()?.upgrade()
    }

    /// An account that is down is not chosen to answer or to join.
    pub fn detach(&self, index: usize) {
        self.set(index, None);
    }

    fn set(&self, index: usize, client: Option<Client>) {
        if let Some(member) = self.members.get(index) {
            *member.write().unwrap_or_else(PoisonError::into_inner) = client;
        }
    }

    fn connected(&self) -> impl Iterator<Item = Option<Arc<Cache>>> {
        self.members.iter().map(|member| {
            let client = member.read().unwrap_or_else(PoisonError::into_inner);
            client.as_ref().map(|c| c.cache.clone())
        })
    }

    pub(super) fn clients(&self) -> Vec<(usize, Client)> {
        let member = |member: &RwLock<Option<Client>>| {
            let client = member.read().unwrap_or_else(PoisonError::into_inner);
            client.clone()
        };
        let all = self.members.iter().map(member).enumerate();
        all.filter_map(|(at, client)| Some((at, client?))).collect()
    }

    /// The user ids of the accounts.
    pub(super) fn ids(&self) -> Vec<u64> {
        self.connected()
            .flatten()
            .map(|cache| cache.current_user().id.get())
            .collect()
    }

    pub(super) fn reach(&self) -> Reach {
        let (servers, calls) = self.servers.reach();
        Reach {
            accounts: self.connected().flatten().count(),
            servers,
            calls,
        }
    }

    /// Takes in what `account` was told. Must be called in the order of arrival.
    pub(super) fn observe(&self, account: usize, event: &Event) {
        self.servers.apply(account, event);
        // It has arrived, so that it is free as soon as it leaves.
        if let Event::VoiceStateUpdate(event) = event
            && let Some(guild) = event.voice_state.guild_id
            && event.voice_state.user_id.get() == self.servers.user(account)
            && event.voice_state.channel_id.is_some()
        {
            self.reservations().remove(&(guild.get(), account));
        }
    }

    fn reservations(&self) -> MutexGuard<'_, Reservations> {
        self.reserved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn standing(&self, guild: GuildId) -> Vec<Standing> {
        self.connected()
            .enumerate()
            .map(|(index, member)| member.and(self.servers.standing(index, guild.get())))
            .collect()
    }

    /// Counts accounts that are on their way as already there. An arrival ends
    /// the reservation, so `standing` is asked only once none can end any more:
    /// otherwise an account could seem free that is just coming in.
    fn expected(&self, guild: u64, standing: impl FnOnce() -> Vec<Standing>) -> Vec<Standing> {
        let mut reserved = self.reservations();
        let mut accounts = standing();
        reserved.retain(|_, (made, _)| made.elapsed() < RESERVED);
        for (index, account) in accounts.iter_mut().enumerate() {
            if *account == Some(None)
                && let Some(&(_, channel)) = reserved.get(&(guild, index))
            {
                *account = Some(Some(channel));
            }
        }
        accounts
    }

    fn reserve(&self, guild: u64, index: usize, channel: u64) {
        self.reservations()
            .insert((guild, index), (Instant::now(), channel));
    }

    /// The account to answer, holding it for `channel` when it is to join it.
    fn choose(
        &self,
        guild: u64,
        standing: impl FnOnce() -> Vec<Standing>,
        caller: Option<u64>,
        joins: bool,
    ) -> Option<usize> {
        let accounts = self.expected(guild, standing);
        let chosen = elect(&accounts, caller)?;
        if joins
            && let Some(channel) = caller
            && accounts[chosen] == Some(None)
        {
            self.reserve(guild, chosen, channel);
        }
        Some(chosen)
    }

    /// Whether there are several accounts here and all of them are taken by
    /// other voice channels.
    pub(super) fn all_busy(&self, guild: u64, caller: u64) -> bool {
        self.members.len() > 1
            && exhausted(
                &self.expected(guild, || self.standing(GuildId::new(guild))),
                caller,
            )
    }

    /// Whether one of the accounts belongs to this application and is a member
    /// of the server.
    pub(super) fn has(&self, guild: u64, application: u64) -> bool {
        let standing = self.standing(GuildId::new(guild));
        self.connected().zip(standing).any(|(cache, standing)| {
            standing.is_some() && cache.is_some_and(|c| c.current_user().id.get() == application)
        })
    }

    /// Decided once per message: the first account to ask settles it, so that
    /// what that account then does cannot change the answer for the others.
    fn claim(&self, message: u64, decide: impl FnOnce() -> usize) -> usize {
        let mut claims = self.claims.lock().unwrap_or_else(PoisonError::into_inner);
        // Oldest first, so that only what is dropped is looked at.
        while let Some(&(made, oldest)) = claims.order.front() {
            if made.elapsed() < CLAIM_KEPT && claims.order.len() < CLAIMS_KEPT {
                break;
            }
            claims.order.pop_front();
            claims.by_message.remove(&oldest);
        }
        if let Some(&account) = claims.by_message.get(&message) {
            return account;
        }
        let account = decide();
        claims.by_message.insert(message, account);
        claims.order.push_back((Instant::now(), message));
        account
    }

    /// Whether account `index` is the one to answer a prefix command.
    pub(super) fn answers(
        &self,
        index: usize,
        message: u64,
        guild: GuildId,
        caller: Option<u64>,
        joins: bool,
    ) -> bool {
        self.members.len() < 2
            || self.claim(message, || {
                self.choose(guild.get(), || self.standing(guild), caller, joins)
                    .unwrap_or(index)
            }) == index
    }
}

#[cfg(test)]
mod tests {
    use super::super::servers::tests::{ALICE, GUILD, create, event, member, ready, voice};
    use super::*;

    const ABSENT: Standing = None;
    const FREE: Standing = Some(None);

    #[test]
    fn claims_are_bounded_and_the_latest_still_agree() {
        let fleet = Fleet::new(2);
        for message in 0..10_000 {
            assert_eq!(fleet.claim(message, || 1), 1);
        }
        assert_eq!(fleet.claim(9_999, || 0), 1);
        let claims = fleet.claims.lock().unwrap();
        assert!(claims.by_message.len() <= CLAIMS_KEPT);
        assert_eq!(claims.by_message.len(), claims.order.len());
    }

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

    #[test]
    fn a_prefix_command_is_answered_by_exactly_one_account() {
        let fleet = Fleet::new(3);
        let guild = GuildId::new(1);
        for (message, first) in [(10, 2), (11, 0)] {
            let order = [first, (first + 1) % 3, (first + 2) % 3, first];
            let answered: Vec<_> = order
                .iter()
                .map(|&index| fleet.answers(index, message, guild, Some(7), true))
                .collect();
            assert_eq!(answered, [true, false, false, true]);
        }
        assert!(Fleet::new(1).answers(0, 10, guild, None, false));
    }

    #[test]
    fn only_a_free_account_stands_in_and_only_one() {
        let fleet = Fleet::new(3);
        let busy = |channel| Some(Some(channel));
        // A was taken from channel 1 to channel 2.
        let now = vec![busy(2), ABSENT, FREE];
        assert_eq!(fleet.spare(5, || now.clone(), 1), Some(2));
        // C is on its way.
        assert_eq!(fleet.spare(5, || now, 1), None);
        assert_eq!(fleet.spare(6, || vec![busy(2), busy(3), ABSENT], 1), None);
    }

    #[test]
    fn accounts_are_taken_in_order_and_returned_when_free() {
        let fleet = Fleet::new(3);
        let busy = |channel| Some(Some(channel));
        // A is in channel 1; B and C are free.
        let now = vec![busy(1), FREE, FREE];
        assert_eq!(fleet.choose(5, || now.clone(), Some(2), true), Some(1));
        // Before Discord shows B anywhere, the next channel still gets C.
        assert_eq!(fleet.choose(5, || now.clone(), Some(3), true), Some(2));
        // Someone else in B's channel is B's.
        assert_eq!(fleet.choose(5, || now.clone(), Some(2), true), Some(1));
        // Nobody is left for a fourth channel.
        assert!(exhausted(&fleet.expected(5, || now), 4));
        // A left while B is playing: A is next again.
        assert_eq!(
            fleet.choose(6, || vec![FREE, busy(2), FREE], Some(9), true),
            Some(0)
        );
        // A command that does not join holds nothing.
        let idle = vec![FREE, FREE];
        assert_eq!(fleet.choose(7, || idle.clone(), Some(1), false), Some(0));
        assert_eq!(fleet.choose(7, || idle, Some(2), true), Some(0));
    }

    /// Each account hears of every message and of its own moves on a thread of
    /// its own, in another order than the others.
    #[test]
    fn a_hundred_accounts_share_out_as_many_rooms_again_and_again() {
        const ACCOUNTS: usize = 120;
        const ROUNDS: u64 = 12;
        let user = |account: usize| 10_000 + account as u64;
        let fleet = Fleet::new(ACCOUNTS);
        for account in 0..ACCOUNTS {
            fleet.attach(account, Arc::default(), Arc::new(Http::new("t")));
            fleet.observe(account, &ready(user(account), &[GUILD], [0, 1]));
            fleet.observe(account, &create(GUILD, vec![], vec![]));
        }
        let moved = |who: u64, room: Option<u64>| {
            event(
                "VOICE_STATE_UPDATE",
                voice(who, room, Some(member(who, who >= 10_000))),
            )
        };
        let guild = GuildId::new(GUILD);
        for round in 0..ROUNDS {
            // Another room for each account than in the round before.
            let room = |at: usize| 1_000 + (at as u64 * 7 + round * 11) % ACCOUNTS as u64;
            let message = |at: usize| round * 1_000 + at as u64;
            let start = std::sync::Barrier::new(ACCOUNTS + 1);
            let answered: Vec<(usize, u64)> = std::thread::scope(|scope| {
                let accounts: Vec<_> = (0..ACCOUNTS)
                    .map(|account| {
                        let (fleet, start) = (&fleet, &start);
                        scope.spawn(move || {
                            start.wait();
                            let mut mine = Vec::new();
                            for step in 0..ACCOUNTS {
                                let at = (account * 31 + step * 7) % ACCOUNTS;
                                if fleet.answers(account, message(at), guild, Some(room(at)), true)
                                {
                                    mine.push((account, room(at)));
                                    fleet.observe(account, &moved(user(account), Some(room(at))));
                                }
                            }
                            mine
                        })
                    })
                    .collect();
                // Somebody walks about meanwhile.
                start.wait();
                for step in 0..200 {
                    let to = (step % 3 != 0).then_some(1_000 + step % 5);
                    fleet.observe(step as usize % ACCOUNTS, &moved(ALICE, to));
                }
                accounts
                    .into_iter()
                    .flat_map(|a| a.join().unwrap())
                    .collect()
            });
            assert_eq!(
                answered.len(),
                ACCOUNTS,
                "round {round}: one answer to each"
            );
            let of = |pick: fn(&(usize, u64)) -> u64| {
                answered
                    .iter()
                    .map(pick)
                    .collect::<std::collections::HashSet<_>>()
                    .len()
            };
            assert_eq!(
                of(|a| a.0 as u64),
                ACCOUNTS,
                "round {round}: an account has two rooms"
            );
            assert_eq!(
                of(|a| a.1),
                ACCOUNTS,
                "round {round}: a room has two accounts"
            );
            assert!(fleet.all_busy(GUILD, 9), "round {round}");
            for account in 0..ACCOUNTS {
                fleet.observe(account, &moved(user(account), None));
            }
            assert!(
                !fleet.all_busy(GUILD, 9),
                "round {round}: gone, and still busy"
            );
        }
    }
}
