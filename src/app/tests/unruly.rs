//! A Discord that says what happened late and in any order, a gateway that
//! comes and goes, and people who never stop giving orders.
//!
//! `STORM_SEEDS` sets how many times, each with another course of events.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Mutex, OnceLock, Weak};
use std::time::Instant;

use tokio::task::JoinSet;

use super::*;
use crate::session::state::Status;

const GUILDS: u64 = 6;
const ROOMS: u64 = 3;
/// How long nothing may be settled once everybody is quiet. A repair waits for
/// up to 15 s.
const SETTLED: Duration = Duration::from_secs(45);
const STUCK: Duration = Duration::from_secs(60);

/// The same course for the same seed.
pub(super) struct Dice(u64);

impl Dice {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub(super) fn below(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % sides
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mishap {
    /// Every time.
    TakenOut,
    /// Once.
    Moved(u64),
    /// Once: Discord ends voice along with the gateway session.
    NewSession,
}

/// Where Discord has the bot, whatever the bot believes.
struct Truth {
    rooms: Mutex<HashMap<u64, u64>>,
    dice: Mutex<Dice>,
    app: OnceLock<Weak<App>>,
    /// Events on their way.
    pending: AtomicU64,
    /// Joins under way, and the most there have been.
    joins: Mutex<(usize, usize)>,
    /// Tracks last for seconds, and are not over within a moment.
    slow: AtomicBool,
    /// What happens to the bot during a join, and is told before it is done.
    mishap: Mutex<Option<Mishap>>,
    /// Nothing is told while a test has this.
    news: tokio::sync::Mutex<()>,
}

impl Truth {
    fn roll(&self, sides: u64) -> u64 {
        self.dice.lock().unwrap().below(sides)
    }

    async fn while_(&self, most: u64) {
        tokio::time::sleep(Duration::from_millis(self.roll(most))).await;
    }

    fn room(&self, guild: u64) -> Option<u64> {
        self.rooms.lock().unwrap().get(&guild).copied()
    }

    /// Changes where the bot is, and tells it some time later.
    fn put(self: &Arc<Self>, guild: u64, room: Option<u64>) {
        let before = match room {
            Some(room) => self.rooms.lock().unwrap().insert(guild, room),
            None => self.rooms.lock().unwrap().remove(&guild),
        };
        if before == room {
            return;
        }
        let truth = self.clone();
        truth.pending.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(async move {
            truth.while_(40).await;
            drop(truth.news.lock().await);
            if let Some(app) = truth.app.get().and_then(Weak::upgrade) {
                // As the gateway does it.
                if room.is_none() {
                    app.bot_left(guild);
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
                app.bot_voice(guild, truth.room(guild)).await;
            }
            truth.pending.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

struct Call {
    truth: Arc<Truth>,
    guild: u64,
    audio: FakeVoice,
}

impl Voice for Call {
    fn play(
        &self,
        input: songbird::input::Input,
        paused: bool,
        bitrate: u32,
    ) -> BoxFuture<'_, Option<Box<dyn crate::player::Playing>>> {
        if self.truth.room(self.guild).is_none() {
            return Box::pin(async { None });
        }
        self.audio.play(input, paused, bitrate)
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        self.audio.stop()
    }

    fn disconnect(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            self.truth.while_(10).await;
            self.truth.put(self.guild, None);
        })
    }
}

struct Unruly {
    calm: FakePlatform,
    truth: Arc<Truth>,
}

impl Platform for Unruly {
    fn join(&self, guild: u64, channel: u64) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            {
                let mut joins = self.truth.joins.lock().unwrap();
                joins.0 += 1;
                joins.1 = joins.1.max(joins.0);
            }
            self.truth.while_(30).await;
            self.truth.joins.lock().unwrap().0 -= 1;
            let mishap = *self.truth.mishap.lock().unwrap();
            if mishap.is_none() && self.truth.roll(20) == 0 {
                return Err("Discord did not answer".into());
            }
            self.truth.put(guild, Some(channel));
            self.truth.while_(20).await;
            if let Some(mishap) = mishap {
                let app = self.truth.app.get().and_then(Weak::upgrade).unwrap();
                let room = match mishap {
                    Mishap::Moved(room) => Some(room),
                    Mishap::TakenOut | Mishap::NewSession => None,
                };
                // The next join works.
                *self.truth.mishap.lock().unwrap() = match mishap {
                    Mishap::TakenOut => Some(mishap),
                    Mishap::NewSession => Some(Mishap::Moved(channel)),
                    Mishap::Moved(_) => None,
                };
                if mishap == Mishap::NewSession {
                    app.new_gateway_session();
                }
                match room {
                    Some(room) => self.truth.rooms.lock().unwrap().insert(guild, room),
                    None => self.truth.rooms.lock().unwrap().remove(&guild),
                };
                app.bot_voice(guild, room).await;
            }
            Ok(())
        })
    }
    fn voice(&self, guild: u64) -> Arc<dyn Voice> {
        let audio = FakeVoice::default();
        audio.0.lock().unwrap().stalled = self.truth.slow.load(Ordering::SeqCst);
        Arc::new(Call {
            truth: self.truth.clone(),
            guild,
            audio,
        })
    }
    fn is_voice_channel(&self, guild: u64, channel: u64) -> bool {
        self.calm.is_voice_channel(guild, channel)
    }
    fn standing(&self, guild: u64) -> Option<Option<u64>> {
        Some(self.truth.room(guild))
    }
    fn listeners(&self, guild: u64, channel: u64) -> Presence {
        self.calm.listeners(guild, channel)
    }
    fn announce(&self, guild: u64, to: Arc<AtomicU64>) -> Announce {
        self.calm.announce(guild, to)
    }
    fn all_accounts_busy(&self, _: u64, _: u64) -> bool {
        false
    }
    fn stand_in(&self, _: u64, _: u64) -> Option<Arc<App>> {
        None
    }
    fn has_application(&self, guild: u64, application: u64) -> bool {
        self.calm.has_application(guild, application)
    }
    fn reach(&self) -> crate::app::Reach {
        self.calm.reach()
    }
    fn joined(&self) -> BoxFuture<'_, crate::app::Memberships> {
        self.calm.joined()
    }
    fn invite(&self, account: usize, guild: u64) -> BoxFuture<'_, Result<Option<String>, String>> {
        self.calm.invite(account, guild)
    }
    fn new_invite(
        &self,
        account: usize,
        guild: u64,
    ) -> BoxFuture<'_, Result<Option<String>, String>> {
        self.calm.new_invite(account, guild)
    }
    fn account_name(&self) -> String {
        self.calm.account_name()
    }
    fn account_picture(&self) -> Option<String> {
        None
    }
    fn application_id(&self) -> u64 {
        self.calm.application_id()
    }
    fn latency(&self, guild: u64) -> Option<Duration> {
        self.calm.latency(guild)
    }
    fn cleanup(
        &self,
        guild: u64,
        text: u64,
        scan: usize,
        prefix: Option<String>,
        panels: Arc<crate::app::LivePanels>,
    ) -> BoxFuture<'_, Result<Cleaned, String>> {
        self.calm.cleanup(guild, text, scan, prefix, panels)
    }
}

