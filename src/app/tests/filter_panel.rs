//! The filter panel, pressed the way Discord reports it.

use super::*;

/// The menu of effects: which are on, and how many may be.
fn effects(panel: &Reply) -> (&str, Vec<&str>, usize) {
    let menu = panel.rows.iter().find_map(|row| match row {
        Row::Toggles {
            action,
            choices,
            most,
            ..
        } => {
            let on = choices.iter().filter(|c| c.selected);
            Some((
                action.as_str(),
                on.map(|c| c.value.as_str()).collect(),
                *most,
            ))
        }
        _ => None,
    });
    menu.expect("a menu of effects")
}

fn buttons(reply: &Reply) -> Vec<&Button> {
    let rows = reply.rows.iter().filter_map(|row| match row {
        Row::Buttons(buttons) => Some(buttons),
        _ => None,
    });
    rows.flatten().collect()
}

async fn press(rig: &Rig, action: &str, values: &[&str]) -> Reply {
    let values: Vec<String> = values.iter().map(|v| (*v).to_owned()).collect();
    rig.app.component(caller(ALICE), action, &values).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_panel_shows_and_changes_every_category() {
    let rig = Rig::new().await;
    let panel = rig.say(ALICE, "filter").await;
    assert!(panel.private && !panel.in_place);
    assert!(panel.body.contains("Original sound"), "{}", panel.body);
    assert!(buttons(&panel).is_empty(), "nothing to reset");

    let panel = press(&rig, "filters:show", &["enhanced"]).await;
    assert!(panel.in_place);
    assert_eq!(effects(&panel), ("filters:set:enhanced", vec![], 4));
    press(&rig, "filters:set:enhanced", &["trebleboost"]).await;
    // One that excludes it takes its place without a question, though the menu
    // still names both.
    let panel = press(&rig, "filters:set:enhanced", &["trebleboost", "clarity"]).await;
    assert_eq!(effects(&panel).1, ["clarity"]);
    assert!(panel.body.contains("Enhanced · Clarity"), "{}", panel.body);
    assert_eq!(rig_settings(&rig, BOB).await, None);
    let panel = press(&rig, "filters:set:enhanced", &[]).await;
    assert!(effects(&panel).1.is_empty());

    // Others go together.
    let all = ["bassboost", "trebleboost", "vocalboost", "denoise"];
    let panel = press(&rig, "filters:set:enhanced", &all).await;
    assert_eq!(effects(&panel).1, all);
    let panel = press(&rig, "filters:set:speed", &["slowed", "pitch"]).await;
    assert_eq!(effects(&panel).1, ["slowed", "pitch"]);
    assert_eq!(effects(&panel).2, 2);

    // Discord refuses a menu with more choices made than it allows.
    let panel = press(&rig, "filters:set:transition", &["fade-in", "fade-out"]).await;
    assert_eq!(effects(&panel).1, ["fade-in", "fade-out"]);
    assert_eq!(effects(&panel).2, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_panel_asks_before_it_replaces_another_category_or_resets_all() {
    let rig = Rig::new().await;
    press(&rig, "filters:set:stereo", &["mono"]).await;
    let ask = press(&rig, "filters:set:spatial", &["8d"]).await;
    assert_eq!(ask.tone, Tone::Warning, "{}", ask.body);
    assert!(ask.body.contains("8D Audio") && ask.body.contains("Mono"));
    assert_eq!(rig_settings(&rig, ALICE).await.unwrap(), r#"["mono"]"#);
    let [replace, cancel] = buttons(&ask)[..] else {
        panic!("{ask:?}");
    };
    let kept = press(&rig, &cancel.action, &[]).await;
    assert!(kept.body.contains("Stereo · Mono"), "{}", kept.body);
    press(&rig, &replace.action, &[]).await;
    assert_eq!(rig_settings(&rig, ALICE).await.unwrap(), r#"["8d"]"#);

    let panel = press(&rig, "filters:set:enhanced", &["lofi"]).await;
    let reset = buttons(&panel).into_iter().last().unwrap();
    let ask = press(&rig, &reset.action, &[]).await;
    assert!(ask.body.contains("all 2"), "{}", ask.body);
    let panel = press(&rig, &buttons(&ask)[0].action, &[]).await;
    assert!(panel.body.contains("Original sound"), "{}", panel.body);
    assert_eq!(rig_settings(&rig, ALICE).await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_speed_is_typed_and_survives_other_changes() {
    let rig = Rig::new().await;
    press(&rig, "filters:set:speed", &["nightcore"]).await;
    let ask = press(&rig, "filters:set:speed", &["nightcore", "tempo", "pitch"]).await;
    assert_eq!(ask.modal.unwrap().id, "modal:tempo");
    // What was chosen with it is not lost while the speed is typed.
    let stored = rig_settings(&rig, ALICE).await.unwrap();
    assert_eq!(stored, r#"["nightcore","pitch"]"#);
    let panel = press(&rig, "modal:tempo", &["1.25"]).await;
    assert!(panel.body.contains("Tempo Changer 1.25x"), "{}", panel.body);
    let panel = press(&rig, "filters:set:enhanced", &["clarity"]).await;
    assert!(panel.body.contains("Tempo Changer 1.25x"), "{}", panel.body);
    for bad in ["fast", "9", ""] {
        let reply = press(&rig, "modal:tempo", &[bad]).await;
        // The panel is drawn again: Discord would keep the tempo picked, and
        // not ask for a speed a second time.
        assert!(reply.in_place, "{bad}: {reply:?}");
        assert!(reply.body.contains("Tempo Changer 1.25x"), "{reply:?}");
        let said = reply.aside.expect("what was wrong");
        assert!(
            said.private && said.tone == Tone::Warning,
            "{bad}: {said:?}"
        );
        assert!(said.body.contains("0.1 to 3.0"), "{bad}: {}", said.body);
    }
    let odd = press(&rig, "filters:set:nonsense", &["x"]).await;
    assert_eq!(odd.tone, Tone::Warning, "{odd:?}");
}
