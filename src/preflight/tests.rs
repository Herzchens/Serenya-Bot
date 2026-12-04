use std::sync::Arc;

use serenya_dsp::Budget;
use serenya_store::Config;

use super::*;
use crate::player::tests::services;

fn config(extra: &str) -> Config {
    let text = format!("[bot]\ntoken = \"t\"\nowner_id = 1\n{extra}");
    Config::from_toml(&text, None).unwrap()
}

fn named<'a>(report: &'a Report, name: &str) -> Option<&'a Check> {
    report.checks.iter().find(|c| c.name == name)
}

#[tokio::test]
async fn enabled_features_are_exercised_and_disabled_ones_are_not() {
    let config = config("[features]\nlyrics = false\ndsp = false\n");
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
    let config = config("[features]\nlyrics = false\n");
    let report = run(&config, &services).await;
    assert!(!report.passed());
    assert!(
        named(&report, "filters").unwrap().result.is_err(),
        "{report}"
    );
}

#[tokio::test]
async fn every_validated_effect_runs() {
    let config = config("[features]\nlyrics = false\n");
    let report = run(&config, &*services().await).await;
    let filters = named(&report, "filters").unwrap();
    assert!(filters.result.is_ok(), "{report}");
}
