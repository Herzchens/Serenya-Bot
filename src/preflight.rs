//! Startup capability checks. Every enabled feature does real work once;
//! disabled features are not touched. There is no flag to skip them.
//!
//! What only the operator can mend stops the start: a broken codec, database
//! or filter, and credentials that a provider refused. What passes by itself,
//! such as an outage of a provider, does not: the bot starts without that
//! provider and [`crate::recovery`] brings it back. The start does not wait
//! for such a check either.

use std::borrow::Borrow;
use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::join_all;
use resonare::provider::{SearchHit, SearchRequest};
use resonare::{Provider, ProviderId};
use serde_json::{Value, json};
use serenya_dsp::{Budget, Effect, Profile};
use serenya_store::Config;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout};
use tokio::time::Instant;

use crate::logging::redact_secrets;

use crate::player::Services;
use crate::supervisor;

/// A search every audio catalog can answer.
const PROBE_QUERY: &str = "piano";
/// A catalog's first hit may be restricted; a few are tried.
const PROBE_ATTEMPTS: usize = 3;
const PROBE_HITS: usize = 5;
/// What a check that ran out of time reports.
pub(crate) const TIMED_OUT: &str = "timed out";

#[derive(Debug, Clone)]
pub struct Check {
    pub name: String,
    /// What was observed, or why it failed.
    pub result: Result<String, String>,
    /// A failure of a required check prevents startup.
    pub required: bool,
    /// The provider this is the capability check of.
    pub provider: Option<ProviderId>,
    /// How long the provider asked to be left alone.
    pub retry_after: Option<Duration>,
}

impl Check {
    pub fn new(name: impl Into<String>, required: bool, result: Result<String, String>) -> Self {
        Self {
            name: name.into(),
            result,
            required,
            provider: None,
            retry_after: None,
        }
    }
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

    /// Whether a required check failed for a reason other than its time limit,
    /// which a busy host can cause as well.
    pub fn failed_for_certain(&self) -> bool {
        let mut failed = self.checks.iter().filter(|c| c.required);
        failed.any(|c| c.result.as_ref().is_err_and(|error| error != TIMED_OUT))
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
                    "provider": check.provider.map(ProviderId::key),
                    "retryAfterSeconds": check.retry_after.map(|d| d.as_secs()),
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
                    provider: match &check["provider"] {
                        Value::Null => None,
                        key => Some(known_provider(key).ok_or_else(malformed)?),
                    },
                    retry_after: match &check["retryAfterSeconds"] {
                        Value::Null => None,
                        seconds => {
                            let seconds = seconds.as_u64().ok_or_else(malformed)?;
                            Some(Duration::from_secs(seconds))
                        }
                    },
                    ..Check::new(name, required, result)
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let skipped = value["skipped"]
            .as_array()
            .ok_or_else(malformed)?
            .iter()
            .map(|key| known_provider(key).ok_or_else(malformed))
            .collect::<Result<Vec<_>, String>>()?;
        let report = Self { checks, skipped };
        if value["passed"].as_bool() != Some(report.passed()) {
            return Err(malformed());
        }
        Ok(report)
    }
}

fn known_provider(key: &Value) -> Option<ProviderId> {
    let key = key.as_str()?;
    ProviderId::ALL.iter().copied().find(|id| id.key() == key)
}

/// Set for the check process of a start: it prints a line of JSON for each part
/// of [`in_parts`], as soon as it has it.
pub(crate) const IN_PARTS: &str = "SERENYA_CHECK_IN_PARTS";

/// Has glibc keep what the check process frees until it ends. The effects take
/// and free megabytes one after another, and getting each page anew took longer
/// than some of the effects.
const KEEPS_MEMORY: [(&str, &str); 2] = [
    ("MALLOC_TRIM_THRESHOLD_", "268435456"),
    ("MALLOC_MMAP_THRESHOLD_", "33554432"),
];

