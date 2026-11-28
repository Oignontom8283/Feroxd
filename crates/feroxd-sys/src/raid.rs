//! Linux software RAID (`md`) arrays: their properties, their members, and what they are doing now (checking,
//! rebuilding...), read from `/sys/block/mdX/md`, which the kernel documents and keeps stable.

use crate::source::Source;
use serde::Serialize;

/// One disk (or partition) of an array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Member {
    /// Its name (`sda3`).
    pub device: String,
    /// Its place in the array, if it has one (a spare has none).
    pub slot: Option<i64>,
    /// What the kernel says: `in_sync`, `spare`, `faulty`, `writemostly`... (several are joined by commas).
    pub state: String,
    /// Read errors counted so far.
    pub errors: Option<u64>,
}

/// What the array is doing besides serving data.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Activity {
    /// `resync`, `recover`, `check`, `repair` or `reshape`.
    pub action: String,
    /// Sectors done.
    pub done_sectors: u64,
    /// Sectors to do.
    pub total_sectors: u64,
    /// Done, from 0 to 100.
    pub percent: f64,
    /// Speed in KiB per second, when the kernel says.
    pub speed_kib: Option<u64>,
    /// Seconds left at that speed.
    pub eta_seconds: Option<u64>,
}

/// An array.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Array {
    /// Its name (`md0`).
    pub name: String,
    /// `raid1`, `raid5`...
    pub level: Option<String>,
    /// `clean`, `active`, `readonly`, `inactive`...
    pub state: Option<String>,
    /// How many disks it is made of.
    pub raid_disks: Option<u32>,
    /// How many of them are missing or failed (0 = complete).
    pub degraded: Option<u32>,
    /// Usable size, in sectors of 512 bytes.
    pub size_sectors: Option<u64>,
    /// Chunk size in KiB (stripe arrays).
    pub chunk_kib: Option<u64>,
    /// The members.
    pub members: Vec<Member>,
    /// What it is doing now, if anything.
    pub activity: Option<Activity>,
}

