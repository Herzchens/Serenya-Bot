//! Keeps one bot account running without involving the others: a connection
//! that ends is started again after a growing pause, for as long as it takes,
//! and an account that Discord refuses is given up on by itself.

use std::future::Future;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub first_delay: Duration,
    pub max_delay: Duration,
    /// After a connection that lasted this long the pause is short again.
    pub stable: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            first_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(300),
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

/// Runs `connect` until it ends on request (`Ok`) or the account is refused.
/// An outage, however long, is waited out: ending the process instead would
/// only have it started again into the same outage, without its sessions. `connect` is expected to return `Ok` once `stop` turns true.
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
    let mut failures = 0u32;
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
        failures = failures.saturating_add(1);
        if failure.fatal {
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
    async fn an_outage_is_waited_out_with_growing_pauses() {
        let (stop, receiver) = watch::channel(false);
        let began = Instant::now();
        let mut tries = Vec::new();
        let ended = supervise("a", Policy::default(), receiver, |_| {
            tries.push(began.elapsed().as_secs());
            if tries.len() == 13 {
                stop.send(true).unwrap();
            }
            async { Err(failure(false)) }
        })
        .await;
        assert_eq!(ended, Ok(()));
        // Doubling from a second, then every five minutes.
        let expected = [0, 1, 3, 7, 15, 31, 63, 127, 255, 511, 811, 1111, 1411];
        assert_eq!(tries, expected);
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
    async fn after_a_long_connection_the_pause_is_short_again() {
        let (stop, receiver) = watch::channel(false);
        let mut began = Vec::new();
        supervise("a", Policy::default(), receiver, |_| {
            began.push(Instant::now());
            let lasts = began.len() == 5;
            if began.len() == 6 {
                stop.send(true).unwrap();
            }
            async move {
                if lasts {
                    tokio::time::sleep(Duration::from_secs(400)).await;
                }
                Err(failure(false))
            }
        })
        .await
        .unwrap();
        assert_eq!(began[4] - began[3], Duration::from_secs(8));
        assert_eq!(began[5] - began[4], Duration::from_secs(401));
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
