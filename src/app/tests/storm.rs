//! Many rooms, all of them given orders at once, while the servers the music
//! comes from fail in every way they can.
//!
//! `cargo test --release --features measurements --lib storm -- --nocapture --test-threads 1`,
//! with `SERENYA_GUILDS`, `SERENYA_USERS` and `SERENYA_SECONDS` to choose the load.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use serenya_testkit::audio::{Reply as Answer, Request, Server, fixture};

use super::*;
use crate::player::tests::process_cost;

/// How long an order may take before the room counts as stuck.
const STUCK: Duration = Duration::from_secs(60);

fn asked(name: &str, otherwise: u64) -> u64 {
    let set = std::env::var(name).ok();
    set.map_or(otherwise, |v| v.parse().expect("a number"))
}

/// The same orders for the same seed.
struct Dice(u64);

impl Dice {
    fn below(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % sides
    }
}

fn unreliable(tone: &[u8], request: &Request) -> Answer {
    if request.path.contains("good") {
        return Answer::ranged(tone, request);
    }
    let mut dice = Dice(
        request.path.bytes().fold(request.hit as u64 + 1, |sum, b| {
            sum.wrapping_mul(0x0100_0000_01b3) ^ u64::from(b)
        }) | 1,
    );
    dice.below(2);
    let whole = Answer::ranged(tone, request);
    match dice.below(16) {
        0 => Answer {
            silent: true,
            ..Answer::default()
        },
        1 => Answer {
            stall: true,
            cut_after: Some(tone.len() / 3),
            ..whole
        },
        2 | 3 => Answer {
            cut_after: Some(tone.len() / 2),
            ..whole
        },
        4 => Answer::status(503),
        5 => Answer::status(429),
        6 => Answer::status(403),
        7 => Answer::status(404),
        8 => Answer {
            trickle: Some((4_096, Duration::from_millis(30))),
            ..whole
        },
        9 => Answer::ok(b"<html>not music</html>".to_vec()),
        _ => whole,
    }
}

fn order(dice: &mut Dice, base: &str) -> String {
    let kind = ["wav", "opus", "mp3"][dice.below(3) as usize];
    match dice.below(30) {
        0..=8 => format!("play {base}/s{}.{kind}", dice.below(400)),
        9 | 10 => "skip".into(),
        11 => "pause".into(),
        12 => "resume".into(),
        13 => format!("seek {}", dice.below(4)),
        14 => "loop".into(),
        15 => "autoplay".into(),
        16 => "shuffle".into(),
        17 => "queue".into(),
        18 | 19 => "np".into(),
        20 => "filter enhanced bassboost".into(),
        21 => "filter speed nightcore".into(),
        22 => "stop".into(),
        23 => "leave".into(),
        24 => "replay".into(),
        25 => "previous".into(),
        26 => "clear".into(),
        27 => format!("remove {}", 1 + dice.below(5)),
        28 => "history".into(),
        _ => "join".into(),
    }
}

