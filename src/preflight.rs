//! Startup capability checks. Every enabled feature does real work once;
//! disabled features are not touched. A required failure stops the start and
//! there is no flag to skip the checks.

use std::fmt;
use std::future::Future;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use futures_util::future::join_all;
use resonare::provider::SearchHit;
use resonare::{EntityKind, MatchMode, ProviderId, ResolveOptions};
use serde_json::{Value, json};
use serenya_dsp::{Budget, Effect, Profile};
use serenya_store::Config;
use tokio::time::Instant;

use crate::logging::redact_secrets;

use crate::player::Services;

/// A search every audio catalog can answer.
const PROBE_QUERY: &str = "piano";
/// A catalog's first hit may be restricted; a few are tried.
const PROBE_ATTEMPTS: usize = 3;
/// How long a provider whose check failed is left out after startup.
pub const SUSPENSION: Duration = Duration::from_secs(300);

/// YouTube refuses requests it takes for a bot from time to time. A failed
/// check of it leaves it out for [`SUSPENSION`] instead of stopping the start;
/// every other provider stays required.
pub fn may_be_suspended(provider: ProviderId) -> bool {
    matches!(provider, ProviderId::YouTube | ProviderId::YouTubeMusic)
}

/// The check name of a provider.
pub fn provider_check(provider: ProviderId) -> String {
    format!("provider {}", provider.key())
}

