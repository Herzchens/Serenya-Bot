//! How long the sending threads run before others get their turn.

/// Asks for turns of 0.1 ms, the shortest there are, for the calling thread.
///
/// A sender wakes every 20 ms to send for well under a millisecond. Which thread
/// runs next is decided by when its turn would be over, so one that asks for
/// short turns runs soon after it wakes, even while others want the processor.
/// It gets no more time than before: its share and its priority stay the same.
///
/// Linux has this since 6.12. Older versions take the request and do nothing
/// with it.
#[cfg(target_os = "linux")]
pub(super) fn shorten() -> std::io::Result<()> {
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
    const SIZE: u32 = size_of::<Attributes>() as u32;
    const SHORTEST_NS: u64 = 100_000;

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
    now.runtime = SHORTEST_NS;
    // SAFETY: the kernel only reads `now`, which is as long as it says.
    checked(unsafe { libc::syscall(libc::SYS_sched_setattr, 0, &raw const now, 0) })
}

#[cfg(not(target_os = "linux"))]
pub(super) fn shorten() -> std::io::Result<()> {
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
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
    fn the_priority_stays_and_the_turn_is_short() {
        // On a thread of its own: it would stay with that of another test.
        std::thread::spawn(|| {
            // SAFETY: this only lowers the priority of the calling thread.
            unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 5) };
            shorten().expect("a thread may change its own turns");
            let (nice, turn) = schedule();
            assert_eq!(nice, 5);
            // Versions that do not know it say 0.
            assert!(turn == 100_000 || turn == 0, "{turn}");
        })
        .join()
        .expect("nothing above failed");
    }
}
