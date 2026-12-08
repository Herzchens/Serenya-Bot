//! Startup capability checks. Every enabled feature does real work once;
//! disabled features are not touched. A required failure stops the start and
//! there is no flag to skip the checks.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use futures_util::future::join_all;
use resonare::provider::SearchHit;
use resonare::{EntityKind, MatchMode, ProviderId, ResolveOptions};
use serenya_dsp::{Budget, Effect, Profile};
use serenya_store::Config;
use tokio::time::Instant;

use crate::player::Services;

/// A search every audio catalog can answer.
const PROBE_QUERY: &str = "piano";
/// A catalog's first hit may be restricted; a few are tried.
const PROBE_ATTEMPTS: usize = 3;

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

/// NetEase offers only paid recordings for the usual word.
fn probe_query(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::NetEase => "钢琴",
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
    let checks = providers.iter().map(|status| {
        let id = status.id;
        let capabilities = status.capabilities;
        clock.check(format!("provider {}", id.key()), true, async move {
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
    });
    report.checks.extend(join_all(checks).await);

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
