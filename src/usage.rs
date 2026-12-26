//! What this process costs the host, in the terms the kernel uses. They answer
//! different questions and are never added up or swapped for one another:
//!
//! - RSS counts every page that is mapped and present, shared ones in full.
//! - PSS counts a shared page in part, by how many processes map it.
//! - Anonymous memory is the heap and the stacks, without files such as the
//!   program's own code.
//! - The cgroup is charged for everything the service touched, page cache too.

use std::time::Duration;

use serde::Serialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// Cheap enough to take every second.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Memory {
    pub rss: u64,
    /// `None` where the system does not say.
    pub anonymous: Option<u64>,
    pub threads: Option<u64>,
}

/// What takes the kernel a walk over every page of the process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shares {
    pub pss: u64,
    pub pss_anonymous: Option<u64>,
    pub pss_file: Option<u64>,
}

/// The bytes of `name` in a listing such as `/proc/self/status`.
fn kilobytes(text: &str, name: &str) -> Option<u64> {
    let value = text
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
    let value = value.trim().strip_suffix("kB")?.trim();
    Some(value.parse::<u64>().ok()? * 1024)
}

fn memory_in(status: &str) -> Option<Memory> {
    let threads = status
        .lines()
        .find_map(|line| line.strip_prefix("Threads:"))
        .and_then(|value| value.trim().parse().ok());
    Some(Memory {
        rss: kilobytes(status, "VmRSS")?,
        anonymous: kilobytes(status, "RssAnon"),
        threads,
    })
}

fn shares_in(rollup: &str) -> Option<Shares> {
    Some(Shares {
        pss: kilobytes(rollup, "Pss")?,
        pss_anonymous: kilobytes(rollup, "Pss_Anon"),
        pss_file: kilobytes(rollup, "Pss_File"),
    })
}

/// `None` where the system does not account for shared pages.
pub fn shares() -> Option<Shares> {
    shares_in(&std::fs::read_to_string("/proc/self/smaps_rollup").ok()?)
}

/// What the control group of the service is charged for, if it has one.
pub fn cgroup() -> Option<u64> {
    let groups = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = groups.lines().find_map(|line| line.strip_prefix("0::"))?;
    let file = format!(
        "/sys/fs/cgroup{}/memory.current",
        path.trim_end_matches('/')
    );
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// This process alone. It starts no helper processes.
pub struct Sampler {
    system: System,
    pid: Pid,
}

impl Sampler {
    pub fn new() -> Result<Self, sysinfo::Error> {
        Ok(Self {
            system: System::new()?,
            pid: Pid::from_u32(std::process::id()),
        })
    }

    /// Memory now, and the processor time used since the process began.
    pub fn sample(&mut self) -> (Memory, Duration) {
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[self.pid]),
            false,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let process = self.system.process(self.pid);
        let cpu = process.map_or(0, |p| p.accumulated_cpu_time());
        let status = std::fs::read_to_string("/proc/self/status").ok();
        let memory = status.as_deref().and_then(memory_in);
        let memory = memory.unwrap_or_else(|| Memory {
            rss: process.map_or(0, |p| p.memory()),
            ..Memory::default()
        });
        (memory, Duration::from_millis(cpu))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_kernel_lists() {
        let status = "Name:\tserenya\nVmPeak:\t  900 kB\nVmRSS:\t   31948 kB\nRssAnon:\t    5088 kB\nRssFile:\t   26860 kB\nThreads:\t9\n";
        let expected = Memory {
            rss: 31948 * 1024,
            anonymous: Some(5088 * 1024),
            threads: Some(9),
        };
        assert_eq!(memory_in(status), Some(expected));
        let rollup = "5581-7ffe ---p 00000000 00:00 0 [rollup]\nRss:  31948 kB\nPss:  24832 kB\nPss_Dirty: 5100 kB\nPss_Anon: 5088 kB\nPss_File: 19744 kB\n";
        let expected = Shares {
            pss: 24832 * 1024,
            pss_anonymous: Some(5088 * 1024),
            pss_file: Some(19744 * 1024),
        };
        assert_eq!(shares_in(rollup), Some(expected));
        assert_eq!(memory_in("Name:\tx\n"), None);
    }

    #[test]
    fn this_process_has_a_size_and_uses_processor_time() {
        let mut sampler = Sampler::new().unwrap();
        let (_, before) = sampler.sample();
        let began = std::time::Instant::now();
        // As long as it takes: a busy machine gives this thread little.
        let memory = loop {
            let (memory, after) = sampler.sample();
            if after - before >= Duration::from_millis(100) {
                break memory;
            }
            assert!(began.elapsed() < Duration::from_secs(60), "{after:?}");
        };
        assert!(memory.rss > 1024 * 1024, "{memory:?}");
        assert_eq!(memory.anonymous.is_some(), cfg!(target_os = "linux"));
        assert_eq!(shares().is_some(), cfg!(target_os = "linux"));
    }
}