/// Runs the checks in a short-lived `program check` process. Searching,
/// resolving and decoding with every provider touches most of the code and
/// leaves a heap behind; done in a child, all of it goes when the child ends,
/// and the bot that keeps running starts from what it actually uses.
///
/// The checks that need no database begin at once, the others with
/// [`Checks::decisive`].
pub fn in_child(program: &Path, config: &Path) -> Result<Checks, String> {
    let mut command = tokio::process::Command::new(program);
    command
        .arg("check")
        .arg("--json")
        .arg("--config")
        .arg(config)
        .env(IN_PARTS, "1")
        .envs(KEEPS_MEMORY);
    if let Some(overrides) = serenya_store::active_overrides() {
        for id in &overrides.only_providers {
            command.arg("--only-provider").arg(id.key());
        }
        for id in &overrides.exclude_providers {
            command.arg("--exclude-provider").arg(id.key());
        }
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("could not start the check process: {e}"))?;
    let output = child
        .stdout
        .take()
        .ok_or("the check process has no output")?;
    Ok(Checks {
        others: Others {
            lines: BufReader::new(output).lines(),
            child,
        },
    })
}

/// A check process that waits for the database. Dropped, it ends the process.
#[derive(Debug)]
pub struct Checks {
    others: Others,
}

impl Checks {
    /// Lets the process open the database, which has to be up to date by now.
    ///
    /// Returns once everything that may stop the start is known. [`Others`] has
    /// the rest, which often takes many times as long.
    pub async fn decisive(self) -> Result<(Report, Others), String> {
        let mut others = self.others;
        let mut input = others.child.stdin.take().ok_or("the checks have begun")?;
        if let Err(error) = input.write_all(GO).await {
            // It has ended. What it said until then tells more than this.
            tracing::debug!(%error, "the check process does not listen");
        }
        let report = others.next().await?;
        Ok((report, others))
    }
}

/// What a check process reads before it opens the database.
const GO: &[u8] = b"go\n";

/// Waits in a check process until the start has the database ready.
pub(crate) async fn database_is_ready() -> Result<(), String> {
    let heard = tokio::task::spawn_blocking(|| {
        let mut told = [0; GO.len()];
        std::io::stdin().read_exact(&mut told)
    });
    match heard.await {
        Ok(Ok(())) => Ok(()),
        _ => Err("the start ended before the checks".to_owned()),
    }
}

/// The part of a check process that goes on after the start. Dropped, it ends
/// the process.
#[derive(Debug)]
pub struct Others {
    lines: Lines<BufReader<ChildStdout>>,
    child: Child,
}

impl Others {
    async fn next(&mut self) -> Result<Report, String> {
        let line = self.lines.next_line().await.map_err(|e| e.to_string())?;
        let value = line.and_then(|line| serde_json::from_str::<Value>(&line).ok());
        let Some(value) = value else {
            let ended = self.child.wait().await.map_err(|e| e.to_string())?;
            return Err(format!(
                "the check process ended ({ended}) without a report"
            ));
        };
        Report::from_json(&value)
    }