struct World {
    app: Arc<App>,
    truth: Arc<Truth>,
    base: String,
}

impl World {
    async fn new(seed: u64) -> Self {
        let mut services = services().await;
        let host = Arc::get_mut(&mut services).unwrap();
        host.streams = Arc::new(tokio::sync::Semaphore::new(GUILDS as usize * 2));
        let config = format!("bot:\n  bot-token: t\n  owner-id: {OWNER}\n");
        let truth = Arc::new(Truth {
            rooms: Mutex::default(),
            dice: Mutex::new(Dice::new(seed)),
            app: OnceLock::new(),
            pending: AtomicU64::new(0),
            joins: Mutex::default(),
            slow: AtomicBool::new(false),
            mishap: Mutex::default(),
            news: tokio::sync::Mutex::default(),
        });
        let platform = Unruly {
            calm: FakePlatform(Arc::default(), 7, Arc::default()),
            truth: truth.clone(),
        };
        let config = Arc::new(Config::from_yaml(&config, None).unwrap());
        let app = Arc::new(App::new(config, None, services, Arc::new(platform)));
        truth.app.set(Arc::downgrade(&app)).unwrap();
        Self {
            app,
            truth,
            base: serve(),
        }
    }

    async fn say(&self, guild: u64, room: u64, user: u64, text: &str) -> Reply {
        let invocation = parse_prefix(&prefix_words().unwrap(), text, None)
            .unwrap()
            .unwrap();
        let who = Caller {
            guild,
            voice_channel: Some(room),
            ..caller(user)
        };
        let answered = tokio::time::timeout(STUCK, async {
            let reply = self.app.dispatch(who, invocation).await;
            match &reply.then {
                Some(settling) => settling.wait().await.unwrap_or(reply),
                None => reply,
            }
        });
        let answered = answered.await;
        answered.unwrap_or_else(|_| panic!("server {guild}: `{text}` is never answered"))
    }

