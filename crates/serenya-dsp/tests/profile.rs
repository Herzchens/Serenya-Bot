//! Metadata, conflict rules, serialisation and admission.

use std::collections::HashSet;

use serenya_dsp::{Budget, Category, Effect, Processor, Profile, ProfileError, Toggle};
use serenya_testkit::dsp::{processor, profile};

use Effect::*;

#[test]
fn keys_match_the_command_specification() {
    let expected: [(Category, &[&str]); 6] = [
        (
            Category::Spatial,
            &["3d", "8d", "16d", "surround", "autopan"],
        ),
        (
            Category::Enhanced,
            &[
                "bassboost",
                "trebleboost",
                "vocalboost",
                "clarity",
                "denoise",
                "lofi",
            ],
        ),
        (
            Category::Reverb,
            &[
                "small",
                "medium",
                "large",
                "bathroom",
                "chamber",
                "concert",
                "church",
                "cathedral",
                "arena",
                "cave",
                "plate",
                "spring",
                "gated",
                "reverse",
                "shimmer",
                "ambient",
                "modulated",
                "infinite",
                "vocal",
            ],
        ),
        (
            Category::Stereo,
            &[
                "widener", "narrower", "enhancer", "swap", "mono", "left", "right",
            ],
        ),
        (
            Category::Speed,
            &[
                "nightcore",
                "daycore",
                "slowed",
                "super-slowed",
                "sped-up",
                "tempo",
                "pitch",
                "slowed-reverb",
            ],
        ),
        (
            Category::Transition,
            &["fade-in", "fade-out", "smooth", "crossfade", "smart-mix"],
        ),
    ];
    let mut index = 0;
    for (category, keys) in expected {
        for key in keys {
            let effect = Effect::ALL[index];
            assert_eq!(effect.key(), *key);
            assert_eq!(effect.category(), category);
            assert_eq!(Effect::from_key(key), Some(effect));
            index += 1;
        }
    }
    assert_eq!(index, 50);
    let unique: HashSet<_> = Effect::ALL.iter().map(|e| e.key()).collect();
    assert_eq!(unique.len(), 50);
    for e in Effect::ALL {
        assert!(!e.display_name().is_empty());
        assert!(!e.claims().is_empty());
        assert!(e.cost_units() > 0);
    }
}

/// The product rules written out independently of the claim table.
fn spec_conflict(a: Effect, b: Effect) -> bool {
    if a == b {
        return false;
    }
    // What two effects of one category do has to be the same thing.
    let both = |x: Effect, y: Effect| (a, b) == (x, y) || (a, b) == (y, x);
    if a.category() == b.category() {
        return match a.category() {
            Category::Spatial | Category::Reverb => true,
            Category::Enhanced => {
                both(VocalBoost, Clarity)
                    || both(TrebleBoost, Clarity)
                    || both(TrebleBoost, Lofi)
                    || both(Clarity, Lofi)
            }
            Category::Stereo => a != Swap && b != Swap,
            Category::Speed => a != Pitch && b != Pitch,
            Category::Transition => !both(FadeIn, FadeOut),
        };
    }
    let one_way = |x: Effect, y: Effect| {
        let spatial = y.category() == Category::Spatial;
        let panner = matches!(y, LeftPan | RightPan);
        match x {
            EightD | SixteenD => panner || y == Mono,
            SlowedReverb => y.category() == Category::Reverb,
            Mono => spatial,
            Surround => y.category() == Category::Stereo && y != Swap,
            AutoPan => panner,
            _ => false,
        }
    };
    one_way(a, b) || one_way(b, a)
}

#[test]
fn conflict_matrix_follows_the_rules() {
    for a in Effect::ALL {
        for b in Effect::ALL {
            assert_eq!(
                a.conflicts_with(b),
                spec_conflict(a, b),
                "{} / {}",
                a.key(),
                b.key()
            );
        }
    }
}

#[test]
fn conflicts_report_and_never_remove_silently() {
    let mut p = profile(&[BassBoost, Clarity, AutoPan]);
    let before = p;
    assert_eq!(
        p.on(EightD),
        Err(ProfileError::Conflict {
            effect: EightD,
            replaces: vec![AutoPan],
        })
    );
    assert!(p.toggle(TrebleBoost).is_err());
    assert_eq!(p, before);
    assert_eq!(p.replace(EightD), [AutoPan]);
    assert_eq!(p.replace(TrebleBoost), [Clarity]);
    assert_eq!(
        p.effects().collect::<Vec<_>>(),
        vec![EightD, BassBoost, TrebleBoost]
    );
}

