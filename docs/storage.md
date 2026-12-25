# Disks, RAID arrays and volumes

Feroxd can partition and format disks, build RAID arrays and create volumes. All of it destroys what is on the disks
it is given, so it is guarded in several ways:

- Only what carries the system or Feroxd is protected: the partition or array the running system lives on, the one that
  holds the Feroxd program, its configuration, its state or its journal, a partition that is part of a RAID array
  (stop or undo the array first), swap space in use, and a member of a RAID array, an LVM or an encrypted volume of
  another system that this one does not use (it may be what another system needs to start). `feroxd disks` shows them
  as `PROTECTED`, with the reasons. A file system or swap space that nothing uses is not protected: the interface tells
  what it holds before it is erased. Everything
  else can be changed, **including what is mounted**: it is unmounted first (a volume of Feroxd is removed from the
  list; a mount you wrote in `/etc/fstab` yourself is only unmounted and its line stays). This is checked again by the
  server, whatever the interface or the command line says.
- You must **type the name** of what is erased (`--confirm sdc` on the command line, a text box in the interface).
- The tools that do the work (`sfdisk`, `mdadm`, `mkfs.ext4`, `blkid`) must be installed, and in a version Feroxd has
  been tested with. Otherwise it refuses and says which one is missing.
- Every step is a task, and is written in the journal with the commands that ran.

Install the tools with `apt install fdisk mdadm e2fsprogs` (Debian).

## Partitions and file systems

```
feroxd disk partition sdc --part 200 --part rest --confirm sdc
feroxd disk format sdc2 --label photos --confirm sdc2
```

`disk partition` wipes the disk and gives it a new GPT partition table. Each `--part` is a size in MiB, or `rest`
for what is left (only the last one). Without `--part` the disk gets one partition. `disk format` makes an ext4 file
system on a disk or a partition; the label is optional (16 letters, digits, `-` and `_`).

## Using the room that is left on a disk

A disk often has unallocated space after its partitions, even a disk that carries the system. `feroxd disks` shows it
(`unallocated, starts at sector ...`).

```
feroxd disk add-partition vda --size 512            # 512 MiB in the first room that is big enough
feroxd disk add-partition vda --size rest --at 4196352
feroxd disk delete-partition vda2 --confirm vda2
```

Adding a partition **touches nothing that exists**: the system partition stays as it is. Feroxd copies the partition
table to `partition-backups` in its state directory first (the command to restore it is written in the task), checks
afterwards that every other partition is exactly the same, and reports it if not. A partition can only be deleted when
nothing uses it. Only disks that already have a partition table of ordinary partitions are handled this way; a blank
disk is prepared as a whole with `disk partition`.

## RAID arrays

```
feroxd raid create md1 --level 1 sdc1 sdd1 --confirm md1
feroxd raid add md1 sde1 --confirm sde1
feroxd raid stop md1
```

An array that is made is written in `/etc/mdadm/mdadm.conf`, so that it is assembled again at every start (Debian
assembles nothing that is not listed there), and taken out of it by `raid dissolve`. Levels 0, 1, 5, 6 and 10. `raid add` adds a disk as a spare, or as the replacement of a failed disk (the array
rebuilds by itself). `raid stop` stops an array that nothing uses; the disks and their data stay as they are. The
array that carries the system cannot be stopped. `raid dissolve md1 --confirm md1` goes further: it stops the array and
erases the RAID signature of its members, which are free again (what the array held is lost).

The disks page shows every property of an array (level, state, size, chunk, members and which ones failed), and,
while it checks, rebuilds or resyncs, the action with its percentage, speed and remaining time, refreshed every few
seconds. The home page has a widget for it.

## Volumes

A volume is a file system that Feroxd mounts in `/srv/volumes/NAME`, now and at every start. This is the simple way to
get a place for your shares on a new disk or array.

```
feroxd volume create data md1 --confirm md1
feroxd volume list
feroxd volume remove data
```

