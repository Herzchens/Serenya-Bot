//! Providers that failed a capability check. One is left out of searches and
//! fallbacks, checked again every [`RECHECK`], and serves again only after a
//! check has succeeded. While every provider works nothing here runs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use resonare::{ProviderId, Resonare};
use serenya_store::Config;
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::logging::redact_secrets;
use crate::player::Services;
use crate::preflight::{self, Check, Report};

/// Between two checks of a provider that is offline.
pub const RECHECK: Duration = Duration::from_secs(300);
/// The longest a provider may put off its next check by asking for a pause.
const LONGEST_PAUSE: Duration = Duration::from_secs(6 * 3600);

/// The failed checks in a row of a provider that is offline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempts {
    pub count: u32,
    pub last: Instant,
    pub next: Instant,
}

#[derive(Default)]
pub struct Recovery {
    /// Held during a check, so that two never ask the same provider at once.
    checking: tokio::sync::Mutex<()>,
    failed: Mutex<HashMap<ProviderId, Attempts>>,
    changed: Notify,
}

impl Recovery {
    fn failed(&self) -> MutexGuard<'_, HashMap<ProviderId, Attempts>> {
        self.failed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// When `id` was checked and will be again; `None` while it serves.
    pub fn attempts(&self, id: ProviderId) -> Option<Attempts> {
        self.failed().get(&id).copied()
    }

    /// Takes providers whose check failed out of service and brings those that
    /// passed back.
    pub fn record(&self, resolver: &Resonare, checks: &[Check]) {
        for check in checks {
            let Some(id) = check.provider else { continue };
            match &check.result {
                Ok(_) => {
                    self.failed().remove(&id);
                    if resolver.bring_back(id) {
                        tracing::info!(provider = id.key(), "provider is back in service");
                    }
                }
                Err(error) => {
                    let reason = redact_secrets(error);
                    let now = Instant::now();
                    let pause = check.retry_after.unwrap_or_default().min(LONGEST_PAUSE);
                    let pause = pause.max(RECHECK);
                    let count = {
                        let mut failed = self.failed();
                        let count = failed.get(&id).map_or(0, |a| a.count).saturating_add(1);
                        let next = now + pause;
                        failed.insert(
                            id,
                            Attempts {
                                count,
                                last: now,
                                next,
                            },
                        );
                        count
                    };
                    resolver.take_offline(id, reason.clone());
                    let seconds = pause.as_secs();
                    if count == 1 {
                        tracing::warn!(
                            provider = id.key(), %reason, retry_in = seconds,
                            "provider taken out of service after a failed check"
                        );
                    } else {
                        tracing::info!(
                            provider = id.key(), %reason, attempt = count, retry_in = seconds,
                            "provider still out of service"
                        );
                    }
                }
            }
        }
        self.changed.notify_one();
    }

    fn next(&self) -> Option<(ProviderId, Instant)> {
        self.failed()
            .iter()
            .map(|(id, attempts)| (*id, attempts.next))
            .min_by_key(|(_, next)| *next)
    }
}

/// Runs the preflight on services in use, and acts on what it finds.
pub async fn check_all(config: &Config, services: &Services) -> Report {
    let _one = services.recovery.checking.lock().await;
    let report = preflight::run(config, services).await;
    services.recovery.record(&services.resolver, &report.checks);
    report
}

/// Checks the providers that are offline, one at a time, for as long as the
/// bot runs.
pub async fn keep_checking(services: Arc<Services>, limit: Duration) {
    let recovery = &services.recovery;
    loop {
        let Some((id, due)) = recovery.next() else {
            recovery.changed.notified().await;
            continue;
        };
        tokio::select! {
            () = tokio::time::sleep_until(due) => {}
            () = recovery.changed.notified() => continue,
        }
        let _one = recovery.checking.lock().await;
        // Somebody may have run the checks meanwhile.
        if recovery
            .attempts(id)
            .is_none_or(|a| a.next > Instant::now())
        {
            continue;
        }
        let check = preflight::provider(&services, id, Instant::now() + limit).await;
        recovery.record(&services.resolver, &[check]);
    }
}

#[cfg(test)]
mod tests;
