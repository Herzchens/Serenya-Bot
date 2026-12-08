//! Keeps one bot account running without involving the others: a connection
//! that ends is started again after a growing pause, a bounded number of
//! times, and an account that cannot work is given up on by itself.

use std::future::Future;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub first_delay: Duration,
    pub max_delay: Duration,
    /// Restarts in a row before giving up.
    pub restarts: u32,
    /// A connection that lasted this long starts the count again.
    pub stable: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            first_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(60),
            restarts: 8,
            stable: Duration::from_secs(300),
        }
    }
}

impl Policy {
    fn delay(&self, failure: u32) -> Duration {
        let doubled = 2u32.saturating_pow(failure.saturating_sub(1));
        self.first_delay.saturating_mul(doubled).min(self.max_delay)
    }
}

/// Why a connection ended without being asked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub reason: String,
    /// Trying again cannot help: a refused token or intent.
    pub fatal: bool,
}

/// Runs `connect` until it ends on request (`Ok`) or the account has to be
/// given up on. `connect` is expected to return `Ok` once `stop` turns true.
pub async fn supervise<F, Fut>(
    account: &str,
    policy: Policy,
    mut stop: watch::Receiver<bool>,
    mut connect: F,
) -> Result<(), Failure>
where
    F: FnMut(watch::Receiver<bool>) -> Fut,
    Fut: Future<Output = Result<(), Failure>>,
{
    let mut failures = 0;
    loop {
        if *stop.borrow() {
            return Ok(());
        }
        let started = Instant::now();
        let Err(failure) = connect(stop.clone()).await else {
            return Ok(());
        };
        if started.elapsed() >= policy.stable {
            failures = 0;
        }
        failures += 1;
        if failure.fatal || failures > policy.restarts {
            return Err(failure);
        }
        let delay = policy.delay(failures);
        tracing::warn!(
            account,
            reason = %failure.reason,
            attempt = failures,
            seconds = delay.as_secs(),
            "account connection ended; restarting it"
        );
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            // A closed channel means the process is going away as well.
            _ = stop.wait_for(|stop| *stop) => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    fn failure(fatal: bool) -> Failure {
        Failure {
            reason: "gone".into(),
            fatal,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn restarts_are_bounded_and_spaced_out() {
        let (_stop, receiver) = watch::channel(false);
        let began = Instant::now();
        let mut tries = 0;
        let ended = supervise("a", Policy::default(), receiver, |_| {
            tries += 1;
            async { Err(failure(false)) }
        })
        .await;
        assert_eq!(ended, Err(failure(false)));
        assert_eq!(tries, 9);
        // 1+2+4+8+16+32 and then two capped at a minute.
        assert_eq!(began.elapsed(), Duration::from_secs(183));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_account_is_not_retried() {
        let (_stop, receiver) = watch::channel(false);
        let mut tries = 0;
        let ended = supervise("a", Policy::default(), receiver, |_| {
            tries += 1;
            async { Err(failure(true)) }
        })
        .await;
        assert_eq!(ended, Err(failure(true)));
        assert_eq!(tries, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_connection_earns_the_attempts_back() {
        let (_stop, receiver) = watch::channel(false);
        let mut tries = 0;
        let policy = Policy {
            restarts: 1,
            ..Policy::default()
        };
        let ended = supervise("a", policy, receiver, |_| {
            tries += 1;
            let lasts = tries < 4;
            async move {
                if lasts {
                    tokio::time::sleep(Duration::from_secs(400)).await;
                }
                Err(failure(false))
            }
        })
        .await;
        assert!(ended.is_err());
        assert_eq!(tries, 4);
    }

    #[tokio::test(start_paused = true)]
    async fn one_account_failing_leaves_the_other_running() {
        let (stop, receiver) = watch::channel(false);
        let alive = Arc::new(AtomicU32::new(0));
        let healthy = {
            let alive = alive.clone();
            let receiver = receiver.clone();
            tokio::spawn(async move {
                supervise("healthy", Policy::default(), receiver, |mut stop| {
                    alive.fetch_add(1, Ordering::SeqCst);
                    async move {
                        stop.wait_for(|stop| *stop).await.ok();
                        Ok(())
                    }
                })
                .await
            })
        };
        let broken = supervise("broken", Policy::default(), receiver, |_| async {
            Err(failure(true))
        })
        .await;
        assert!(broken.is_err());
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(!healthy.is_finished());
        assert_eq!(alive.load(Ordering::SeqCst), 1, "it was never restarted");
        stop.send(true).unwrap();
        assert_eq!(healthy.await.unwrap(), Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_interrupts_the_pause() {
        let (stop, receiver) = watch::channel(false);
        let task = tokio::spawn(async move {
            supervise("a", Policy::default(), receiver, |_| async {
                Err(failure(false))
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        stop.send(true).unwrap();
        assert_eq!(task.await.unwrap(), Ok(()));
    }
}