#[test]
fn toggle_on_off_and_reset() {
    let mut p = Profile::new();
    assert_eq!(p.toggle(FadeIn), Ok(Toggle::Enabled));
    assert_eq!(p.on(FadeOut), Ok(true));
    assert_eq!(p.on(FadeOut), Ok(false));
    assert!(p.on(Crossfade).is_err());
    assert_eq!(p.toggle(FadeIn), Ok(Toggle::Disabled));
    assert!(!p.off(FadeIn));
    p.on(EightD).unwrap();
    p.on(Nightcore).unwrap();
    p.reset_category(Category::Reverb);
    assert!(p.is_active(EightD), "8d belongs to the spatial category");
    p.reset_category(Category::Spatial);
    assert!(!p.is_active(EightD) && p.is_active(Nightcore));
    p.reset();
    assert!(p.is_empty());
}

#[test]
fn smart_mix_is_an_effect_like_any_other() {
    let mut p = Profile::new();
    assert_eq!(p.on(SmartMix), Ok(true));
    assert!(matches!(
        p.on(Crossfade),
        Err(ProfileError::Conflict { .. })
    ));
    assert_eq!(p.replace(Crossfade), [SmartMix]);
    let keys = ["smart-mix", "crossfade", "bassboost"];
    assert_eq!(Profile::from_keys(&keys), profile(&[SmartMix, BassBoost]));
}

#[test]
fn serde_uses_keys_and_ignores_unknown_entries() {
    let p = profile(&[EightD, BassBoost, FadeIn]);
    let json = serde_json::to_string(&p).unwrap();
    assert_eq!(json, r#"["8d","bassboost","fade-in"]"#);
    assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), p);
    let loaded: Profile =
        serde_json::from_str(r#"["future-effect","8d","3d","bassboost"]"#).unwrap();
    // 3d conflicts with the earlier 8d.
    assert_eq!(loaded, profile(&[EightD, BassBoost]));
}

#[test]
fn admission_reserves_rejects_and_releases() {
    let heavy = profile(&[Shimmer]);
    let budget = Budget::new(heavy.cost_units() + 3);
    let first = Processor::new(&heavy, &budget).unwrap();
    assert_eq!(budget.used(), heavy.cost_units());
    let error = Processor::new(&heavy, &budget).err().unwrap();
    assert_eq!(error.requested, heavy.cost_units());
    assert_eq!(error.available, 3);
    assert_eq!(budget.used(), heavy.cost_units());
    drop(first);
    assert_eq!(budget.used(), 0);

    let mut reservation = budget.try_reserve(2).unwrap();
    assert!(reservation.resize(budget.capacity() + 1).is_err());
    assert_eq!(reservation.units(), 2);
    reservation.resize(1).unwrap();
    assert_eq!(budget.used(), 1);
}

#[test]
fn rejected_swap_keeps_the_old_graph() {
    let light = profile(&[BassBoost]);
    let budget = Budget::new(light.cost_units() + 1);
    let mut p = Processor::new(&light, &budget).unwrap();
    let input = serenya_testkit::dsp::sine(4800, 440.0, 0.2);
    let mut a = Vec::new();
    p.process(&input, &mut a);
    assert!(p.swap(&profile(&[Shimmer])).is_err());
    assert_eq!(*p.profile(), light);
    assert!(!p.is_swapping());
    assert_eq!(budget.used(), light.cost_units());
    let mut b = Vec::new();
    p.process(&input, &mut b);
    let mut reference = processor(&[BassBoost]);
    let all = serenya_testkit::dsp::run(
        &mut reference,
        &[input.clone(), input].concat(),
        4800,
        false,
    );
    assert_eq!([a, b].concat(), all);
}

#[test]
fn reservation_follows_the_profile_after_a_swap() {
    let budget = Budget::new(1000);
    let mut p = Processor::new(&profile(&[Shimmer]), &budget).unwrap();
    p.swap(&profile(&[BassBoost])).unwrap();
    // Both graphs run until the crossfade ends.
    assert_eq!(budget.used(), Shimmer.cost_units());
    let mut out = Vec::new();
    p.process(&vec![0.0; 2 * 48000], &mut out);
    assert!(!p.is_swapping());
    assert_eq!(budget.used(), BassBoost.cost_units());
}

#[test]
fn the_speed_of_a_profile_is_that_of_its_processor() {
    let budget = Budget::new(1_000);
    for effect in Effect::ALL {
        let p = profile(&[effect]);
        let rate = Processor::new(&p, &budget).unwrap().rate();
        assert!((p.speed() - rate).abs() < 1e-12, "{}", effect.key());
    }
    let mut p = Profile::new();
    p.set_tempo(175).unwrap();
    assert!((p.speed() - 1.75).abs() < 1e-12);
}
