//! Playlists, favorites, settings and the system commands.

use std::io::{Read, Write};

use super::*;
use crate::commands::invocation::{Attachment, Invocation, Value};
use crate::commands::registry::find;
use crate::player::timings::Stage;

/// A slash command, for those without a prefix form.
pub(super) async fn slash(rig: &Rig, who: Caller, path: &str, options: &[(&str, &str)]) -> Reply {
    let mut invocation = Invocation::new(find(path).unwrap());
    for (name, value) in options {
        invocation.set(name, Value::Text((*value).into())).unwrap();
    }
    rig.app.dispatch(who, invocation).await
}

pub(super) fn admin(user: u64) -> Caller {
    Caller {
        guild_admin: true,
        moderator: true,
        ..caller(user)
    }
}

fn ok(reply: &Reply) {
    assert!(
        matches!(reply.tone, Tone::Success | Tone::Info | Tone::Neutral),
        "{:?} {}",
        reply.tone,
        reply.body
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playlists_are_built_played_and_kept_private() {
    let rig = Rig::new().await;
    ok(&rig.say(ALICE, "playlist create mix").await);
    for name in ["one", "two", "one"] {
        let reply = rig
            .say(ALICE, &format!("playlist add mix {}/{name}.wav", rig.base))
            .await;
        ok(&reply);
    }
    let reply = rig.say(ALICE, "playlist deduplicate mix").await;
    assert_eq!(reply.body, "Removed 1 duplicate.");
    ok(&rig.say(ALICE, "playlist swap mix 1 2").await);
    let info = rig.say(ALICE, "playlist info mix").await;
    assert!(
        info.body.find("two").unwrap() < info.body.find("one").unwrap(),
        "{}",
        info.body
    );
    // A private playlist does not exist for anyone else.
    let id = rig.say(ALICE, "playlist list").await.body;
    let id = id.rsplit('`').nth(1).unwrap();
    let hidden = rig.say(BOB, &format!("playlist info {id}")).await;
    assert_eq!(hidden.tone, Tone::Warning, "{}", hidden.body);
    ok(&rig.say(ALICE, "playlist visibility mix unlisted").await);
    ok(&rig.say(BOB, &format!("playlist info {id}")).await);
    let vandal = rig.say(BOB, &format!("playlist delete {id}")).await;
    assert_eq!(vandal.tone, Tone::Warning, "{}", vandal.body);

    let queued = rig.say(ALICE, "playlist play mix").await;
    ok(&queued);
    assert!(queued.body.starts_with("Queued 2"), "{}", queued.body);
    ok(&rig.say(ALICE, "playlist export mix txt").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn favorites_collect_and_forget() {
    let rig = Rig::new().await;
    let added = rig
        .say(ALICE, &format!("favorite add {}/loved.wav", rig.base))
        .await;
    assert_eq!(added.body, "Added 1 to your favorites.");
    let list = rig.say(ALICE, "favorite list").await;
    assert!(list.private && list.body.contains("loved"), "{}", list.body);
    assert!(!rig.say(BOB, "favorite list").await.body.contains("loved"));
    ok(&rig.say(ALICE, "favorite remove 1").await);
    assert_eq!(rig.say(ALICE, "favorite list").await.body, "Empty.");
}

/// Answers every request with `body`.
fn json_server(body: String) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let _ = socket.read(&mut [0; 4096]);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(head.as_bytes());
            let _ = socket.write_all(body.as_bytes());
        }
    });
    format!("http://{address}/list.json")
}

