# Backups

A backup copies a folder of a volume into **snapshots**: every run makes a complete, dated copy
(`2026-12-25_030000`), and a file that did not change since the previous snapshot is a hard link to it, so it takes no
room. A snapshot is a plain folder: browse it and restore from it with the file explorer, a share, or any tool.

## Setting one up

**Backups** page, **Add** (or `feroxd backup add NAME SOURCE DEST`):

| | |
|---|---|
| Name | `a-z`, `0-9` and `-`. |
| Folder to copy | A folder inside `/srv/volumes`. |
| Snapshots go to | A folder inside `/srv/volumes`, empty or already the backups of this one, outside the folder to copy. |
| Every / at | Days between two backups, and the hour (UTC). The first one waits for its hour. |
| Snapshots kept | The oldest ones beyond this number are deleted after a successful run. |

Put the snapshots on another volume (another disk) to survive the loss of a disk.

## What is kept

Folders, files, links, owners, modes and dates. Sockets, pipes and devices are left out. A file is compared to the
previous snapshot by size, date, owner and mode.

If some files cannot be read the snapshot is kept, the run is marked failed and a message is sent if `notify_url` is set
(see [configuration.md](configuration.md)). **Run now** and `feroxd backup run NAME` start one at once; a run can be
stopped from the operations panel. Removing a backup does not delete its snapshots.

## Commands

```
feroxd backup list
feroxd backup add docs /srv/volumes/data/docs /srv/volumes/backup/docs --days 1 --hour 3 --keep 14
feroxd backup run docs
feroxd backup snapshots docs
feroxd backup remove docs
```

Permissions: `backups.view` and `backups.manage`. See [permissions.md](permissions.md).