fn text(src: &(impl Source + ?Sized), path: &str) -> Option<String> {
    let t = src.read(path).ok()?;
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

fn number<T: std::str::FromStr>(src: &(impl Source + ?Sized), path: &str) -> Option<T> {
    text(src, path)?.parse().ok()
}

/// `sync_completed` is `none` or `done / total` in sectors.
#[must_use]
pub fn parse_progress(text: &str) -> Option<(u64, u64)> {
    let (done, total) = text.trim().split_once('/')?;
    let (done, total) = (done.trim().parse().ok()?, total.trim().parse().ok()?);
    (total > 0).then_some((done, total))
}

fn activity(src: &(impl Source + ?Sized), base: &str) -> Option<Activity> {
    let action = text(src, &format!("{base}/sync_action"))?;
    if action == "idle" || action == "frozen" {
        return None;
    }
    let (done, total) = parse_progress(&text(src, &format!("{base}/sync_completed"))?)?;
    let speed_kib: Option<u64> = number(src, &format!("{base}/sync_speed")).filter(|s| *s > 0);
    #[allow(clippy::cast_precision_loss)]
    let percent = (done as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
    let eta_seconds = speed_kib.map(|s| total.saturating_sub(done) / (s * 2));
    Some(Activity {
        action,
        done_sectors: done,
        total_sectors: total,
        percent,
        speed_kib,
        eta_seconds,
    })
}

/// Reads one array, or `None` if `name` is not an md array.
pub fn read_array(src: &(impl Source + ?Sized), name: &str) -> Option<Array> {
    let base = format!("/sys/block/{name}/md");
    src.list(&base).ok()?;
    let mut members: Vec<Member> = src
        .list(&base)
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| {
            entry
                .strip_prefix("dev-")
                .map(|d| (entry.clone(), d.to_owned()))
        })
        .map(|(entry, device)| Member {
            slot: number::<i64>(src, &format!("{base}/{entry}/slot")),
            state: text(src, &format!("{base}/{entry}/state"))
                .unwrap_or_else(|| "unknown".to_owned()),
            errors: number(src, &format!("{base}/{entry}/errors")),
            device,
        })
        .collect();
    members.sort_by(|a, b| {
        (a.slot.unwrap_or(i64::MAX), &a.device).cmp(&(b.slot.unwrap_or(i64::MAX), &b.device))
    });
    Some(Array {
        name: name.to_owned(),
        level: text(src, &format!("{base}/level")),
        state: text(src, &format!("{base}/array_state")),
        raid_disks: number(src, &format!("{base}/raid_disks")),
        degraded: number(src, &format!("{base}/degraded")),
        size_sectors: number(src, &format!("/sys/block/{name}/size")),
        chunk_kib: number::<u64>(src, &format!("{base}/chunk_size")).map(|b| b / 1024),
        members,
        activity: activity(src, &base),
    })
}

/// Every md array of the machine.
pub fn read_arrays(src: &(impl Source + ?Sized)) -> Vec<Array> {
    let mut arrays: Vec<Array> = src
        .list("/sys/block")
        .unwrap_or_default()
        .iter()
        .filter(|n| n.starts_with("md") && n[2..].chars().all(|c| c.is_ascii_digit()))
        .filter_map(|n| read_array(src, n))
        .collect();
    arrays.sort_by(|a, b| a.name.cmp(&b.name));
    arrays
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::source::FakeFs;

    fn healthy() -> FakeFs {
        FakeFs::new()
            .with("/sys/block/md0/size", "33554432\n")
            .with("/sys/block/md0/md/level", "raid1\n")
            .with("/sys/block/md0/md/array_state", "clean\n")
            .with("/sys/block/md0/md/raid_disks", "2\n")
            .with("/sys/block/md0/md/degraded", "0\n")
            .with("/sys/block/md0/md/sync_action", "idle\n")
            .with("/sys/block/md0/md/sync_completed", "none\n")
            .with("/sys/block/md0/md/dev-sdb3/slot", "1\n")
            .with("/sys/block/md0/md/dev-sdb3/state", "in_sync\n")
            .with("/sys/block/md0/md/dev-sdb3/errors", "0\n")
            .with("/sys/block/md0/md/dev-sda3/slot", "0\n")
            .with("/sys/block/md0/md/dev-sda3/state", "in_sync\n")
            .with("/sys/block/md0/md/dev-sda3/errors", "2\n")
            .with("/sys/block/sda/size", "976773168\n")
    }

    #[test]
    fn a_healthy_array_is_described_with_its_members_in_slot_order() {
        let arrays = read_arrays(&healthy());
        assert_eq!(arrays.len(), 1, "sda is not an array");
        let a = &arrays[0];
        assert_eq!(
            (a.name.as_str(), a.level.as_deref(), a.state.as_deref()),
            ("md0", Some("raid1"), Some("clean"))
        );
        assert_eq!(
            (a.raid_disks, a.degraded, a.size_sectors),
            (Some(2), Some(0), Some(33_554_432))
        );
        assert_eq!(
            a.members
                .iter()
                .map(|m| m.device.as_str())
                .collect::<Vec<_>>(),
            vec!["sda3", "sdb3"]
        );
        assert_eq!((a.members[0].slot, a.members[0].errors), (Some(0), Some(2)));
        assert!(a.activity.is_none(), "idle is not an activity");
    }

    #[test]
    fn a_rebuild_shows_its_progress_speed_and_time_left() {
        let fs = healthy()
            .with("/sys/block/md0/md/degraded", "1\n")
            .with("/sys/block/md0/md/sync_action", "recover\n")
            .with("/sys/block/md0/md/sync_completed", "8388608 / 33554432\n")
            .with("/sys/block/md0/md/sync_speed", "50000\n");
        let a = read_array(&fs, "md0").unwrap();
        let act = a.activity.unwrap();
        assert_eq!(act.action, "recover");
        assert!((act.percent - 25.0).abs() < 1e-9);
        assert_eq!(act.speed_kib, Some(50_000));
        // 25165824 sectors left at 100000 sectors per second
        assert_eq!(act.eta_seconds, Some(251));
        assert_eq!(a.degraded, Some(1));
    }

    #[test]
    fn without_a_speed_there_is_no_time_left_and_nonsense_is_not_an_activity() {
        let fs = healthy()
            .with("/sys/block/md0/md/sync_action", "check\n")
            .with("/sys/block/md0/md/sync_completed", "100 / 400\n");
        let act = read_array(&fs, "md0").unwrap().activity.unwrap();
        assert_eq!((act.speed_kib, act.eta_seconds), (None, None));
        for bad in ["none", "", "10 / 0", "x / y", "10"] {
            assert_eq!(parse_progress(bad), None, "{bad:?}");
        }
        let fs = healthy()
            .with("/sys/block/md0/md/sync_action", "resync\n")
            .with("/sys/block/md0/md/sync_completed", "none\n");
        assert!(read_array(&fs, "md0").unwrap().activity.is_none());
    }

    #[test]
    fn a_failed_member_and_a_spare_are_told_apart() {
        let fs = healthy()
            .with("/sys/block/md0/md/dev-sdb3/state", "faulty\n")
            .with("/sys/block/md0/md/dev-sdc1/state", "spare\n");
        let a = read_array(&fs, "md0").unwrap();
        let state = |d: &str| {
            a.members
                .iter()
                .find(|m| m.device == d)
                .unwrap()
                .state
                .clone()
        };
        assert_eq!(
            (state("sdb3").as_str(), state("sdc1").as_str()),
            ("faulty", "spare")
        );
        assert_eq!(
            a.members.last().unwrap().slot,
            None,
            "a spare has no slot and comes last"
        );
    }

    #[test]
    fn a_machine_without_raid_has_no_array() {
        assert!(read_arrays(&FakeFs::new().with("/sys/block/sda/size", "1\n")).is_empty());
        assert!(read_array(&FakeFs::new(), "md0").is_none());
    }
}
