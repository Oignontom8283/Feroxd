//! A short history of the processor and the memory, for the graphs of the home page.
//!
//! It is a ring of a fixed size kept in memory (120 points, one every 5 seconds: ten minutes), so it never grows and
//! costs a few hundred bytes. Nothing is written to disk.

use feroxd_sys::procfs::{self, CpuTimes};
use feroxd_sys::source::Source;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

/// How often a point is taken.
pub const INTERVAL: Duration = Duration::from_secs(5);
/// How many points are kept.
pub const CAPACITY: usize = 120;

#[derive(Default)]
struct Inner {
    last: Option<CpuTimes>,
    /// Per thousand (0 to 1000): a `u16` is enough and takes half the room of an `f32`.
    cpu: VecDeque<u16>,
    memory: VecDeque<u16>,
}

/// The history.
#[derive(Default)]
pub struct Metrics {
    inner: Mutex<Inner>,
}

/// The history as the interface asks for it: percentages, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    /// Seconds between two points.
    pub interval_seconds: u64,
    /// Processor use, in percent.
    pub cpu: Vec<f64>,
    /// Memory use, in percent.
    pub memory: Vec<f64>,
}

fn push(ring: &mut VecDeque<u16>, value: u16) {
    if ring.len() >= CAPACITY {
        ring.pop_front();
    }
    ring.push_back(value);
}

fn per_thousand(part: u64, whole: u64) -> Option<u16> {
    let value = (part.checked_mul(1000)?).checked_div(whole)?;
    u16::try_from(value.min(1000)).ok()
}

impl Metrics {
    /// An empty history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes one point. What cannot be read is skipped: a gap is better than a made-up number.
    pub fn sample(&self, src: &(impl Source + ?Sized)) {
        let cpu = src
            .read("/proc/stat")
            .ok()
            .and_then(|t| procfs::parse_cpu_stat(&t).ok());
        let memory = src
            .read("/proc/meminfo")
            .ok()
            .and_then(|t| procfs::parse_meminfo(&t).ok())
            .and_then(|m| per_thousand(m.used_kib(), m.total_kib));
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(now) = cpu {
            if let Some(before) = inner.last {
                // the counters only go up; if they do not, the machine rebooted between two points
                if now.total > before.total {
                    if let Some(v) = per_thousand(
                        now.busy.saturating_sub(before.busy),
                        now.total - before.total,
                    ) {
                        push(&mut inner.cpu, v);
                    }
                }
            }
            inner.last = Some(now);
        }
        if let Some(v) = memory {
            push(&mut inner.memory, v);
        }
    }

    /// The history so far.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let percent = |ring: &VecDeque<u16>| ring.iter().map(|v| f64::from(*v) / 10.0).collect();
        Snapshot {
            interval_seconds: INTERVAL.as_secs(),
            cpu: percent(&inner.cpu),
            memory: percent(&inner.memory),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::source::FakeFs;

    fn machine(user: u64, idle: u64, used_kib: u64) -> FakeFs {
        FakeFs::new()
            .with(
                "/proc/stat",
                &format!("cpu  {user} 0 0 {idle} 0 0 0 0 0 0\ncpu0 1 2 3 4 5 6 7 8 9 10\n"),
            )
            .with(
                "/proc/meminfo",
                &format!(
                    "MemTotal: 1000 kB\nMemFree: {} kB\nMemAvailable: {} kB\n",
                    1000 - used_kib,
                    1000 - used_kib
                ),
            )
    }

    #[test]
    fn the_processor_use_is_the_change_between_two_points() {
        let m = Metrics::new();
        m.sample(&machine(100, 900, 400));
        assert!(
            m.snapshot().cpu.is_empty(),
            "one point has nothing to compare with"
        );
        assert_eq!(m.snapshot().memory, vec![40.0]);
        m.sample(&machine(150, 950, 500)); // 50 busy of 100
        m.sample(&machine(150, 1050, 500)); // 0 busy of 100
        let s = m.snapshot();
        assert_eq!(s.cpu, vec![50.0, 0.0]);
        assert_eq!(s.memory, vec![40.0, 50.0, 50.0]);
        assert_eq!(s.interval_seconds, 5);
    }

    #[test]
    fn the_history_never_grows_beyond_its_size() {
        let m = Metrics::new();
        for i in 0..(CAPACITY as u64 + 50) {
            m.sample(&machine(i, i * 3, 100));
        }
        let s = m.snapshot();
        assert_eq!(s.cpu.len(), CAPACITY);
        assert_eq!(s.memory.len(), CAPACITY);
    }

    #[test]
    fn unreadable_or_backwards_counters_leave_a_gap_not_a_wrong_number() {
        let m = Metrics::new();
        m.sample(&machine(100, 100, 100));
        m.sample(&FakeFs::new());
        assert_eq!(m.snapshot().memory.len(), 1);
        m.sample(&machine(10, 10, 100)); // after a reboot the counters start again
        assert!(m.snapshot().cpu.is_empty());
        m.sample(&machine(20, 110, 100)); // 10 busy of 110
        assert_eq!(m.snapshot().cpu.len(), 1);
        assert!(m.snapshot().cpu[0] > 8.0 && m.snapshot().cpu[0] < 10.0);
    }
}
