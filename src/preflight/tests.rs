use std::sync::Arc;

use serenya_dsp::Budget;
use serenya_store::Config;

use super::*;
use crate::player::tests::services;

fn config(extra: &str) -> Config {
    let text = format!("bot:\n  bot-token: t\n  owner-id: 1\n{extra}");
    Config::from_yaml(&text, None).unwrap()
}

fn named<'a>(report: &'a Report, name: &str) -> Option<&'a Check> {
    report.checks.iter().find(|c| c.name == name)
}

#[tokio::test]
async fn enabled_features_are_exercised_and_disabled_ones_are_not() {
    let config = config("features:\n  lyrics: false\n  dsp: false\n");
    let report = run(&config, &*services().await).await;
    assert!(report.passed(), "{report}");
    assert!(named(&report, "audio codecs").is_some());
    assert!(named(&report, "database").is_some());
    assert!(named(&report, "provider direct").is_some());
    assert!(named(&report, "filters").is_none());
    assert!(named(&report, "lyrics").is_none());
}

#[tokio::test]
async fn an_enabled_feature_that_cannot_work_fails_the_start() {
    // Lyrics are enabled but no service was built.
    let report = run(&config(""), &*services().await).await;
    assert!(!report.passed(), "{report}");
    assert!(named(&report, "lyrics").unwrap().result.is_err());
    assert!(report.to_string().contains("FAIL  lyrics"));
}

#[tokio::test]
async fn filters_that_exceed_the_host_budget_fail_the_start() {
    let mut services = Arc::into_inner(services().await).unwrap();
    services.budget = Budget::new(0);
    let config = config("features:\n  lyrics: false\n");
    let report = run(&config, &services).await;
    assert!(!report.passed());
    assert!(
        named(&report, "filters").unwrap().result.is_err(),
        "{report}"
    );
}

#[tokio::test]
async fn every_validated_effect_runs() {
    let config = config("features:\n  lyrics: false\n");
    let report = run(&config, &*services().await).await;
    let filters = named(&report, "filters").unwrap();
    assert!(filters.result.is_ok(), "{report}");
}

#[tokio::test]
async fn every_account_must_sign_in_as_a_different_one() {
    use futures_util::FutureExt;
    let ready = |result: Result<(u64, &str), &str>| {
        std::future::ready(
            result
                .map(|(id, name)| (id, name.to_owned()))
                .map_err(str::to_owned),
        )
        .boxed()
    };
    let limit = std::time::Duration::from_millis(50);
    let check = async |list: Vec<(&str, _)>| {
        accounts(list.into_iter().map(|(k, f)| (k.to_owned(), f)), limit).await
    };

    let good = check(vec![
        ("bot-token", ready(Ok((1, "one")))),
        ("instance-4", ready(Ok((2, "two")))),
    ])
    .await;
    assert!(good.passed(), "{good}");

    let report = check(vec![
        ("bot-token", ready(Ok((1, "one")))),
        ("instance-2", ready(Err("401: Unauthorized"))),
        ("instance-7", ready(Ok((1, "one")))),
        ("instance-9", std::future::pending().boxed()),
    ])
    .await;
    assert!(!report.passed());
    let text = report.to_string();
    for expected in [
        "Unauthorized",
        "same Discord account as bot.bot-token",
        "timed out",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
}
