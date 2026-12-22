//! Gives freed heap back to the system after a burst of work.
//!
//! glibc keeps the memory that a live thread frees in that thread's arena, and
//! the tokio workers live as long as the bot. A burst such as the preflight or
//! a played track therefore stays in RSS long after it ended: evaluating
//! YouTube's player and dropping it left 37.2 MiB resident where trimming
//! brought it to 12.1 MiB (measured). `malloc_trim` hands back every free page
//! of every arena.
//!
//! The rest of a bot's RSS is its own machine code: startup touches
//! about 20 MiB of it, which never runs again, while an idle bot runs about
//! 4 MiB. Those pages stay mapped until the kernel needs the memory. Once
//! startup is over the bot unmaps its code and its read-only data, leaving
//! the pages in the page cache, so what it runs next comes back with a minor fault and no disk read
//! (measured on the real gateway: 20.6 -> 8-9.6 MiB of file pages, about 50
//! minor faults, no major fault). The kernel does the same to clean code pages
//! under memory pressure, so this adds no state the bot cannot already be in.
//!
//! Music needs little of the code too, so it is unmapped at each check while
//! something plays. The code that sends a packet comes back within
//! microseconds, long before the next one is due. Unmapping as soon as
//! playback stopped made the next play start 1-2 ms later (measured), so the
//! first check without music, a short one after the bot left a channel, only
//! gives back heap. A paused stream plays nothing, so it counts as idle.
//! After ten idle minutes only the connections are
//! left at work, and a check does nothing until the bot has grown again.
//! `SERENYA_KEEP_CODE_MAPPED=1` turns it off.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

/// How often the bot gives memory back.
const CHECK: Duration = Duration::from_secs(30);

/// The same just after the bot left a channel: what it needed there goes, and
/// is made again when somebody calls it back. Long enough for the call to have
/// been taken down, and for channels left together to be one release.
const LEFT_CHECK: Duration = Duration::from_secs(2);

/// Idle checks that always give back. By the last of them everything cached
/// for some minutes has expired.
const SETTLING: u32 = 20;

/// Growth since the last release that is worth another one.
const GROWN: u64 = 1024 * 1024;