    async fn believed(&self, guild: u64) -> Option<u64> {
        let session = self.app.session(guild).await?;
        session.run(|s, _| s.channel).await.unwrap()
    }

    /// Begins to repair the connection of the first server, and returns when the
    /// bot has left and waits for Discord to say so.
    async fn repair(&self) -> tokio::task::JoinHandle<()> {
        // Or all of it may be over between two looks, on a busy machine.
        let silence = self.truth.news.lock().await;
        let repair = tokio::spawn({
            let app = self.app.clone();
            async move { app.voice_lost(1).await }
        });
        while !self.app.rejoining().contains_key(&1) {
            assert!(!repair.is_finished(), "there was nothing to repair");
            tokio::task::yield_now().await;
        }
        drop(silence);
        repair
    }

    fn order(&self, dice: &mut Dice) -> String {
        match dice.below(24) {
            0..=5 => format!("play {}/{}.wav", self.base, dice.below(40)),
            6..=8 => "leave".into(),
            9 | 10 => "join".into(),
            11..=13 => format!("seek {}", dice.below(4)),
            14..=17 => "skip".into(),
            18 | 19 => "clear".into(),
            20 => "stop".into(),
            21 => "reconnect".into(),
            22 => "247".into(),
            _ => "replay".into(),
        }
    }

    /// What goes on outside of commands.
    async fn trouble(&self, dice: &mut Dice) {
        let guild = 1 + dice.below(GUILDS);
        let (app, truth) = (&self.app, &self.truth);
        match dice.below(12) {
            0 | 1 => app.voice_lost(guild).await,
            2 => app.voice_restored(guild).await,
            3 => {
                truth.rooms.lock().unwrap().remove(&guild);
                app.guild_removed(guild).await;
            }
            // Taken out or moved by somebody.
            4 | 5 => truth.put(guild, None),
            6 if truth.room(guild).is_some() => {
                truth.put(guild, Some(ROOM + dice.below(ROOMS)));
            }
            7 | 8 => app.listeners_changed(guild).await,
            // The gateway goes, and what follows may come in any order.
            9 => {
                app.gateway_lost().await;
                let fresh = dice.below(2) == 0;
                if fresh {
                    app.new_gateway_session();
                    for guild in 1..=GUILDS {
                        truth.put(guild, None);
                    }
                }
                truth.while_(80).await;
                if dice.below(3) == 0 {
                    app.renew_voice().await;
                    app.restore_voice().await;
                } else {
                    app.restore_voice().await;
                    app.renew_voice().await;
                }
            }
            10 => app.bot_left(guild),
            _ => app.renew_voice().await,
        }
    }

    /// What does not fit together, for each server.
    async fn wrong(&self) -> Vec<String> {
        let mut wrong = Vec::new();
        for guild in 1..=GUILDS {
            let room = self.truth.room(guild);
            let (believed, lost) = match self.app.session(guild).await {
                Some(session) => session.run(|s, _| (s.channel, s.voice_lost)).await.unwrap(),
                None => (None, false),
            };
            if believed != room || lost {
                wrong.push(format!(
                    "server {guild}: the bot is in {room:?} and believes {believed:?}, lost {lost}"
                ));
            }
        }
        let expected: Vec<_> = self.app.rejoining().keys().copied().collect();
        if !expected.is_empty() {
            wrong.push(format!("servers {expected:?}: a removal would be ignored"));
        }
        wrong
    }