#[derive(Debug, Clone)]
pub struct Check {
    pub name: String,
    /// What was observed, or why it failed.
    pub result: Result<String, String>,
    /// A failure of a required check prevents startup.
    pub required: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub checks: Vec<Check>,
    /// Configured providers left out for lack of credentials.
    pub skipped: Vec<ProviderId>,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|c| !c.required || c.result.is_ok())
    }

    /// The report as `check --json` prints it.
    pub fn to_json(&self) -> Value {
        json!({
            "passed": self.passed(),
            "checks": self.checks.iter().map(|check| {
                let (ok, detail) = match &check.result {
                    Ok(detail) => (true, detail),
                    Err(error) => (false, error),
                };
                json!({
                    "name": check.name,
                    "ok": ok,
                    "required": check.required,
                    "detail": redact_secrets(detail),
                })
            }).collect::<Vec<_>>(),
            "skipped": self.skipped.iter().map(|p| p.key()).collect::<Vec<_>>(),
        })
    }

    /// Reads what [`Report::to_json`] wrote. Anything else is an error, never
    /// a passing report.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        let malformed = || "the check process printed a malformed report".to_owned();
        let checks = value["checks"]
            .as_array()
            .ok_or_else(malformed)?
            .iter()
            .map(|check| {
                let name = check["name"].as_str().ok_or_else(malformed)?.to_owned();
                let detail = check["detail"].as_str().ok_or_else(malformed)?.to_owned();
                let required = check["required"].as_bool().ok_or_else(malformed)?;
                let result = match check["ok"].as_bool().ok_or_else(malformed)? {
                    true => Ok(detail),
                    false => Err(detail),
                };
                Ok(Check {
                    name,
                    result,
                    required,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let skipped = value["skipped"]
            .as_array()
            .ok_or_else(malformed)?
            .iter()
            .map(|key| {
                let key = key.as_str().ok_or_else(malformed)?;
                ProviderId::ALL
                    .into_iter()
                    .find(|id| id.key() == key)
                    .ok_or_else(malformed)
            })
            .collect::<Result<Vec<_>, String>>()?;
        let report = Self { checks, skipped };
        if value["passed"].as_bool() != Some(report.passed()) {
            return Err(malformed());
        }
        Ok(report)
    }
}

/// Runs the checks in a short-lived `program check` process. Searching,
/// resolving and decoding with every provider touches most of the code and
/// leaves a heap behind; done in a child, all of it goes when the child ends,
/// and the bot that keeps running starts from what it actually uses.
pub async fn in_child(program: &Path, config: &Path) -> Result<Report, String> {
    let mut command = tokio::process::Command::new(program);
    command
        .arg("check")
        .arg("--json")
        .arg("--config")
        .arg(config);
    if let Some(overrides) = serenya_store::active_overrides() {
        for id in &overrides.only_providers {
            command.arg("--only-provider").arg(id.key());
        }
        for id in &overrides.exclude_providers {
            command.arg("--exclude-provider").arg(id.key());
        }
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let output = command
        .output()
        .await
        .map_err(|e| format!("could not start the check process: {e}"))?;
    let value: Value = serde_json::from_slice(&output.stdout).map_err(|_| {
        format!(
            "the check process ended ({}) without a report",
            output.status
        )
    })?;
    let report = Report::from_json(&value)?;
    // A passing report from a process that failed is not a pass.
    if report.passed() != output.status.success() {
        return Err(format!(
            "the check process ended ({}) against its report",
            output.status
        ));
    }
    Ok(report)
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for check in &self.checks {
            match &check.result {
                Ok(detail) => writeln!(f, "ok    {}: {detail}", check.name)?,
                Err(error) if check.required => writeln!(f, "FAIL  {}: {error}", check.name)?,
                Err(error) => writeln!(f, "warn  {}: {error}", check.name)?,
            }
        }
        for provider in &self.skipped {
            writeln!(f, "skip  {}: no credentials", provider.key())?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Clock {
    per_check: Duration,
    end: Instant,
}

impl Clock {
    async fn check(
        self,
        name: impl Into<String>,
        required: bool,
        work: impl Future<Output = Result<String, String>>,
    ) -> Check {
        let deadline = self.end.min(Instant::now() + self.per_check);
        let result = tokio::time::timeout_at(deadline, work)
            .await
            .unwrap_or_else(|_| Err("timed out".into()));
        Check {
            name: name.into(),
            result,
            required,
        }
    }
}

async fn codecs() -> Result<String, String> {
    tokio::task::spawn_blocking(serenya_audio::self_test)
        .await
        .map_err(|_| "codec self-test panicked".to_owned())?
        .map(|r| format!("{} packets encoded", r.encoded_packets))
        .map_err(|e| e.to_string())
}

/// Runs every permitted effect over a short tone.
fn filters(config: &Config, budget: u32) -> Result<String, String> {
    let tone: Vec<f32> = (0..4_800)
        .flat_map(|i| {
            let sample = (i as f32 * 0.0576).sin() * 0.5;
            [sample, sample]
        })
        .collect();
    let budget = Budget::new(budget);
    let mut count = 0;
    let mut output = Vec::new();
    for effect in Effect::ALL {
        if !effect.validated() || !config.features.effect_allowed(effect.key()) {
            continue;
        }
        let mut profile = Profile::new();
        profile
            .on(effect)
            .map_err(|e| format!("{}: {e}", effect.key()))?;
        let mut processor = serenya_dsp::Processor::new(&profile, &budget)
            .map_err(|e| format!("{}: {e}", effect.key()))?;
        output.clear();
        processor.process(&tone, &mut output);
        if !output.iter().all(|s| s.is_finite()) {
            return Err(format!("{} produced invalid samples", effect.key()));
        }
        count += 1;
    }
    if count == 0 {
        return Err("no configured effect can run".into());
    }
    Ok(format!("{count} effects"))
}

/// NetEase offers only paid recordings for the usual word, and NicoNico nothing
/// that goes by it.
fn probe_query(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::NetEase => "钢琴",
        ProviderId::NicoNico => "千本桜",
        _ => PROBE_QUERY,
    }
}

/// Search, stream resolution, delivery and decoding of one real recording.
async fn delivery(services: &Services, provider: ProviderId) -> Result<String, String> {
    let options = ResolveOptions {
        provider: Some(provider),
        ..Default::default()
    };
    let hits = services
        .resolver
        .search(probe_query(provider), EntityKind::Track, &options)
        .await
        .map_err(|e| format!("search: {e}"))?;
    let mut last = "search returned no track".to_owned();
    for track in hits
        .into_iter()
        .filter_map(SearchHit::into_track)
        .take(PROBE_ATTEMPTS)
    {
        // A cached stream address would prove nothing.
        services.resolver.invalidate_audio(&track).await;
        let source = match services
            .resolver
            .resolve_audio(&track, MatchMode::Strict, &[])
            .await
        {
            Ok(resolution) => resolution.source,
            Err(error) => {
                last = format!("stream: {error}");
                continue;
            }
        };
        match services.engine.verify_delivery(&source).await {
            Ok(report) => {
                return Ok(format!(
                    "{:?} at {} Hz, {} bytes",
                    report.codec, report.sample_rate, report.bytes_received
                ));
            }
            Err(error) => last = format!("delivery: {error}"),
        }
    }
    Err(last)
}

pub async fn run(config: &Config, services: &Services) -> Report {
    let clock = Clock {
        per_check: Duration::from_millis(config.startup.check_timeout_ms),
        end: Instant::now() + Duration::from_millis(config.startup.total_timeout_ms),
    };
    let mut report = Report {
        checks: Vec::new(),
        skipped: config.resolver.skipped.clone(),
    };
    report
        .checks
        .push(clock.check("audio codecs", true, codecs()).await);
    report.checks.push(
        clock
            .check("database", true, async {
                services
                    .store
                    .health_check()
                    .await
                    .map(|()| "integrity ok".to_owned())
                    .map_err(|e| e.to_string())
            })
            .await,
    );
    if config.features.dsp {
        let capacity = services.budget.capacity();
        report.checks.push(
            clock
                .check("filters", true, async { filters(config, capacity) })
                .await,
        );
    }

    let providers = services.resolver.status();
    if providers.is_empty() {
        report.checks.push(Check {
            name: "providers".into(),
            result: Err("no provider is enabled".into()),
            required: true,
        });
    }
    let check = |status: &resonare::resolver::ProviderStatus| {
        let id = status.id;
        let capabilities = status.capabilities;
        let required = !may_be_suspended(id);
        clock.check(provider_check(id), required, async move {
            // Delivery searches, resolves and decodes, which covers the health
            // check. Without search there is nothing to fetch until a user
            // links it, so the health check is all there is.
            if capabilities.audio && capabilities.search {
                delivery(services, id).await
            } else {
                services
                    .resolver
                    .health_check(id)
                    .await
                    .map(|()| "reachable".to_owned())
                    .map_err(|e| e.to_string())
            }
        })
    };
    let mut checks = join_all(providers.iter().map(check)).await;
    // With this many services one is often out of reach for a moment, which
    // is no reason to stay down. One that is really broken fails again.
    let failed = checks.iter_mut().zip(&providers);
    let failed = failed.filter(|(first, _)| first.required && first.result.is_err());
    join_all(failed.map(|(first, status)| async { *first = check(status).await })).await;
    report.checks.extend(checks);

    if config.features.lyrics {
        // Lyrics fall back between catalogs, so one working catalog is enough.
        let results = match &services.lyrics {
            Some(service) => {
                join_all(service.providers().into_iter().map(|provider| {
                    clock.check(format!("lyrics {}", provider.key()), false, async move {
                        service
                            .health(provider)
                            .await
                            .map(|h| format!("{} ms", h.latency.as_millis()))
                            .map_err(|e| e.to_string())
                    })
                }))
                .await
            }
            None => Vec::new(),
        };
        let working = results.iter().filter(|c| c.result.is_ok()).count();
        report.checks.push(Check {
            name: "lyrics".into(),
            result: if working > 0 {
                Ok(format!("{working} of {} catalogs", results.len()))
            } else {
                Err("no lyrics catalog works".into())
            },
            required: true,
        });
        report.checks.extend(results);
    }
    report
}

/// One check per configured bot account: its token must sign in, and no two
/// keys may sign in to the same account.
pub async fn accounts<F>(accounts: impl IntoIterator<Item = (String, F)>, limit: Duration) -> Report
where
    F: Future<Output = Result<(u64, String), String>>,
{
    let checks = accounts.into_iter().map(|(key, identity)| async move {
        let result = match tokio::time::timeout(limit, identity).await {
            Ok(result) => result,
            Err(_) => Err("timed out".to_owned()),
        };
        (key, result)
    });
    let mut report = Report::default();
    let mut seen = std::collections::HashMap::new();
    for (key, result) in join_all(checks).await {
        let result = result.and_then(|(id, name)| match seen.insert(id, key.clone()) {
            Some(other) => Err(format!("is the same Discord account as bot.{other}")),
            None => Ok(format!("{name} ({id})")),
        });
        report.checks.push(Check {
            name: format!("account bot.{key}"),
            result,
            required: true,
        });
    }
    report
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod report_tests {
    use super::*;

    fn sample() -> Report {
        Report {
            checks: vec![
                Check {
                    name: "database".into(),
                    result: Ok("integrity ok".into()),
                    required: true,
                },
                Check {
                    name: "lyrics".into(),
                    result: Err("down".into()),
                    required: false,
                },
            ],
            skipped: vec![ProviderId::Spotify],
        }
    }

    #[test]
    fn a_report_survives_the_trip_through_json() {
        let back = Report::from_json(&sample().to_json()).unwrap();
        assert_eq!(back.to_string(), sample().to_string());
        assert!(back.passed());
    }

    #[test]
    fn a_report_that_claims_a_pass_it_does_not_hold_is_refused() {
        let mut value = sample().to_json();
        value["checks"][0]["ok"] = json!(false);
        assert!(Report::from_json(&value).is_err());
    }

    #[test]
    fn anything_but_a_report_is_refused() {
        assert!(Report::from_json(&json!({"passed": true})).is_err());
        assert!(Report::from_json(&json!(null)).is_err());
    }
}
