//! Gives freed heap back to the system after a burst of work.
//!
//! glibc keeps the memory that a live thread frees in that thread's arena, and
//! the tokio workers live as long as the bot. A burst such as the preflight or
//! a played track therefore stays in RSS long after it ended: evaluating
//! YouTube's player and dropping it left 37.2 MiB resident where trimming
//! brought it to 12.1 MiB (measured). `malloc_trim` hands back every free page
//! of every arena.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;

/// How often an idle bot gives memory back.
const IDLE_CHECK: Duration = Duration::from_secs(30);

/// Returns free heap pages to the system. A no-op off glibc.
pub fn release() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim` has no preconditions; it takes the arena locks
    // itself and only returns pages that hold no live allocation.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Gives memory back every `IDLE_CHECK` while no stream is playing. Trimming
/// walks the heap, so it never runs while audio does; idle, it costs well under
/// a millisecond.
pub async fn release_while_idle(streams: Arc<Semaphore>, capacity: usize) {
    let mut tick = tokio::time::interval(IDLE_CHECK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if streams.available_permits() >= capacity
            && tokio::task::spawn_blocking(release).await.is_err()
        {
            tracing::warn!("returning memory to the system failed");
        }
    }
}