async fn say(app: &App, guild: u64, user: u64, text: &str) -> Option<Reply> {
    let invocation = parse_prefix(&prefix_words().unwrap(), text, None)
        .unwrap()
        .unwrap();
    let who = Caller {
        guild,
        ..caller(user)
    };
    tokio::time::timeout(STUCK, async {
        let reply = app.dispatch(who, invocation).await;
        match &reply.then {
            Some(settling) => settling.wait().await.unwrap_or(reply),
            None => reply,
        }
    })
    .await
    .ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn rooms_survive_a_storm() {
    let (guilds, users) = (asked("SERENYA_GUILDS", 6), asked("SERENYA_USERS", 3));
    let length = Duration::from_secs(asked("SERENYA_SECONDS", 5));
    let panics = Arc::new(AtomicUsize::new(0));
    let (count, before) = (panics.clone(), std::panic::take_hook());
    std::panic::set_hook(Box::new(move |info| {
        count.fetch_add(1, Ordering::SeqCst);
        before(info);
    }));
    let files: BTreeMap<_, _> = ["wav", "opus", "mp3"]
        .map(|kind| (kind, fixture(&format!("tone.{kind}"))))
        .into();
    let server = Server::start(move |request| {
        let kind = request.path.rsplit('.').next().unwrap_or_default();
        files
            .get(kind)
            .map_or(Answer::status(404), |tone| unreliable(tone, request))
    })
    .await;
    let mut services = services().await;
    let host = Arc::get_mut(&mut services).unwrap();
    host.budget = serenya_dsp::Budget::new(1_000_000);
    host.streams = Arc::new(tokio::sync::Semaphore::new(guilds as usize * 2));
    let rig = Rig::with(services).await;
    let base = server.base.clone();
    // Whatever stays for good is there after one room.
    assert!(
        say(&rig.app, 9_999, ALICE, &format!("play {base}/good.wav"))
            .await
            .is_some()
    );
    assert!(say(&rig.app, 9_999, ALICE, "leave").await.is_some());
    tokio::time::sleep(Duration::from_secs(2)).await;
    rig.app.bot_voice(9_999, None).await;
    let mut system = sysinfo::System::new().unwrap();
    let mut memory = || process_cost(&mut system).0 >> 20;
    let quiet = memory();
    let (orders, slowest) = (
        Arc::new(AtomicU64::new(0)),
        Arc::new(Mutex::new(Vec::new())),
    );
    let mut people = tokio::task::JoinSet::new();
    let until = Instant::now() + length;
    for guild in 1..=guilds {
        for user in 0..users {
            let (app, base) = (rig.app.clone(), base.clone());
            let (orders, slowest) = (orders.clone(), slowest.clone());
            people.spawn(async move {
                let mut dice = Dice(((guild * 1_000 + user) * 0x9e37_79b9) | 1);
                let mut stuck = Vec::new();
                while Instant::now() < until {
                    let text = order(&mut dice, &base);
                    let began = Instant::now();
                    if say(&app, guild, ALICE + user % 3, &text).await.is_none() {
                        stuck.push(format!("{guild}: {text}"));
                        break;
                    }
                    orders.fetch_add(1, Ordering::Relaxed);
                    let what = text.split(' ').next().unwrap_or_default().to_owned();
                    slowest.lock().unwrap().push((began.elapsed(), what));
                    tokio::time::sleep(Duration::from_millis(dice.below(40))).await;
                }
                stuck
            });
        }
    }
    tokio::time::sleep(length.mul_f64(0.9)).await;
    let busy = memory();
    let stuck: Vec<String> = people.join_all().await.into_iter().flatten().collect();
    let mut took = std::mem::take(&mut *slowest.lock().unwrap());
    took.sort();
    let at = |share: f64| took[((took.len() - 1) as f64 * share) as usize].clone();
    println!(
        "{} orders, {} requests | p50 {:?} p99 {:?} max {:?}",
        orders.load(Ordering::Relaxed),
        server.log.lock().unwrap().len(),
        at(0.5),
        at(0.99),
        at(1.0),
    );
    assert!(stuck.is_empty(), "never answered: {stuck:?}");

    // Every room still does what it is told.
    let mut rooms = tokio::task::JoinSet::new();
    for guild in 1..=guilds {
        let (app, base) = (rig.app.clone(), base.clone());
        rooms.spawn(async move {
            let first = say(&app, guild, OWNER, "leave").await?;
            let played = say(&app, guild, OWNER, &format!("play {base}/good.wav")).await?;
            let fine = matches!(played.tone, Tone::Success | Tone::Info);
            let last = say(&app, guild, OWNER, "leave").await?;
            // Discord tells of it a little later.
            tokio::time::sleep(Duration::from_secs(2)).await;
            app.bot_voice(guild, None).await;
            let left = matches!(last.tone, Tone::Success | Tone::Info);
            Some(
                (!fine || !left)
                    .then(|| format!("{guild}: {} | {} | {}", first.body, played.body, last.body)),
            )
        });
    }
    let rooms = rooms.join_all().await;
    assert!(rooms.iter().all(Option::is_some), "a room is stuck");
    let refused: Vec<_> = rooms.into_iter().flatten().flatten().collect();
    assert!(refused.is_empty(), "{refused:?}");

    // Nothing of it stays once everybody has left.
    let since = Instant::now();
    let services = &rig.app.services;
    let free = || services.streams.available_permits() as u64;
    while free() < guilds * 2 && since.elapsed() < Duration::from_secs(30) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut open = Vec::new();
    for (guild, session) in rig.app.sessions().await {
        let state = session
            .run(|s, _| format!("{:?} in {:?}", s.status(), s.channel))
            .await;
        open.push(format!("{guild}: {state:?}"));
    }
    println!(
        "{} of {} places free after {:?}, {} pipelines, sessions {open:?}",
        free(),
        guilds * 2,
        since.elapsed(),
        services.engine.active_pipelines(),
    );
    // What this test has written down is not the bot's.
    drop(took);
    drop(std::mem::take(&mut *server.log.lock().unwrap()));
    println!(
        "memory {quiet} MiB before, {busy} during, {} after",
        memory()
    );
    assert_eq!(panics.load(Ordering::SeqCst), 0, "something panicked");
    assert_eq!(free(), guilds * 2);
    assert!(open.is_empty(), "{open:?}");
}