/// Returns free heap pages to the system. A no-op off glibc.
pub fn release() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim` has no preconditions; it takes the arena locks
    // itself and only returns pages that hold no live allocation.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Unmaps the executable's machine code; it is read back from the page cache
/// on its next use. A no-op off Linux glibc, and only a warning if it fails.
pub fn unmap_code() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if let Err(e) = linux::unmap_code() {
        tracing::warn!(error = %e, "unmapping idle code failed");
    }
}

/// Gives back what startup used, once it is over: its heap and its code.
pub fn settle() {
    release();
    if !keep_code_mapped() {
        unmap_code();
    }
}

/// What of this process is in memory, in bytes. `None` where the system does
/// not say.
fn resident() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_ascii_whitespace().nth(1)?.parse().ok()?;
    // The unit only scales the threshold; pages are 4 KiB on what we build for.
    Some(pages * 4096)
}

/// The variable glibc reads, once, for its number of malloc arenas.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const ARENA_MAX: &str = "MALLOC_ARENA_MAX";

/// Keeps glibc to one malloc arena. A thread that finds an arena locked may
/// create another, up to eight per CPU, and what it frees stays there: with
/// one arena an idle bot held 360-500 KiB less, and playback started as fast
/// with 8 and 32 guilds playing (measured). glibc reads the limit only as a process
/// starts, so the bot starts itself again with `MALLOC_ARENA_MAX=1`, unless the
/// variable is set: an operator's value, whatever it is, is kept. Returns only
/// when it did not restart, which costs the memory and nothing else.
pub fn limit_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if wants_arena_limit(std::env::var_os(ARENA_MAX).as_deref()) {
        let error = linux::restart_with(ARENA_MAX, "1");
        eprintln!("serenya: could not restart with one malloc arena: {error}");
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn wants_arena_limit(current: Option<&std::ffi::OsStr>) -> bool {
    current.is_none()
}

fn keep_code_mapped() -> bool {
    std::env::var_os("SERENYA_KEEP_CODE_MAPPED").is_some_and(|v| v == "1")
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod linux {
    use std::io;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    /// Replaces this process with the same program and arguments, `key` set
    /// to `value`. Returns only on failure.
    pub(super) fn restart_with(key: &str, value: &str) -> io::Error {
        let mut arguments = std::env::args_os();
        let name = arguments.next().unwrap_or_default();
        match std::env::current_exe() {
            Ok(exe) => Command::new(exe)
                .arg0(name)
                .args(arguments)
                .env(key, value)
                .exec(),
            Err(error) => error,
        }
    }

    /// The executable's own mappings that hold only pages of the file: its
    /// code and its read-only data (constants, unwind tables), from
    /// `/proc/self/smaps`. A read-only mapping with an anonymous page is
    /// relocation data (RELRO) the loader wrote before protecting it, and is
    /// left alone; a read-only mapping cannot gain such a page afterwards.
    pub(super) fn file_ranges(smaps: &str, exe: &str) -> Vec<(usize, usize)> {
        let mut ranges = Vec::new();
        let mut current: Option<(usize, usize)> = None;
        let mut close = |current: &mut Option<(usize, usize)>, clean: bool| {
            if let Some(range) = current.take()
                && clean
            {
                ranges.push(range);
            }
        };
        for line in smaps.lines() {
            if let Some(anonymous) = line.strip_prefix("Anonymous:") {
                let pages = anonymous.trim().trim_end_matches("kB").trim();
                close(&mut current, pages == "0");
                continue;
            }
            let mut fields = line.split_ascii_whitespace();
            let (Some(range), Some(perms)) = (fields.next(), fields.next()) else {
                continue;
            };
            let Some((start, end)) = range.split_once('-') else {
                continue;
            };
            let (Ok(start), Ok(end)) = (
                usize::from_str_radix(start, 16),
                usize::from_str_radix(end, 16),
            ) else {
                continue;
            };
            // A new mapping whose Anonymous line never came is not trusted.
            close(&mut current, false);
            let path = line
                .splitn(6, |c: char| c.is_ascii_whitespace())
                .nth(5)
                .map(str::trim_start);
            if matches!(perms, "r-xp" | "r--p") && path == Some(exe) && start < end {
                current = Some((start, end));
            }
        }
        ranges
    }

    pub(super) fn unmap_code() -> io::Result<()> {
        let exe = std::fs::read_link("/proc/self/exe")?;
        let exe = exe
            .to_str()
            .ok_or_else(|| io::Error::other("executable path is not UTF-8"))?;
        let smaps = std::fs::read_to_string("/proc/self/smaps")?;
        for (start, end) in file_ranges(&smaps, exe) {
            // SAFETY: the range is a whole private, read-only mapping of the
            // executable file, taken from this process's own smaps, with no
            // anonymous page: every page in it is the file's, so
            // MADV_DONTNEED discards nothing the kernel cannot refill from
            // the file on its next access, exactly as after reclaim. Being
            // read-only, it cannot gain a written page in between. No memory
            // is freed and no Rust reference is invalidated.
            let result = unsafe {
                libc::madvise(start as *mut libc::c_void, end - start, libc::MADV_DONTNEED)
            };
            if result != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// Gives memory back every `CHECK`, unless a long idle bot has not grown.
/// `left` tells that the bot left a channel, and brings the next checks
/// forward. `expire` drops what is cached and has expired.
pub async fn release_regularly(is_idle: impl Fn() -> bool, expire: impl Fn(), left: Arc<Notify>) {
    let mut idle = Idle::default();
    let mut checks = Checks::new(Instant::now());
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(checks.next) => {}
            () = left.notified() => {
                checks.left(Instant::now());
                idle.checks = 0;
                continue;
            }
        }
        checks.done(Instant::now());
        let give_back = match idle.step(is_idle(), resident) {
            Release::Nothing => continue,
            Release::Heap => release,
            Release::HeapAndCode => settle,
        };
        expire();
        let timed = move || {
            let began = std::time::Instant::now();
            give_back();
            began.elapsed()
        };
        match tokio::task::spawn_blocking(timed).await {
            Ok(took) => tracing::debug!(?took, "gave memory back"),
            Err(_) => tracing::warn!("returning memory to the system failed"),
        }
        idle.after = resident();
    }
}

/// What one check gives back.
#[derive(Debug, PartialEq, Eq)]
enum Release {
    Nothing,
    Heap,
    HeapAndCode,
}

/// When to look whether the bot is idle.
struct Checks {
    next: Instant,
    /// Checks still to come at the shorter interval.
    soon: u8,
}

impl Checks {
    fn new(now: Instant) -> Self {
        Self { next: now, soon: 0 }
    }

    /// The heap goes at the first check after a departure, and the code at the
    /// second.
    fn left(&mut self, now: Instant) {
        self.soon = 2;
        self.next = self.next.min(now + LEFT_CHECK);
    }

    fn done(&mut self, now: Instant) {
        self.soon = self.soon.saturating_sub(1);
        let soon = self.soon > 0;
        self.next = now + if soon { LEFT_CHECK } else { CHECK };
    }
}

/// Counts idle checks since audio last played.
#[derive(Debug, Default)]
struct Idle {
    checks: u32,
    /// What was resident after the last release.
    after: Option<u64>,
}

impl Idle {
    fn step(&mut self, idle: bool, resident: impl FnOnce() -> Option<u64>) -> Release {
        if !idle {
            self.checks = 0;
            return Release::HeapAndCode;
        }
        self.checks = self.checks.saturating_add(1);
        // The first idle check may come just before the next song.
        match self.checks {
            1 => Release::Heap,
            2..=SETTLING => Release::HeapAndCode,
            _ => match (self.after, resident()) {
                (Some(after), Some(now)) if now < after + GROWN => Release::Nothing,
                _ => Release::HeapAndCode,
            },
        }
    }
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::linux::file_ranges;

    #[test]
    fn code_is_unmapped_at_each_check_but_the_first_without_music() {
        use super::Release::{Heap, HeapAndCode};
        let mut idle = super::Idle::default();
        let steps: Vec<_> = [
            true, true, false, true, true, true, false, false, true, false, true, true,
        ]
        .into_iter()
        .map(|quiet| idle.step(quiet, || None))
        .collect();
        assert_eq!(
            steps,
            [
                Heap,
                HeapAndCode,
                HeapAndCode,
                Heap,
                HeapAndCode,
                HeapAndCode,
                HeapAndCode,
                HeapAndCode,
                Heap,
                HeapAndCode,
                Heap,
                HeapAndCode
            ]
        );
    }

    #[test]
    fn a_long_idle_bot_is_left_alone_until_it_has_grown() {
        use super::Release::{Heap, HeapAndCode, Nothing};
        use super::{GROWN, SETTLING};
        let mut idle = super::Idle::default();
        assert_eq!(idle.step(true, || None), Heap);
        for _ in 2..=SETTLING {
            assert_eq!(idle.step(true, || panic!("not asked yet")), HeapAndCode);
        }
        idle.after = Some(5 * GROWN);
        for _ in 0..100 {
            assert_eq!(idle.step(true, || Some(6 * GROWN - 1)), Nothing);
        }
        assert_eq!(idle.step(true, || Some(6 * GROWN)), HeapAndCode);
        idle.after = Some(5 * GROWN);
        assert_eq!(idle.step(true, || Some(5 * GROWN)), Nothing);
        // Music, and it starts over.
        assert_eq!(idle.step(false, || None), HeapAndCode);
        assert_eq!(idle.step(true, || Some(0)), Heap);
        assert_eq!(idle.step(true, || Some(0)), HeapAndCode);
    }

    /// Not compared with what was resident before: other tests give memory back
    /// meanwhile.
    #[test]
    fn the_system_says_what_is_resident() {
        let held = vec![1_u8; 32 << 20];
        let resident = super::resident().unwrap();
        assert_eq!(std::hint::black_box(&held)[7], 1);
        assert!((30 << 20..64 << 30).contains(&resident), "{resident}");
    }

    #[test]
    fn a_departure_brings_two_checks_forward() {
        use super::{CHECK, LEFT_CHECK};
        let start = tokio::time::Instant::now();
        let mut checks = super::Checks::new(start);
        checks.done(start);
        assert_eq!(checks.next, start + CHECK);
        checks.left(start);
        assert_eq!(checks.next, start + LEFT_CHECK);
        // Further departures do not put it off.
        checks.left(start + LEFT_CHECK / 2);
        assert_eq!(checks.next, start + LEFT_CHECK);
        let first = checks.next;
        checks.done(first);
        assert_eq!(checks.next, first + LEFT_CHECK);
        let second = checks.next;
        checks.done(second);
        assert_eq!(checks.next, second + CHECK);
    }

    #[test]
    fn an_arena_limit_already_set_is_kept() {
        assert!(super::wants_arena_limit(None));
        for set in ["1", "8", "0", ""] {
            assert!(!super::wants_arena_limit(Some(std::ffi::OsStr::new(set))));
        }
    }

    #[test]
    fn only_clean_file_pages_of_the_executable_are_selected() {
        let smaps = "\
5600-5700 r--p 00000000 08:01 7 /opt/serenya
Rss:                  12 kB
Anonymous:             0 kB
5700-5900 r-xp 00001000 08:01 7 /opt/serenya
Anonymous:             0 kB
5900-5a00 r--p 00003000 08:01 7 /opt/serenya
Anonymous:             8 kB
5a00-5b00 rw-p 00004000 08:01 7 /opt/serenya
Anonymous:             0 kB
7000-7100 r-xp 00000000 08:01 9 /usr/lib/libc.so.6
Anonymous:             0 kB
7200-7300 r-xp 00000000 08:01 8 /opt/serenya old
Anonymous:             0 kB
7400-7500 rwxp 00000000 00:00 0
Anonymous:             4 kB
7600-7700 r-xp 00000000 08:01 7 /opt/serenya (deleted)
Anonymous:             0 kB
7800-7900 r--p 00009000 08:01 7 /opt/serenya
7a00-7b00 r-xp 0000a000 08:01 7 /opt/serenya
";
        assert_eq!(
            file_ranges(smaps, "/opt/serenya"),
            [(0x5600, 0x5700), (0x5700, 0x5900)]
        );
        assert_eq!(file_ranges(smaps, "/opt/serenya old"), [(0x7200, 0x7300)]);
    }

    #[test]
    fn code_still_runs_after_it_was_unmapped() {
        super::unmap_code();
        // The code below and the test harness fault their pages back in.
        let total: u64 = (1..=1000u64).map(|n| n * n).sum();
        assert_eq!(std::hint::black_box(total), 333_833_500);
        // So do constants.
        static WORDS: [&str; 3] = ["read", "only", "data"];
        assert_eq!(std::hint::black_box(&WORDS).concat(), "readonlydata");
        super::release();
        super::unmap_code();
    }
}
