//! Memory, load and uptime from `/proc`.

use crate::source::{ParseError, bad};

/// Memory figures, in KiB as the kernel reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemInfo {
    /// Total usable RAM.
    pub total_kib: u64,
    /// Completely unused RAM.
    pub free_kib: u64,
    /// RAM available to programs without swapping (absent on very old kernels).
    pub available_kib: Option<u64>,
    /// Total swap space.
    pub swap_total_kib: u64,
    /// Unused swap space.
    pub swap_free_kib: u64,
}

impl MemInfo {
    /// RAM in use, counting reclaimable caches as free when the kernel says so.
    #[must_use]
    pub fn used_kib(&self) -> u64 {
        self.total_kib
            .saturating_sub(self.available_kib.unwrap_or(self.free_kib))
    }
}

/// Parses `/proc/meminfo`.
///
/// # Errors
/// When `MemTotal` or `MemFree` is missing or not a number: that is not a kernel Feroxd understands.
pub fn parse_meminfo(text: &str) -> Result<MemInfo, ParseError> {
    let get = |key: &str| -> Option<u64> {
        text.lines().find_map(|line| {
            let (name, rest) = line.split_once(':')?;
            if name != key {
                return None;
            }
            rest.split_whitespace().next()?.parse().ok()
        })
    };
    Ok(MemInfo {
        total_kib: get("MemTotal").ok_or_else(|| bad("meminfo: MemTotal missing"))?,
        free_kib: get("MemFree").ok_or_else(|| bad("meminfo: MemFree missing"))?,
        available_kib: get("MemAvailable"),
        swap_total_kib: get("SwapTotal").unwrap_or(0),
        swap_free_kib: get("SwapFree").unwrap_or(0),
    })
}

/// The three load averages.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadAvg {
    /// Over the last minute.
    pub one: f64,
    /// Over the last five minutes.
    pub five: f64,
    /// Over the last fifteen minutes.
    pub fifteen: f64,
}

/// Parses `/proc/loadavg` (`0.52 0.58 0.59 1/123 4567`).
///
/// # Errors
/// When the first three fields are not numbers.
pub fn parse_loadavg(text: &str) -> Result<LoadAvg, ParseError> {
    let mut f = text.split_whitespace();
    let mut next = |what: &str| -> Result<f64, ParseError> {
        f.next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| bad(format!("loadavg: bad {what}")))
    };
    Ok(LoadAvg {
        one: next("1-minute value")?,
        five: next("5-minute value")?,
        fifteen: next("15-minute value")?,
    })
}

/// Parses `/proc/uptime` and returns the seconds since boot.
///
/// # Errors
/// When the first field is not a number.
pub fn parse_uptime(text: &str) -> Result<f64, ParseError> {
    text.split_whitespace()
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("uptime: bad value"))
}

/// What the processor has done since boot, in the units of `/proc/stat` (1/100 s per processor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTimes {
    /// Time spent working (everything but idle and waiting for disks).
    pub busy: u64,
    /// All the time counted.
    pub total: u64,
}

/// Reads the first line of `/proc/stat` (`cpu  user nice system idle iowait irq softirq steal ...`).
///
/// # Errors
/// If the line is missing or has fewer than the first four numbers.
pub fn parse_cpu_stat(text: &str) -> Result<CpuTimes, ParseError> {
    let line = text
        .lines()
        .find(|l| l.starts_with("cpu ") || l.starts_with("cpu	"))
        .ok_or_else(|| bad("no cpu line in /proc/stat"))?;
    let numbers: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .map(|n| {
            n.parse()
                .map_err(|_| bad("a counter of /proc/stat is not a number"))
        })
        .collect::<Result<_, _>>()?;
    if numbers.len() < 4 {
        return Err(bad("/proc/stat has too few counters"));
    }
    let total: u64 = numbers.iter().sum();
    let idle = numbers[3] + numbers.get(4).copied().unwrap_or(0);
    Ok(CpuTimes {
        busy: total.saturating_sub(idle),
        total,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // Shape of the /proc/meminfo of a 512 MB machine with a 1 GiB swap file.
    const MEMINFO: &str = "MemTotal:         511504 kB\nMemFree:          201112 kB\nMemAvailable:     419884 kB\nBuffers:           22176 kB\nCached:           198804 kB\nSwapTotal:       1048572 kB\nSwapFree:        1048308 kB\n";

    #[test]
    fn meminfo_of_the_reference_nas() {
        let m = parse_meminfo(MEMINFO).unwrap();
        assert_eq!(m.total_kib, 511_504);
        assert_eq!(m.available_kib, Some(419_884));
        assert_eq!(m.swap_total_kib, 1_048_572);
        assert_eq!(m.used_kib(), 511_504 - 419_884);
    }

    #[test]
    fn old_kernels_without_memavailable_still_work() {
        let m = parse_meminfo("MemTotal: 1000 kB\nMemFree: 400 kB\n").unwrap();
        assert_eq!(m.available_kib, None);
        assert_eq!(m.swap_total_kib, 0);
        assert_eq!(m.used_kib(), 600);
    }

    #[test]
    fn a_meminfo_without_the_basics_is_refused() {
        assert!(parse_meminfo("").is_err());
        assert!(parse_meminfo("MemTotal: lots kB\nMemFree: 1 kB\n").is_err());
        assert!(parse_meminfo("MemFree: 1 kB\n").is_err());
    }

    #[test]
    fn loadavg_and_uptime() {
        let l = parse_loadavg("1.02 0.80 0.33 2/101 1234\n").unwrap();
        assert!((l.one - 1.02).abs() < 1e-9 && (l.fifteen - 0.33).abs() < 1e-9);
        assert!(parse_loadavg("high").is_err());
        assert!((parse_uptime("125.62 98.31\n").unwrap() - 125.62).abs() < 1e-9);
        assert!(parse_uptime("").is_err());
    }

    #[test]
    fn the_cpu_line_of_proc_stat_gives_busy_and_total_time() {
        let t = parse_cpu_stat(
            "cpu  100 10 50 800 30 5 5 0 0 0
cpu0 1 2 3 4 5 6 7 8 9 10
intr 1
",
        )
        .unwrap();
        assert_eq!(t.total, 1000);
        assert_eq!(
            t.busy, 170,
            "everything but idle (800) and waiting for disks (30)"
        );
        assert!(
            parse_cpu_stat(
                "cpu0 1 2 3 4
"
            )
            .is_err(),
            "a single processor line is not the total"
        );
        assert!(
            parse_cpu_stat(
                "cpu  1 2 x 4
"
            )
            .is_err()
        );
        assert!(
            parse_cpu_stat(
                "cpu  1 2
"
            )
            .is_err()
        );
        assert!(parse_cpu_stat("").is_err());
    }
}