    /// Waits for the checks of which none stops the start. Only for a first
    /// part that passed.
    pub async fn report(mut self) -> Result<Report, String> {
        let report = self.next().await?;
        let ended = self.child.wait().await.map_err(|e| e.to_string())?;
        // A passing report from a process that failed is not a pass.
        if report.passed() != ended.success() {
            return Err(format!(
                "the check process ended ({ended}) against its report"
            ));
        }
        Ok(report)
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
    fn new(config: &Config) -> Self {
        Self {
            per_check: Duration::from_millis(config.startup.check_timeout_ms),
            end: Instant::now() + Duration::from_millis(config.startup.total_timeout_ms),
        }
    }

    fn deadline(self) -> Instant {
        self.end.min(Instant::now() + self.per_check)
    }

    async fn check(
        self,
        name: impl Into<String>,
        required: bool,
        work: impl Future<Output = Result<String, String>>,
    ) -> Check {
        let result = tokio::time::timeout_at(self.deadline(), work)
            .await
            .unwrap_or_else(|_| Err(TIMED_OUT.into()));
        Check::new(name, required, result)
    }
}

async fn codecs() -> Result<String, String> {
    tokio::task::spawn_blocking(serenya_audio::self_test)
        .await
        .map_err(|_| "codec self-test panicked".to_owned())?
        .map(|r| format!("{} packets encoded", r.encoded_packets))
        .map_err(|e| e.to_string())
}

/// Runs every permitted effect over a tone until something is heard, on as many
/// threads as the host has cores for.
async fn filters(config: &Config, budget: u32) -> Result<String, String> {
    let effects: Vec<Effect> = Effect::ALL
        .into_iter()
        .filter(|effect| config.features.effect_allowed(effect.key()))
        .collect();
    if effects.is_empty() {
        return Err("no configured effect can run".into());
    }
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let count = effects.len();
    // Some take ten times as long as others, so each thread takes the next one.
    let effects = Arc::new(Mutex::new(effects.into_iter()));
    let threads = (0..threads.min(FILTER_THREADS)).map(|_| {
        let effects = effects.clone();
        let next = move || {
            effects
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .next()
        };
        tokio::task::spawn_blocking(move || try_effects(std::iter::from_fn(next), budget))
    });
    for thread in join_all(threads).await {
        thread.map_err(|_| "a filter panicked".to_owned())??;
    }
    Ok(format!("{count} effects"))
}

const FILTER_THREADS: usize = 4;

/// Some effects collect most of a second before the first sound.
const LONGEST_SILENCE: usize = 100;

fn try_effects(effects: impl Iterator<Item = Effect>, budget: u32) -> Result<(), String> {
    // 20 ms, as in playback.
    let tone: Vec<f32> = (0..960)
        .flat_map(|i| {
            let sample = (i as f32 * 0.0576).sin() * 0.5;
            [sample, sample]
        })
        .collect();
    let budget = Budget::new(budget);
    let mut output = Vec::new();
    for effect in effects {
        let failed = |why: &dyn fmt::Display| format!("{}: {why}", effect.key());
        let mut profile = Profile::new();
        profile.on(effect).map_err(|e| failed(&e))?;
        let mut processor =
            serenya_dsp::Processor::new(&profile, &budget).map_err(|e| failed(&e))?;
        let mut heard = false;
        for _ in 0..LONGEST_SILENCE {
            output.clear();
            processor.process(&tone, &mut output);
            if !output.iter().all(|s| s.is_finite()) {
                return Err(failed(&"produced invalid samples"));
            }
            heard = output.iter().any(|s| *s != 0.0);
            if heard {
                break;
            }
        }
        if !heard {
            return Err(failed(&"produced no sound"));
        }
    }
    Ok(())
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

/// Whether links of `provider` play while it refuses searches. Twitch wants a
/// browser to vouch for those at times, and nothing for the rest.
fn links_do_without_search(provider: ProviderId) -> bool {
    provider == ProviderId::Twitch
}

/// Why the capability check of a provider failed.
struct Failure {
    reason: String,
    /// The provider said that what it was given to sign in with is wrong.
    refused: bool,
    /// It was the search that failed.
    searching: bool,
    retry_after: Option<Duration>,
}

impl Failure {
    fn new(step: &str, error: &resonare::Error) -> Self {
        Self {
            reason: format!("{step}{error}"),
            refused: matches!(error, resonare::Error::Auth { .. }),
            searching: false,
            retry_after: match error {
                resonare::Error::RateLimited { retry_after, .. } => *retry_after,
                _ => None,
            },
        }
    }

    fn other(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            refused: false,
            searching: false,
            retry_after: None,
        }
    }
}

/// Whether a refusal by `id` is about credentials the operator configured.
/// Only keys count. A site that is read with a cookie also asks to sign in for
/// a single recording, or when it takes the bot for one.
fn signs_in_with_keys(services: &Services, id: ProviderId) -> bool {
    let keys = &services.resolver.config().credentials;
    match id {
        ProviderId::Spotify => keys.spotify_client_id.is_some() || keys.spotify_sp_dc.is_some(),
        ProviderId::Jamendo => keys.jamendo_client_id.is_some(),
        ProviderId::Audiomack => keys.audiomack_consumer_key.is_some(),
        ProviderId::SoundCloud => keys.soundcloud_client_id.is_some(),
        _ => false,
    }
}

/// Search, stream resolution, delivery and decoding of one real recording. The
/// provider itself is asked: neither a cache nor another provider standing in
/// for it, nor the judgement whether a hit is what somebody meant, says
/// anything about it.
async fn delivery(services: &Services, provider: &dyn Provider) -> Result<String, Failure> {
    let query = probe_query(provider.id());
    let hits = provider
        .search(&SearchRequest::tracks(query, PROBE_HITS))
        .await
        .map_err(|e| Failure {
            searching: true,
            ..Failure::new("search: ", &e)
        })?;
    let mut last = Failure::other("search returned no track");
    for track in hits
        .into_iter()
        .filter_map(SearchHit::into_track)
        .take(PROBE_ATTEMPTS)
    {
        let source = match provider.resolve_audio(&track).await {
            Ok(source) => source,
            Err(error) => {
                last = Failure::new("stream: ", &error);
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
            Err(error) => last = Failure::other(format!("delivery: {error}")),
        }
    }
    Err(last)
}

/// The capability check of one provider. It is required only when the provider
/// refused the configured credentials.
pub async fn provider(services: &Services, id: ProviderId, deadline: Instant) -> Check {
    let work = async {
        let found = services.resolver.provider(id);
        let provider = found.map_err(|e| Failure::new("", &e))?;
        let capabilities = provider.capabilities();
        // Delivery searches, resolves and decodes, which covers the health
        // check. Without search there is nothing to fetch until a user links
        // it, so the health check is all there is.
        if capabilities.audio && capabilities.search {
            match delivery(services, provider.as_ref()).await {
                Err(failure) if failure.searching && links_do_without_search(id) => {
                    let healthy = services.resolver.health_check(id).await;
                    healthy
                        .map(|()| format!("links only; {}", failure.reason))
                        .map_err(|_| failure)
                }
                result => result,
            }
        } else {
            let healthy = services.resolver.health_check(id).await;
            healthy
                .map(|()| "reachable".to_owned())
                .map_err(|e| Failure::new("", &e))
        }
    };
    let result = tokio::time::timeout_at(deadline, work)
        .await
        .unwrap_or_else(|_| Err(Failure::other(TIMED_OUT)));
    let refused = matches!(&result, Err(failure) if failure.refused);
    Check {
        provider: Some(id),
        retry_after: result.as_ref().err().and_then(|f| f.retry_after),
        ..Check::new(
            format!("provider {}", id.key()),
            refused && signs_in_with_keys(services, id),
            result.map_err(|failure| failure.reason),
        )
    }
}

pub async fn run(config: &Config, services: &Services) -> Report {
    let ready = std::future::ready(Ok::<_, Infallible>(services));
    match in_parts(config, ready, |_| {}).await {
        Ok(report) => report,
        Err(never) => match never {},
    }
}

/// Runs every check at once and returns all of them. `told` first gets those
/// that may stop the start, as soon as they are done, and then the others.
/// What needs no `services` does not wait for them.
pub async fn in_parts<S: Borrow<Services>, E>(
    config: &Config,
    services: impl Future<Output = Result<S, E>>,
    told: impl FnMut(&Report),
) -> Result<Report, E> {
    let clock = Clock::new(config);
    let (tell, basics) = tokio::sync::oneshot::channel();
    let basic_checks = async {
        let checks = tokio::join!(clock.check("audio codecs", true, codecs()), async {
            if !config.features.dsp {
                return None;
            }
            let work = filters(config, config.limits.dsp_budget_units);
            Some(clock.check("filters", true, work).await)
        });
        // Nobody asks for them when there are no services.
        drop(tell.send(checks));
    };
    let ((), report) = tokio::join!(basic_checks, async {
        let services = services.await?;
        Ok(with_services(config, services.borrow(), basics, told).await)
    });
    report
}

type Basics = tokio::sync::oneshot::Receiver<(Check, Option<Check>)>;

async fn with_services(
    config: &Config,
    services: &Services,
    basics: Basics,
    mut told: impl FnMut(&Report),
) -> Report {
    // An update may have to copy the database before there are services.
    let clock = Clock::new(config);
    let enabled: Vec<ProviderId> = services.resolver.status().iter().map(|s| s.id).collect();
    let (keyed, open): (Vec<_>, Vec<_>) = enabled
        .iter()
        .copied()
        .partition(|id| signs_in_with_keys(services, *id));
    let nothing_to_play = enabled
        .is_empty()
        .then(|| Check::new("providers", true, Err("no provider is enabled".into())));
    // Lyrics stop the start only without a service, which takes no time to see.
    let lyrics_first = services.lyrics.is_none();
    // None of them needs another, and most of the time goes to waiting for the
    // providers.
    let decisive = async {
        let (basics, database, providers) = tokio::join!(
            basics,
            clock.check("database", true, async {
                services
                    .store
                    .health_check()
                    .await
                    .map(|()| "integrity ok".to_owned())
                    .map_err(|e| e.to_string())
            }),
            providers(services, clock, keyed),
        );
        let (codecs, filters) = basics.unwrap_or_else(|_| {
            let lost = Err("the check ended without a result".to_owned());
            (Check::new("audio codecs", true, lost), None)
        });
        let mut checks = vec![codecs, database];
        checks.extend(filters);
        checks.extend(nothing_to_play);
        checks.extend(providers);
        if lyrics_first {
            checks.extend(lyrics(config, services, clock).await);
        }
        Report {
            checks,
            skipped: config.resolver.skipped.clone(),
        }
    };
    let others = async {
        let (mut checks, lyrics) = tokio::join!(providers(services, clock, open), async {
            match lyrics_first {
                true => Vec::new(),
                false => lyrics(config, services, clock).await,
            }
        });
        checks.extend(lyrics);
        Report {
            checks,
            skipped: Vec::new(),
        }
    };
    let decisive = async {
        let report = decisive.await;
        told(&report);
        report
    };
    let (mut report, others) = tokio::join!(decisive, others);
    told(&others);
    report.checks.extend(others.checks);
    report.checks.sort_by_key(|check| match check.provider {
        Some(id) => enabled.iter().position(|other| *other == id),
        None if check.name.starts_with("lyrics") => Some(usize::MAX),
        None => None,
    });
    report
}

async fn providers(services: &Services, clock: Clock, ids: Vec<ProviderId>) -> Vec<Check> {
    let check = |id| provider(services, id, clock.deadline());
    let mut checks = join_all(ids.iter().map(|id| check(*id))).await;
    // With this many services one is often out of reach for a moment, and a
    // refusal has to be confirmed. One that asked for a pause gets it.
    let failed = checks.iter_mut().zip(&ids);
    let failed = failed.filter(|(first, _)| first.result.is_err() && first.retry_after.is_none());
    join_all(failed.map(|(first, id)| async {
        let refused = first.required;
        let mut second = check(*id).await;
        second.required &= refused;
        *first = second;
    }))
    .await;
    checks
}

/// Lyrics fall back between catalogs. When none answers the bot still plays,
/// and asks them again for every song.
async fn lyrics(config: &Config, services: &Services, clock: Clock) -> Vec<Check> {
    if !config.features.lyrics {
        return Vec::new();
    }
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
    let mut checks = vec![Check::new(
        "lyrics",
        services.lyrics.is_none(),
        match (working, &services.lyrics) {
            (_, None) => Err("enabled, but the service was not built".into()),
            (0, _) => Err("no lyrics catalog works".into()),
            _ => Ok(format!("{working} of {} catalogs", results.len())),
        },
    )];
    checks.extend(results);
    checks
}

/// One check per configured bot account. A refused token, or two that sign in
/// to the same account, are required to be mended; Discord being out of reach
/// is not, since the supervisor keeps trying.
pub async fn accounts<F>(accounts: impl IntoIterator<Item = (String, F)>, limit: Duration) -> Report
where
    F: Future<Output = Result<(u64, String), supervisor::Failure>>,
{
    let checks = accounts.into_iter().map(|(key, identity)| async move {
        let result = match tokio::time::timeout(limit, identity).await {
            Ok(result) => result,
            Err(_) => Err(supervisor::Failure {
                reason: TIMED_OUT.to_owned(),
                fatal: false,
            }),
        };
        (key, result)
    });
    let mut report = Report::default();
    let mut seen = std::collections::HashMap::new();
    for (key, result) in join_all(checks).await {
        let result = result.and_then(|(id, name)| match seen.insert(id, key.clone()) {
            Some(other) => Err(supervisor::Failure {
                reason: format!("is the same Discord account as bot.{other}"),
                fatal: true,
            }),
            None => Ok(format!("{name} ({id})")),
        });
        report.checks.push(Check::new(
            format!("account bot.{key}"),
            result.as_ref().is_err_and(|failure| failure.fatal),
            result.map_err(|failure| failure.reason),
        ));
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
                Check::new("database", true, Ok("integrity ok".into())),
                Check {
                    provider: Some(ProviderId::Deezer),
                    retry_after: Some(Duration::from_secs(40)),
                    ..Check::new("provider deezer", false, Err("rate limited".into()))
                },
            ],
            skipped: vec![ProviderId::Spotify],
        }
    }

    #[test]
    fn a_report_survives_the_trip_through_json() {
        let back = Report::from_json(&sample().to_json()).unwrap();
        assert_eq!(back.to_string(), sample().to_string());
        assert_eq!(back.checks[1].provider, Some(ProviderId::Deezer));
        assert_eq!(back.checks[1].retry_after, Some(Duration::from_secs(40)));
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
