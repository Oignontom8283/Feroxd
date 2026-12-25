# Scheduled tasks

Actions of Feroxd that run by themselves, at an interval or at a time: **Scheduled tasks** page, or `feroxd schedule`.
Only the actions below exist: a task never runs a command of its own.

| Action | What it does | Permission it needs |
|---|---|---|
| `smart-test` | Starts a short or long SMART self-test of a disk, or of all the disks that have SMART. The disk runs it by itself; the result is on the Disks page. | `disks.manage` |
| `smart-check` | Reads the health of the disks and tells the problems that are new. Feroxd also does it by itself every six hours. | `disks.manage` |
| `backup` | Runs a [backup](backups.md), whatever its own schedule (it can be turned off there). | `backups.manage` |
| `scrub-raid` | Reads a whole RAID array and compares its copies or its parity. | `raid.manage` |
| `empty-recycle` | Deletes what is in the recycle bins of the shares for longer than the days chosen. | `shares.manage` |
| `cleanup-links` | Removes the [links](share-links.md) whose date passed more than the days chosen ago, and those older than that with no download left. A link that was turned off stays. | `links.manage` |
| `update` | [Updates the packages](updates.md), even when the automatic updates are off. | `updates.manage` |
| `notify-test` | Sends a test message to the [notifications](configuration.md#notifications). | `settings.manage` |

## When

| Repeat | Command line | |
|---|---|---|
| Every N minutes | `--every 30m` | 5 to 1440. |
| Every N hours | `--every 6h` | 1 to 720. |
| Every N days | `--every 2d --at 03:30` | 1 to 365, at a time of the day (UTC). |
| Days of the week | `--every mon,thu --at 03:30` | `mon`, `tue`, `wed`, `thu`, `fri`, `sat`, `sun`, at a time of the day (UTC). |

A new or changed task waits for its next time. If the machine was off at that time, the task runs once when Feroxd is
back. A task that is still running is not started a second time. **Run now** does not move the schedule.

## How it went

The page shows the last run of each task and its next one; a run is also in the tasks panel and in the logs, and can be
stopped from there when that is harmless (a backup, a RAID check). When a task fails, the event `task-failed` is sent
(`backup-failed` for a backup, `update-failed` for an update): see [notifications](configuration.md#notifications).

## Checking a RAID array

Only a complete array that is at rest is checked, and only the levels with copies or parity (1, 4, 5, 6 and 10). The
check corrects nothing. It takes hours and slows the disks down; stopping the task stops it. The array keeps serving its
files meanwhile.

At the end the sectors that differ are counted. On RAID 4, 5 and 6 any difference makes the task fail. On RAID 1 and 10
the number is only shown: a file that was changing while it was written can leave a harmless one.

## Commands

```
feroxd schedule list
feroxd schedule add selftest smart-test --target all --test long --every sun --at 02:00
feroxd schedule add scrub scrub-raid --target md0 --every 30d --at 01:00
feroxd schedule add docs-noon backup --target docs --every 1d --at 12:00
feroxd schedule add bins empty-recycle --older-than 30 --every 1d --at 04:00
feroxd schedule disable scrub
feroxd schedule enable scrub
feroxd schedule run selftest
feroxd schedule remove selftest
```

`add` with the name of a task that exists replaces it. `run` waits for the end of the task.

Permissions: `schedule.view` to see the tasks, `schedule.manage` to change and run them, with the permission of the
action. See [permissions.md](permissions.md).