async fn import(rig: &Rig, user: u64, url: String, size: u64) -> Reply {
    let mut invocation = Invocation::new(find("playlist import").unwrap());
    let file = Attachment {
        url,
        name: "list.json".into(),
        size,
        content_type: None,
    };
    invocation
        .set("attachment", Value::Attachment(file))
        .unwrap();
    rig.app.dispatch(caller(user), invocation).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_few_files_are_imported_at_once() {
    // Regression: the limit was one per user, so that enough users together
    // could have the bot hold any number of files of 16 MiB.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/list.json", listener.local_addr().unwrap());
    let (now, most) = <(Arc<AtomicUsize>, Arc<AtomicUsize>)>::default();
    let peak = most.clone();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let (now, most) = (now.clone(), most.clone());
            std::thread::spawn(move || {
                let _ = socket.read(&mut [0; 4096]);
                most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(100));
                now.fetch_sub(1, Ordering::SeqCst);
                let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                let _ = socket.write_all(reply);
            });
        }
    });
    let rig = Rig::new().await;
    let one = |user| import(&rig, user, url.clone(), 2);
    let replies = tokio::join!(one(11), one(12), one(13), one(14), one(15));
    refused(&replies.4, "playlist file");
    assert_eq!(peak.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exported_file_imports_and_oversized_files_do_not() {
    let rig = Rig::new().await;
    ok(&rig.say(ALICE, "playlist create mix").await);
    ok(&rig
        .say(ALICE, &format!("playlist add mix {}/one.wav", rig.base))
        .await);
    let export = rig.say(ALICE, "playlist export mix").await;
    let json = String::from_utf8(export.file.unwrap().bytes).unwrap();

    let imported = import(&rig, BOB, json_server(json), 100).await;
    ok(&imported);
    assert!(imported.body.contains("1 track."), "{}", imported.body);

    // The declared size is refused before downloading, and a lying one after.
    let huge = serenya_store::MAX_IMPORT_BYTES + 1;
    let declared = import(&rig, BOB, json_server("{}".into()), huge as u64).await;
    refused(&declared, "too large");
    let lying = import(&rig, BOB, json_server(" ".repeat(huge)), 10).await;
    assert_eq!(lying.tone, Tone::Warning, "{}", lying.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_settings_need_an_admin_and_restrict_channels() {
    let rig = Rig::new().await;
    let denied = slash(&rig, caller(ALICE), "settings guild", &[]).await;
    refused(&denied, "admin");
    let set = slash(
        &rig,
        admin(BOB),
        "settings guild",
        &[("allowed_channels", "<#555>")],
    )
    .await;
    ok(&set);
    refused(
        &rig.say(ALICE, "queue").await,
        "not allowed in this channel",
    );
    // The restriction also covers buttons, and admins can still undo it.
    let press = rig.app.component(caller(ALICE), "panel:speed", &[]).await;
    refused(&press, "not allowed in this channel");
    ok(&slash(&rig, admin(BOB), "settings reset", &[("scope", "guild")]).await);
    ok(&rig.say(ALICE, "queue").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn personal_settings_are_private_and_reset() {
    let rig = Rig::new().await;
    let set = slash(
        &rig,
        caller(ALICE),
        "settings user",
        &[("language", "vi"), ("lyrics", "plain")],
    )
    .await;
    assert!(set.private);
    let stored = || async { rig.app.services.store.user_settings(ALICE).await.unwrap() };
    assert_eq!(stored().await.vocal_language.as_deref(), Some("vi"));
    ok(&slash(&rig, caller(ALICE), "settings reset", &[]).await);
    assert_eq!(stored().await.vocal_language, None);
}

/// Undoing one choice must not cost the others.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_personal_setting_goes_back_to_automatic() {
    let rig = Rig::new().await;
    let stored = || async { rig.app.services.store.user_settings(ALICE).await.unwrap() };
    let set = "settings user --language vi --provider youtube --quality max --autoplay --mode best";
    ok(&rig.say(ALICE, set).await);
    let chosen = stored().await;
    assert_eq!(chosen.vocal_language.as_deref(), Some("vi"));
    assert_eq!(chosen.autoplay, Some(true));
    assert!(chosen.provider.is_some() && chosen.quality.is_some());
    ok(&rig.say(ALICE, "settings user --autoplay=no").await);
    assert_eq!(stored().await.autoplay, Some(false));
    let undo = "settings user --language auto --provider auto --quality auto --autoplay auto";
    let shown = rig.say(ALICE, undo).await;
    let automatic = crate::tr!("settings.automatic");
    assert_eq!(shown.fields[0].1, automatic, "{shown:?}");
    let now = stored().await;
    assert_eq!((now.vocal_language, now.provider), (None, None));
    assert_eq!((now.quality, now.autoplay), (None, None));
    assert_eq!(now.match_mode, MatchMode::Best);
    assert_eq!(shown.fields[2].1, crate::tr!("mode.best"));
    // Only a preference has something to fall back to.
    let mut play = Invocation::new(find("play").unwrap());
    let automatic = Value::Text("auto".into());
    assert!(play.set("language", automatic).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bot_answers_each_person_in_the_language_they_chose() {
    let vietnamese = crate::language::named("vi");
    let vi = |key: &str| vietnamese.render(key, &[]);
    let rig = Rig::new().await;
    let set = rig.say(ALICE, "settings user --display vi").await;
    assert_eq!(set.title, Some(vi("settings.your")));
    refused(&rig.say(ALICE, "skip").await, &vi("body.nothing_playing"));
    let nothing = crate::tr!("body.nothing_playing");
    refused(&rig.say(BOB, "skip").await, &nothing);
    // Buttons answer who pressed them.
    let press = rig.app.component(caller(ALICE), "control:skip", &[]).await;
    refused(&press, &vi("body.nothing_playing"));
    let help = rig.say(ALICE, "help play").await.body;
    assert!(help.contains(&vi("command.play")), "{help}");
    assert!(help.contains(&vi("permission.voice_member")), "{help}");
    let undone = rig.say(ALICE, "settings user --display auto").await;
    assert_eq!(undone.title, Some(crate::tr!("settings.your")));
}

/// The panel is in the language of who asked for the song, until somebody asks
/// for the panel itself, and that only for as long as the song plays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_panel_is_in_the_language_of_who_asked_for_the_song() {
    let vietnamese = crate::language::named("vi");
    let hers = vietnamese.render("field.requester", &[]);
    let common = crate::tr!("field.requester");
    let rig = Rig::new().await;
    rig.say(ALICE, "settings user --display vi").await;
    rig.queue_paused(ALICE, &["one"]).await;
    rig.queue_paused(BOB, &[]).await;
    let play = format!("play {}/two.wav", rig.base);
    rig.say(BOB, &play).await;
    rig.say(BOB, &play).await;
    // As the bot draws it, for whoever's message it follows.
    let drawn = async |user| {
        let card = rig.app.panel_card(caller(user)).await.expect("a panel");
        card.fields[0].0.clone()
    };
    assert_eq!(drawn(BOB).await, hers);
    // A button changes what it is there for, not the language.
    let pressed = rig.app.component(caller(OWNER), "control:loop", &[]).await;
    assert!(pressed.panel, "{pressed:?}");
    assert_eq!(pressed.fields[0].0, hers);

    assert_eq!(rig.say(BOB, "np").await.fields[0].0, common);
    assert_eq!(drawn(ALICE).await, common, "it stays so");
    assert_eq!(rig.say(ALICE, "np").await.fields[0].0, hers);

    // Hers no longer: the next song is his.
    rig.say(OWNER, "skip --force").await;
    assert_eq!(drawn(ALICE).await, common);
    assert_eq!(rig.say(ALICE, "np").await.fields[0].0, hers);
    rig.say(OWNER, "skip --force").await;
    assert_eq!(drawn(ALICE).await, common, "only for one song");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn maintenance_refuses_new_requests_from_all_but_the_owner() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one"]).await;
    let intruder = slash(&rig, admin(BOB), "admin maintenance", &[("mode", "on")]).await;
    refused(&intruder, "owner");
    ok(&slash(&rig, caller(OWNER), "admin maintenance", &[("mode", "on")]).await);
    let play = format!("play {}/two.wav", rig.base);
    refused(&rig.say(ALICE, &play).await, "maintenance");
    // What already plays can still be controlled.
    ok(&rig.say(ALICE, "resume").await);
    ok(&rig.say(OWNER, &play).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn system_commands_check_who_asks() {
    let rig = Rig::new().await;
    assert_eq!(rig.say(ALICE, "ping").await.body, "Gateway latency: 37 ms.");
    refused(&rig.say(ALICE, "cleanup 5").await, "Manage Messages");
    let moderator = Caller {
        moderator: true,
        ..caller(ALICE)
    };
    ok(&slash(&rig, moderator, "cleanup", &[]).await);
    let report = rig.say(OWNER, "cleanup").await;
    assert_eq!(
        report.body,
        "Deleted 1 message out of 100 checked. For older ones, use `cleanup 2000`."
    );
    assert!(report.private && report.vanish.is_some());
    let all = rig.say(OWNER, "cleanup 2000").await;
    ok(&all);
    assert!(all.body.contains("older than 14 days"), "{}", all.body);
    assert!(!all.body.contains("cleanup 2000"), "{}", all.body);
    refused(&rig.say(OWNER, "cleanup 2001").await, "1-2000");
    let stats = rig.say(ALICE, "stats").await;
    assert!(
        stats
            .fields
            .iter()
            .any(|f| format!("{f:?}").contains("MiB")),
        "{:?}",
        stats.fields
    );
    refused(
        &slash(&rig, caller(ALICE), "diagnostics guild", &[]).await,
        "admin",
    );
    ok(&slash(&rig, admin(ALICE), "diagnostics guild", &[]).await);
    let about = rig.say(ALICE, "about").await;
    for part in [
        "[Herzchens](<https://github.com/Herzchens>)",
        crate::build::VERSION,
        crate::build::COMMIT,
    ] {
        assert!(about.body.contains(part), "{part}: {}", about.body);
    }
    refused(
        &slash(&rig, admin(ALICE), "admin preflight", &[]).await,
        "owner",
    );
    let preflight = slash(&rig, caller(OWNER), "admin preflight", &[]).await;
    assert!(preflight.body.contains("database"), "{}", preflight.body);
    ok(&slash(&rig, caller(OWNER), "admin sessions", &[]).await);

    // Why a provider is not used is there for everyone to see.
    let services = &rig.app.services;
    let direct = resonare::ProviderId::Direct;
    let down = crate::preflight::Check {
        provider: Some(direct),
        ..crate::preflight::Check::new("provider direct", false, Err("HTTP 503".into()))
    };
    services.recovery.record(&services.resolver, &[down]);
    let status = slash(&rig, caller(ALICE), "provider status", &[])
        .await
        .body;
    assert!(
        status.contains("offline") && status.contains("HTTP 503"),
        "{status}"
    );
    assert_eq!(status.matches("<t:").count(), 3, "{status}");
    let hosts = slash(&rig, caller(OWNER), "admin diagnostics", &[]).await;
    assert!(
        hosts
            .fields
            .iter()
            .any(|(name, value)| name == "Providers offline" && value != "none")
    );
    // No file to read again.
    refused(
        &slash(&rig, caller(OWNER), "admin reload", &[]).await,
        "without a configuration file",
    );

    rig.queue_paused(ALICE, &["one"]).await;
    refused(&rig.say(BOB, "reconnect").await, "session owner");
    ok(&rig.say(ALICE, "reconnect").await);
    refused(&rig.say(ALICE, "reconnect").await, "wait");
}

/// A join sent before Discord reports the departure is cancelled by that
/// late report, and the bot ends up in no channel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnect_joins_only_after_the_departure_is_confirmed() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one"]).await;
    let before = rig.joins.load(Ordering::SeqCst);
    let (reply, ()) = tokio::join!(rig.say(ALICE, "reconnect"), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(rig.joins.load(Ordering::SeqCst), before, "joined too early");
        rig.app.bot_left(1);
    });
    ok(&reply);
    assert_eq!(rig.joins.load(Ordering::SeqCst), before + 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn song_information_works_and_disabled_lyrics_say_so() {
    let rig = Rig::new().await;
    let info = rig
        .say(ALICE, &format!("songinfo {}/anthem.wav", rig.base))
        .await;
    assert!(info.body.contains("anthem"), "{}", info.body);
    refused(&rig.say(ALICE, "songinfo").await, "Nothing is playing");
    refused(&rig.say(ALICE, "lyrics").await, "disabled");
    let history = rig.say(ALICE, "history show").await;
    assert!(history.private, "{}", history.body);
    ok(&rig.say(ALICE, "history clear").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_forced_disconnect_ends_the_session() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one", "two"]).await;
    // Being moved keeps the queue.
    rig.app.bot_voice(1, Some(ROOM + 1)).await;
    assert!(rig.say(ALICE, "queue").await.body.contains("two"));
    rig.app.bot_voice(1, None).await;
    assert!(!rig.say(ALICE, "queue").await.body.contains("two"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_emojis_mark_the_source() {
    let rig = Rig::new().await;
    let config = serenya_store::Config::from_yaml(
        "bot:\n  bot-token: t\n  owner-id: 42\napplication-emojis:\n  \"7\":\n    direct: \"[d]\"\n",
        None,
    )
    .unwrap();
    rig.app.replace_config(config);
    let info = rig
        .say(ALICE, &format!("songinfo {}/anthem.wav", rig.base))
        .await;
    assert!(
        info.fields
            .iter()
            .any(|(_, value)| value.starts_with("[d] ")),
        "{:?}",
        info.fields
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_personal_autoplay_preference_applies_to_the_session_one_starts() {
    let rig = Rig::new().await;
    let mut invocation = Invocation::new(find("settings user").unwrap());
    invocation
        .set("autoplay", Value::Text("on".into()))
        .unwrap();
    let set = rig.app.dispatch(caller(ALICE), invocation).await;
    assert!(
        format!("{:?}", set.fields).contains("Autoplay"),
        "{:?}",
        set.fields
    );
    assert_eq!(
        rig.say(ALICE, "autoplay status").await.body,
        "Autoplay is on."
    );
    // Others keep the server default until a session says otherwise.
    assert_eq!(
        rig.say(BOB, "autoplay status").await.body,
        "Autoplay is off."
    );
    rig.queue_paused(ALICE, &["one"]).await;
    assert_eq!(
        rig.say(BOB, "autoplay status").await.body,
        "Autoplay is on."
    );
}

/// Without a mode these only said what was set, where 24/7 switches over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_switch_without_a_mode_switches_over() {
    let rig = Rig::new().await;
    rig.queue_paused(ALICE, &["one"]).await;
    for (line, state) in [
        ("autoplay", true),
        ("autoplay status", true),
        ("autoplay", false),
        ("autoplay on", true),
        ("autoplay on", true),
    ] {
        rig.say(ALICE, line).await;
        let session = rig.app.session(caller(ALICE).guild).await.unwrap();
        let on = session.run(|s, _| s.autoplay).await.unwrap();
        assert_eq!(on, state, "{line}");
    }
    let mut said = Vec::new();
    for line in ["loop", "loop status", "loop", "loop", "loop"] {
        said.push(rig.say(ALICE, line).await.body);
    }
    // One song, the queue, off, and one song again.
    assert_eq!(said[0], said[1]);
    assert_eq!(said[0], said[4]);
    assert!(said[1] != said[2] && said[2] != said[3] && said[3] != said[1]);

    let maintenance = || {
        let invocation = Invocation::new(find("admin maintenance").unwrap());
        rig.app.dispatch(caller(OWNER), invocation)
    };
    let (first, second) = (maintenance().await.body, maintenance().await.body);
    assert_ne!(first, second);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_benchmark_is_for_the_owner_and_reports_what_was_played() {
    let rig = Rig::new().await;
    let run = |who: Caller, seconds: i64| {
        let mut invocation = Invocation::new(find("benchmark").unwrap());
        invocation.set("seconds", Value::Integer(seconds)).unwrap();
        rig.app.dispatch(who, invocation)
    };
    refused(&run(admin(ALICE), 1).await, "owner");
    refused(&run(caller(OWNER), 0).await, "1 to 300");
    refused(&run(caller(OWNER), 301).await, "1 to 300");
    rig.queue_paused(ALICE, &["one"]).await;
    // The stream opens after the reply to the command.
    for _ in 0..200 {
        if rig.app.services.timings.summary(Stage::Open).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let report = run(caller(OWNER), 1).await;
    ok(&report);
    assert!(report.private);
    let fields = format!("{:?}", report.fields);
    for expected in ["RSS", "CPU", "average", "1 samples", "Startup", "paused 1"] {
        assert!(fields.contains(expected), "{expected}: {fields}");
    }
    assert!(!fields.contains("nothing played"), "{fields}");
    // Work of its own would be in the next measurement.
    assert!(!fields.contains("x realtime"), "{fields}");
    let raw = report.file.expect("the raw measurement");
    let raw: serde_json::Value = serde_json::from_slice(&raw.bytes).unwrap();
    assert_eq!(raw["build"]["commit"], crate::build::COMMIT);
    assert_eq!(raw["samples"].as_array().unwrap().len(), 1);
    assert_eq!(raw["samples"][0]["workload"]["streams"]["paused"], 1);
    assert_eq!(raw["samples"][0]["workload"]["servers"], 1);

    let mut invocation = Invocation::new(find("benchmark").unwrap());
    invocation.set("seconds", Value::Integer(1)).unwrap();
    invocation.set("probes", Value::Boolean(true)).unwrap();
    let report = rig.app.dispatch(caller(OWNER), invocation).await;
    assert!(format!("{:?}", report.fields).contains("x realtime"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_a_playlist_asks_first() {
    let rig = Rig::new().await;
    ok(&rig.say(ALICE, "playlist create mix").await);
    let asked = rig.say(ALICE, "playlist delete mix").await;
    assert_eq!(asked.tone, Tone::Warning, "{}", asked.body);
    let Some(Row::Buttons(buttons)) = asked.rows.first() else {
        panic!("no confirmation: {:?}", asked.rows);
    };
    let action = &buttons[0].action;
    ok(&rig.say(ALICE, "playlist info mix").await);

    let stranger = rig.app.component(caller(BOB), action, &[]).await;
    assert_eq!(stranger.tone, Tone::Warning, "{}", stranger.body);
    ok(&rig.say(ALICE, "playlist info mix").await);

    ok(&rig.app.component(caller(ALICE), action, &[]).await);
    let gone = rig.say(ALICE, "playlist info mix").await;
    assert_eq!(gone.tone, Tone::Warning, "{}", gone.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owner_sees_where_the_bot_is_and_makes_invites_one_by_one() {
    let rig = Rig::new().await;
    refused(
        &slash(&rig, admin(ALICE), "server list", &[]).await,
        "owner",
    );
    for action in ["servers:same:1", "servers:1:2"] {
        let press = rig.app.component(admin(ALICE), action, &[]).await;
        refused(&press, "owner");
    }

    let list = slash(&rig, caller(OWNER), "server list", &[]).await;
    assert!(list.private);
    for part in [
        "6 servers",
        "Three",
        "99 members",
        "One, Two",
        "<https://discord.gg/known>",
        "Manage Server",
        "Create Invite",
    ] {
        assert!(list.body.contains(part), "{part}: {}", list.body);
    }
    assert!(!list.body.contains("Server\\_6"), "{}", list.body);
    let ids = |reply: &Reply, row: usize| match &reply.rows[row] {
        Row::Buttons(buttons) => buttons.iter().map(|b| b.action.clone()).collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    // Not for the one that has an invite, nor where none may be made.
    assert_eq!(ids(&list, 0), ["servers:1:2", "servers:1:3", "servers:1:5"]);
    let next = ids(&list, 1).pop().unwrap();
    let second = rig.app.component(caller(OWNER), &next, &[]).await;
    assert!(second.in_place && second.body.contains("Server\\_6"));

    let made = rig.app.component(caller(OWNER), "servers:1:2", &[]).await;
    assert!(made.private && made.body.contains("https://discord.gg/made"));
    let none = rig.app.component(caller(OWNER), "servers:1:5", &[]).await;
    refused(&none, "any channel");
}
