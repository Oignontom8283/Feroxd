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

## Previous versions

In the **Files** page, a file or a folder that a backup copies has **Previous versions…** in its right-click menu and in
the **⋯** menu of the command bar (with nothing selected: the versions of the folder that is open). The window lists the
snapshots, newest first, with the size and the date the file had in each; it says when a version is identical to the
current file, and when the snapshot does not have it.

- **Open** shows what a folder held, or a file the browser can show (image, text, PDF, sound, video). What is shown
  there can only be read. A file deleted since is found this way, from a folder that held it.
- **Show in the explorer** goes to the snapshot itself. It is there when the snapshots are in a share you may read but
  not write.
- **Download** saves the version; a folder comes as a `.tar`.
- **Restore…** puts it back, in a share you may write:
  - **Replace the current one**: the file that was there goes to the recycle bin of the share, when it has one. A folder
    is merged into the current one: files that changed are replaced, files that are missing come back, and files the
    snapshot does not have stay.
  - **Restore beside it**: under a name such as `report (restored 2026-12-25 03.00).pdf`. The hour is the one in the name
    of the snapshot (UTC).

What is restored keeps its date and belongs to you, as a file you copy. Symbolic links are not restored. Seeing and
restoring versions needs no permission about the backups: only the right to read the share, and to write it to restore.
The visitors of a [link](share-links.md) see no versions.

## Commands

```
feroxd backup list
feroxd backup add docs /srv/volumes/data/docs /srv/volumes/backup/docs --days 1 --hour 3 --keep 14
feroxd backup run docs
feroxd backup snapshots docs
feroxd backup remove docs
feroxd versions Docs invoices/january.pdf
feroxd restore-version Docs invoices/january.pdf docs@2026-12-25_030000 --beside
```

`feroxd versions SHARE PATH` lists the versions of a path of a share, and `feroxd restore-version SHARE PATH VERSION`
puts one back in the place of the current one, or beside it with `--beside`.

Permissions: `backups.view` and `backups.manage`. See [permissions.md](permissions.md).
