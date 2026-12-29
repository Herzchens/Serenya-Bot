//! How long the sending threads run, and before others get their turn.

use std::time::Duration;

/// The shortest turn there is, and the usual one on most machines.
const SHORTEST: Duration = Duration::from_micros(100);
const USUAL: Duration = Duration::from_micros(2_800);

/// The turns of a thread, which are as long as its work at a time.
#[derive(Default)]
pub(super) struct Turns {
    asked: Option<Duration>,
    refused: bool,
}

impl Turns {
    /// Asks for turns in which `work` is done without a break. In a shorter one
    /// it stops halfway, and all others have their turn before it goes on.
    pub(super) fn fit(&mut self, work: Duration) {
        let turn = (work + work / 4).clamp(SHORTEST, USUAL);
        // The work is never quite the same.
        let fits = |asked: Duration| turn <= asked && turn >= asked / 2;
        if self.refused || self.asked.is_some_and(fits) {
            return;
        }
        // Some room, so that a little more does not ask again.
        let turn = (turn + turn / 4).min(USUAL);
        self.asked = Some(turn);
        if let Err(error) = ask_for(turn) {
            tracing::debug!("packets may leave a little later under load: {error}");
            self.refused = true;
        }
    }
}

/// Asks for turns of this length for the calling thread.
///
/// A sender wakes every 20 ms to send for a millisecond or less. Which thread
/// runs next is decided by when its turn would be over, so one that asks for
/// short turns runs soon after it wakes, even while others want the processor.
/// It gets no more time than before: its share and its priority stay the same.
///
/// Linux has this since 6.12. Older versions take the request and do nothing
/// with it.
fn ask_for(turn: Duration) -> std::io::Result<()> {
    change(|now| now.runtime = turn.as_nanos() as u64)
}

/// Asks for a higher priority than the rest of the process has, which only some
/// may have: see `RLIMIT_NICE` and `CAP_SYS_NICE`.
///
/// Every thread gets the same share of a busy processor, however many calls it
/// sends for. A few threads that send for all calls would get less than many.
pub(super) fn go_first() -> std::io::Result<()> {
    change(|now| now.nice = (now.nice - 10).max(-20))
}

/// `struct sched_attr` as it first was, which every version understands.
#[derive(Default)]
#[repr(C)]
struct Attributes {
    size: u32,
    policy: u32,
    flags: u64,
    nice: i32,
    priority: u32,
    runtime: u64,
    deadline: u64,
    period: u64,
}

/// Changes how the calling thread is scheduled.
fn change(what: impl FnOnce(&mut Attributes)) -> std::io::Result<()> {
    const SIZE: u32 = size_of::<Attributes>() as u32;

    let checked = |result: libc::c_long| match result {
        -1 => Err(std::io::Error::last_os_error()),
        _ => Ok(()),
    };
    let mut now = Attributes::default();
    // SAFETY: the kernel writes at most `SIZE` bytes, which `now` has. Thread 0
    // is the calling one.
    checked(unsafe { libc::syscall(libc::SYS_sched_getattr, 0, &raw mut now, SIZE, 0) })?;
    // With a realtime policy it has the processor at once already.
    if now.policy != libc::SCHED_OTHER as u32 {
        return Ok(());
    }
    now.size = SIZE;
    // Not for the threads that this one starts, such as those that decode.
    now.flags |= libc::SCHED_FLAG_RESET_ON_FORK as u64;
    what(&mut now);
    // SAFETY: the kernel only reads `now`, which is as long as it says.
    checked(unsafe { libc::syscall(libc::SYS_sched_setattr, 0, &raw const now, 0) })
}

/// The processor time the calling thread has had.
pub(super) fn thread_time() -> std::io::Result<Duration> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the kernel writes one `timespec`, which `time` is.
    match unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut time) } {
        0 => Ok(Duration::new(
            time.tv_sec as u64,
            time.tv_nsec as u32,
        )),
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The nice value and the turn of the calling thread.
    fn schedule() -> (i32, u64) {
        let mut raw = [0_u64; 6];
        // SAFETY: the kernel writes at most the 48 bytes of `raw`.
        let done = unsafe { libc::syscall(libc::SYS_sched_getattr, 0, raw.as_mut_ptr(), 48, 0) };
        assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
        (raw[2] as u32 as i32, raw[3])
    }

    #[test]
    fn the_priority_stays_and_the_turn_fits_the_work() {
        // On a thread of its own: it would stay with that of another test.
        std::thread::spawn(|| {
            // SAFETY: this only lowers the priority of the calling thread.
            unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 5) };
            let mut turns = Turns::default();
            let mut after = |work: u64| {
                turns.fit(Duration::from_micros(work));
                assert!(!turns.refused, "a thread may change its own turns");
                let (nice, turn) = schedule();
                assert_eq!(nice, 5);
                turn / 1_000
            };
            let found = [10, 400, 450, 100, 90_000].map(&mut after);
            // Versions that do not know it say 0.
            assert!(found == [125, 625, 625, 156, 2_800] || found == [0; 5], "{found:?}");
        })
        .join()
        .expect("nothing above failed");
    }

    #[test]
    fn a_thread_goes_first_if_it_may() {
        std::thread::spawn(|| {
            let (before, _) = schedule();
            let allowed = go_first();
            let (after, _) = schedule();
            match allowed {
                Ok(()) => {
                    assert_eq!(after, (before - 10).max(-20));
                    let (started, _) = std::thread::spawn(schedule).join().unwrap();
                    assert_eq!(started, 0, "those it starts go first as well");
                },
                Err(error) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
                    assert_eq!(after, before);
                },
            }
        })
        .join()
        .expect("nothing above failed");
    }
}
