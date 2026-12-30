//! Room in the process's table of open files and connections.

use std::io;

/// Open files the table has room for from the start: 8 KiB, enough for about
/// 340 calls. More than 1023 would fail where the limit is the usual 1024.
#[cfg(target_os = "linux")]
const ROOM: libc::c_int = 1023;

/// Makes room for many open files, to be called before any thread is started.
///
/// Linux doubles the table when it is full, at 64, 128, 256 and so on. In a
/// process with threads it first waits until each processor has let go of the
/// old table: the call that opened connection 128 took 20 ms (measured), and
/// the command it was for with it. A single thread waits for nobody.
pub fn make_room() -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let file = std::fs::File::open("/dev/null")?;
        // SAFETY: `file` is open, and the call only reads its arguments.
        let copy = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, ROOM) };
        if copy < 0 {
            let error = io::Error::last_os_error();
            // The limit is lower, so the table stays small.
            let limited = error.raw_os_error() == Some(libc::EINVAL);
            return if limited { Ok(()) } else { Err(error) };
        }
        // SAFETY: the call above opened it, and nothing else knows of it.
        drop(unsafe { OwnedFd::from_raw_fd(copy) });
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn there_is_room_for_the_connections_of_many_calls() {
        super::make_room().unwrap();
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let size = status.lines().find_map(|l| l.strip_prefix("FDSize:"));
        assert!(size.unwrap().trim().parse::<u32>().unwrap() >= 1024);
        let open = std::fs::read_dir("/proc/self/fd").unwrap();
        let highest = open.map(|f| f.unwrap().file_name().into_string().unwrap());
        assert!(highest.map(|f| f.parse::<u32>().unwrap()).max().unwrap() < 1023);
    }
}