    async fn settle(&self, what: &str) {
        let since = Instant::now();
        loop {
            let quiet = self.truth.pending.load(Ordering::SeqCst) == 0;
            let wrong = self.wrong().await;
            if quiet && wrong.is_empty() {
                return;
            }
            assert!(since.elapsed() < SETTLED, "{what}: {wrong:#?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn seeds(otherwise: u64) -> std::ops::RangeInclusive<u64> {
    1..=std::env::var("STORM_SEEDS").map_or(otherwise, |n| n.parse().unwrap())
}

/// Whatever came first, in the end the bot is where it believes to be, and
/// plays when it is asked to.
/// The session went on believing that it was in the channel, and `play` waited
/// for music that had nowhere to play.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_taken_out_while_it_joins_knows_that_it_is_out() {
    let world = World::new(3).await;
    *world.truth.mishap.lock().unwrap() = Some(Mishap::TakenOut);
    let play = format!("play {}/1.wav", world.base);
    for guild in 1..=3 {
        let asked = Instant::now();
        let reply = world.say(guild, ROOM, ALICE, &play).await;
        assert!(asked.elapsed() < Duration::from_secs(10), "server {guild}");
        assert!(
            reply.body.contains(&crate::tr!("playback.removed_at_once")),
            "server {guild}: {reply:?}"
        );
        assert_eq!(world.believed(guild).await, None, "server {guild}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_taken_out_while_it_reconnects_says_so() {
    let world = World::new(4).await;
    *world.truth.mishap.lock().unwrap() = Some(Mishap::Moved(ROOM));
    let play = format!("play {}/1.wav", world.base);
    world.say(1, ROOM, ALICE, &play).await;
    assert_eq!(world.believed(1).await, Some(ROOM));
    *world.truth.mishap.lock().unwrap() = Some(Mishap::TakenOut);
    let reply = world.say(1, ROOM, ALICE, "reconnect").await;
    assert!(
        reply.body.contains(&crate::tr!("playback.removed_at_once")),
        "{reply:?}"
    );
    assert_eq!(world.believed(1).await, None);
}

/// Nobody took it out, so it is to be where it was asked to be.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_that_a_new_gateway_session_ends_is_made_again() {
    let world = World::new(5).await;
    let application = world.app.platform.application_id();
    let store = &world.app.services.store;
    store.set_stay_mode(application, 1, true).await.unwrap();
    store.set_stay(application, 1, ROOM, Some(9)).await.unwrap();
    *world.truth.mishap.lock().unwrap() = Some(Mishap::NewSession);
    world.app.return_to_stays().await;
    assert_eq!(world.truth.room(1), Some(ROOM));
    assert_eq!(world.believed(1).await, Some(ROOM));
    assert_eq!(store.stays(application).await.unwrap()[0].channel, ROOM);
}

/// It went back to the channel it had been moved out of.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_moved_while_it_joins_stays_where_it_was_moved_to() {
    let world = World::new(6).await;
    let application = world.app.platform.application_id();
    let store = &world.app.services.store;
    store.set_stay_mode(application, 1, true).await.unwrap();
    store.set_stay(application, 1, ROOM, Some(9)).await.unwrap();
    *world.truth.mishap.lock().unwrap() = Some(Mishap::Moved(ROOM + 1));
    world.app.return_to_stays().await;
    assert_eq!(world.believed(1).await, Some(ROOM + 1));
    let stays = store.stays(application).await.unwrap();
    assert_eq!(stays[0].channel, ROOM + 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bot_knows_where_it_is_after_events_in_any_order() {
    let runs = seeds(3).map(async |seed| {
        let what = format!("seed {seed}");
        let world = Arc::new(World::new(seed).await);
        let mut crowd = JoinSet::new();
        for guild in 1..=GUILDS {
            for user in [OWNER, ALICE] {
                let world = world.clone();
                crowd.spawn(async move {
                    let mut dice = Dice::new(seed * 1_000 + guild * 10 + user);
                    for _ in 0..40 {
                        let order = world.order(&mut dice);
                        let room = ROOM + dice.below(ROOMS);
                        world.say(guild, room, user, &order).await;
                        tokio::time::sleep(Duration::from_millis(dice.below(20))).await;
                    }
                });
            }
        }
        for teller in 0..3 {
            let world = world.clone();
            crowd.spawn(async move {
                let mut dice = Dice::new(seed * 1_000 + 500 + teller);
                for _ in 0..40 {
                    world.trouble(&mut dice).await;
                    tokio::time::sleep(Duration::from_millis(dice.below(60))).await;
                }
            });
        }
        while let Some(done) = crowd.join_next().await {
            done.unwrap_or_else(|error| panic!("{what}: {error}"));
        }
        world.settle(&what).await;

        // Each server goes on as if nothing had been.
        for guild in 1..=GUILDS {
            for attempt in 0.. {
                world.say(guild, ROOM, OWNER, "leave").await;
                world.settle(&what).await;
                let song = format!("play {}/long.wav", world.base);
                let reply = world.say(guild, ROOM, OWNER, &song).await;
                let session = world.app.session(guild).await;
                let status = match &session {
                    Some(session) => session.run(|s, _| s.status()).await.ok(),
                    None => None,
                };
                if status == Some(Status::Playing) {
                    break;
                }
                // This Discord turns down every twentieth join.
                assert!(attempt < 5, "{what}, {guild}: {status:?}, {}", reply.body);
            }
            world.say(guild, ROOM, OWNER, "leave").await;
        }
        world.settle(&what).await;
        let since = Instant::now();
        let services = &world.app.services;
        while services.streams.available_permits() < GUILDS as usize * 2 {
            assert!(since.elapsed() < STUCK, "{what}: a stream is still taken");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    futures_util::future::join_all(runs).await;
}

/// Hundreds of orders at one session, none waiting for the one before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hundreds_of_orders_at_once_leave_one_room_in_order() {
    for seed in seeds(2) {
        let what = format!("seed {seed}");
        let world = Arc::new(World::new(seed).await);
        let mut crowd = JoinSet::new();
        let mut dice = Dice::new(seed + 77);
        for at in 0..400 {
            let (world, order) = (world.clone(), world.order(&mut dice));
            let (room, after) = (ROOM + dice.below(ROOMS), dice.below(3_000));
            crowd.spawn(async move {
                tokio::time::sleep(Duration::from_millis(after)).await;
                world.say(1, room, [OWNER, ALICE][at % 2], &order).await;
            });
        }
        while let Some(done) = crowd.join_next().await {
            done.unwrap_or_else(|error| panic!("{what}: {error}"));
        }
        world.settle(&what).await;
    }
}

/// Whoever leaves while the connection is being repaired is not brought back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_repair_does_not_bring_back_a_bot_that_was_told_to_leave() {
    for way in ["leave", "removed", "outage"] {
        let world = World::new(3).await;
        let song = format!("play {}/long.wav", world.base);
        // This Discord turns down every twentieth join.
        while world.truth.room(1).is_none() {
            world.say(1, ROOM, OWNER, &song).await;
        }
        world.settle(way).await;
        if way == "outage" {
            world.app.gateway_lost().await;
            world.say(1, ROOM, OWNER, "leave").await;
            world.app.restore_voice().await;
        } else {
            let repair = world.repair().await;
            match way {
                "leave" => drop(world.say(1, ROOM, OWNER, "leave").await),
                _ => world.app.guild_removed(1).await,
            }
            repair.await.unwrap();
        }
        world.settle(way).await;
        assert_eq!(world.truth.room(1), None, "{way}: it sits there alone");
    }
}

/// The last of many servers does not wait for all the others.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_outage_is_over_for_many_servers_at_once() {
    const SERVERS: u64 = 40;
    let world = World::new(5).await;
    for guild in 1..=SERVERS {
        while world.truth.room(guild).is_none() {
            world.say(guild, ROOM, OWNER, "join").await;
        }
    }
    world.app.gateway_lost().await;
    world.truth.joins.lock().unwrap().1 = 0;
    world.app.restore_voice().await;
    world.settle("after").await;
    let (_, most) = *world.truth.joins.lock().unwrap();
    assert!((2..=8).contains(&most), "{most} at once");
}

/// A server that throws the bot out while it is on its way in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_is_thrown_out_on_the_way_in_does_not_stay() {
    for order in ["play", "join"] {
        for seed in 1..=8 {
            let world = Arc::new(World::new(seed).await);
            let coming = tokio::spawn({
                let world = world.clone();
                async move {
                    let song = format!("{order} {}/long.wav", world.base);
                    let text = if order == "play" { &song } else { order };
                    world.say(1, ROOM, OWNER, text).await;
                }
            });
            // The later seeds do it when it has just come in.
            let there = async || match seed {
                1..=4 => world.app.session(1).await.is_some(),
                _ => world.truth.room(1).is_some(),
            };
            while !there().await && !coming.is_finished() {
                tokio::task::yield_now().await;
            }
            world.app.guild_removed(1).await;
            coming.await.unwrap();
            world.settle(&format!("{order}, seed {seed}")).await;
        }
    }
}

/// A repair that ends during an outage says nothing about the outage.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_an_outage_ends_is_no_removal_even_after_a_repair() {
    let world = World::new(3).await;
    world.truth.slow.store(true, Ordering::SeqCst);
    let song = format!("play {}/long.wav", world.base);
    while world.truth.room(1).is_none() {
        world.say(1, ROOM, OWNER, &song).await;
    }
    world.settle("before").await;
    let repair = world.repair().await;
    world.app.gateway_lost().await;
    repair.await.unwrap();
    // Late, and before anybody knows of a new gateway session.
    world.truth.rooms.lock().unwrap().remove(&1);
    world.app.bot_voice(1, None).await;
    world.app.new_gateway_session();
    world.app.restore_voice().await;
    let queue = world.say(1, ROOM, OWNER, "np").await;
    assert_eq!(queue.title.as_deref(), Some("long"), "{}", queue.body);
    world.settle("after").await;
}

/// Told to stop while everybody shouts, it does so at once, and leaves nobody
/// behind in a channel. Docker kills whoever takes longer than ten seconds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_stops_in_the_middle_of_a_storm() {
    const SERVERS: u64 = 100;
    let world = Arc::new(World::new(11).await);
    let over = Arc::new(AtomicBool::new(false));
    let mut crowd = JoinSet::new();
    for guild in 1..=SERVERS {
        let (world, over) = (world.clone(), over.clone());
        crowd.spawn(async move {
            let mut dice = Dice::new(guild);
            while world.truth.room(guild).is_none() {
                world.say(guild, ROOM, OWNER, "join").await;
            }
            while !over.load(Ordering::SeqCst) {
                let order = world.order(&mut dice);
                world.say(guild, ROOM, OWNER, &order).await;
            }
        });
    }
    let rooms = || world.truth.rooms.lock().unwrap().len();
    let since = Instant::now();
    while rooms() < SERVERS as usize * 3 / 4 {
        assert!(since.elapsed() < STUCK, "only {} rooms", rooms());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let since = Instant::now();
    world.app.shutdown().await;
    let took = since.elapsed();
    over.store(true, Ordering::SeqCst);
    crowd.join_all().await;
    eprintln!("stopped within {took:?}");
    assert!(took < Duration::from_secs(10), "it took {took:?}");
    world.settle("stopped").await;
}

/// Regression: it kept 24/7 mode there, though the first one had kept it too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stand_in_that_is_moved_on_its_way_does_not_stay_there() {
    let world = World::new(7).await;
    let beside = Arc::new(Beside::default());
    let first = FakePlatform(Arc::default(), 8, beside.clone());
    let first = Arc::new(world.app.sibling(Arc::new(first)));
    let store = &world.app.services.store;
    store.set_stay_mode(8, 1, true).await.unwrap();
    store.set_stay(8, 1, ROOM, Some(9)).await.unwrap();
    first.return_to_stays().await;

    *beside.spare.lock().unwrap() = Some(Arc::downgrade(&world.app));
    *world.truth.mishap.lock().unwrap() = Some(Mishap::Moved(ROOM + 1));
    first.bot_voice(1, Some(ROOM + 2)).await;
    let stays = async |app: &Arc<App>| {
        let session = app.session(1).await.unwrap();
        session.run(|s, _| (s.channel, s.stay_247)).await.unwrap()
    };
    assert_eq!(stays(&first).await, (Some(ROOM + 2), true));
    assert_eq!(stays(&world.app).await, (Some(ROOM + 1), false));
    assert!(!store.stay_mode(7, 1).await.unwrap());
}