`volume create` formats the disk, partition or array (ext4), writes a line marked `# feroxd:volume NAME` in
`/etc/fstab` (by UUID, with `nofail` so a missing disk never stops the machine from starting) and mounts it.
`volume remove` unmounts it and deletes that line only: the data stays on the disk. A volume that is in use cannot be
removed, and an array that holds a volume cannot be stopped.

## Unmounting a volume

To resize a partition that holds a volume, it must be unmounted first. Unmounting keeps everything: the volume stays
in the list, its files stay on the disk, and it is mounted again at the next start.

```
feroxd volume unmount data
feroxd volume mount data
```

In the web interface, right-click the partition or the array: **Unmount**, then **Mount the volume** once it is
unmounted. When something uses it, the entry is red and greyed; clicking it opens a window that tells what:

- the **shares** whose folder is in it (disable them from the Shares page, or with the button of the window);
- the **programs** that hold one of its files open (name, process number, account);
- a volume that no share of Feroxd uses but is mounted anyway: another service of the machine may use it. The window
  ends with the commands to find out (`findmnt`, `fuser -vm`, `lsof`, `systemctl status`).

A disabled share does not keep a volume busy (see [shares.md](shares.md)). What carries the system cannot be
unmounted.

To bring back a volume that was removed, or to use a disk that already holds an ext4 file system, add `--keep`: its
file system is mounted as it is, with its files, and nothing is formatted (the interface ticks **Keep its files**).

```
feroxd volume create data md1p1 --keep --confirm md1p1
```

## Arrays are disks too

A RAID array can carry partitions like a disk: `feroxd disk partition md1 --part 200 --part rest --confirm md1` gives it a
partition table (what was on it, a mounted file system included, is erased), and `disk add-partition`, `disk
delete-partition` and `volume create md1p1 ...` work on its partitions. The Disks page draws such an array as a disk of
its own, with its room.

## From the web interface

On the Disks page, a right click on unallocated room offers **New Feroxd volume** (a partition in that room, ext4, mounted
in `/srv/volumes/NAME`), **New simple volume** (a partition and ext4, not mounted) and **Create a RAID**. The RAID
assistant can make a partition of the same size in the room left on several disks (the system disks included), join them
in an array and put a volume on it, one step after the other, each step a task. Nothing that exists is touched. A
partition, a volume or an array that is in use shows why it cannot be changed.

## What it uses

`mdadm` for the RAID arrays, `sfdisk` for the partition tables (GPT or MBR), `partx` to tell the kernel about one
partition, and `mkfs.ext4` and `blkid` for the file systems. There is no LVM: everything can be read back in `/proc` and
`/sys`.

## Disk health (SMART)

Select a whole disk and press **SMART** (or `feroxd smart sda`). It shows the verdict of the disk itself, its
temperature and age, the attributes, the self-test log, and what deserves attention: a disk that says it is failing,
reallocated, pending or uncorrectable sectors, a temperature of 55 °C or more, a failed self-test. The **Short test** and
**Long test** buttons (or `feroxd smart sda --test short|long`) start a self-test that the disk runs by itself; read the
result later on the same window. It needs the `smartmontools` package (`smartctl`).

Every six hours Feroxd reads every disk and, when one has warnings it did not report yet, writes it in the journal and
sends a message to `notify_url` (see [configuration.md](configuration.md)). A problem is told once, and again if it changes.

## Permissions

`disks.manage` (partition, format and start a SMART self-test), `raid.manage` and `volumes.manage`. Each one includes seeing the disks.
See [permissions.md](permissions.md).

## Resizing

Right-click a partition or a RAID array, **Resize…** (or `feroxd disk resize NAME --size MIB`):

- **Grow**: into the unallocated room right after it, even when it is protected (the system, a volume in use):
  nothing is erased, and an ext4 file system grows with it while it stays mounted. An array grows its members
  together, by the room the smallest of them has right after it.
- **Shrink**: only a partition that nothing uses (not mounted, not protected). Its ext4 file system is checked and
  shrunk first, never below what its files take, then the partition.
- An ext4 in use cannot shrink (the file system itself refuses), so the partition or the array of the running system
  only grows. Other file systems than ext4 are not resized here.
- A member of an array is resized through its array.

