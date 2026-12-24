//! The status under the bot's name: how many people listen now.

use std::time::Duration;

use tokio::task::AbortHandle;

use crate::ui::reply::counted;

/// Servers arrive one by one after the connection is there.
const ARRIVAL: Duration = Duration::from_secs(15);

/// Ends its updates with the connection they belong to.
pub(super) struct Updates(AbortHandle);

impl Drop for Updates {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn text(listeners: usize) -> String {
    let said = match listeners {
        0 => crate::tr!("status.idle"),
        n => counted(n as u64, "listening"),
    };
    format!("\u{1f3a7} {said}")
}

/// Has `tell` show the count when a connection starts and again every `period`
/// in which it changed. Discord keeps the last one for as long as the
/// connection can be resumed.
pub(super) fn keep(
    period: Duration,
    listeners: impl Fn() -> usize + Send + 'static,
    tell: impl Fn(String) + Send + 'static,
) -> Updates {
    let updates = crate::logging::spawn(async move {
        tokio::time::sleep(ARRIVAL).await;
        let mut shown = None;
        loop {
            let now = text(listeners());
            if shown.as_ref() != Some(&now) {
                tell(now.clone());
                shown = Some(now);
            }
            tokio::time::sleep(period).await;
        }
    });
    Updates(updates.abort_handle())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_status_is_sent_when_it_changes_and_not_more_often_than_asked() {
        let period = Duration::from_secs(300);
        let people = Arc::new(AtomicUsize::new(0));
        let (sent, seen) = std::sync::mpsc::channel();
        let count = people.clone();
        let updates = keep(
            period,
            move || count.load(Ordering::SeqCst),
            move |text| sent.send(text).unwrap(),
        );
        let all = || seen.try_iter().collect::<Vec<_>>();

        tokio::time::sleep(ARRIVAL + Duration::from_secs(1)).await;
        assert_eq!(all(), [text(0)]);
        for n in 1..50 {
            people.store(n, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        assert!(all().is_empty(), "too early");
        tokio::time::sleep(period).await;
        assert_eq!(all(), ["\u{1f3a7} 49 people listening"]);
        tokio::time::sleep(10 * period).await;
        assert!(all().is_empty(), "nothing changed");
        people.store(1, Ordering::SeqCst);
        tokio::time::sleep(period).await;
        assert_eq!(all(), ["\u{1f3a7} 1 person listening"]);

        drop(updates);
        people.store(2, Ordering::SeqCst);
        tokio::time::sleep(10 * period).await;
        assert!(all().is_empty(), "its connection is gone");
    }
}
