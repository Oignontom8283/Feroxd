# What Feroxd never touches

Feroxd refuses to delete, replace or share the following, whatever the request and whoever makes it (web interface,
command line):

- the running system (the file system `/` is on, and what its directories hold: `/usr`, `/etc`, `/var`, `/boot`...);
- the Feroxd program itself, its [configuration file](configuration.md), its certificate files and its journal;
- the disks, partitions and RAID arrays that carry any of the above, and everything that is mounted or in use (a
  partition that belongs to a RAID array is in use even if it is not mounted by itself).

A folder of the same disk that is not part of the system (`/srv`, `/home`, `/mnt`...) is not protected: that is where
your data goes. On a NAS whose system lives in a directory of the data volume, the system directory is protected and
the rest of the volume is not.

If Feroxd cannot read the list of what is mounted, it protects everything until it can.

What Feroxd may change, it changes only when asked, after the name of what is erased was typed, and never what carries the system or Feroxd itself: see [storage.md](storage.md).

## Finding out why

```
feroxd check-path /srv/photos
feroxd disks
```

`check-path` says whether a place is accepted and, if not, why. `disks` marks the protected disks and gives the
reasons. The disks page of the web interface shows the same reasons when a disk or a partition is selected.

## Accounts

Feroxd only ever creates, changes or deletes the users and groups it created itself. They are recognised by their
numbers (60514 to 61183, above the numbers that `useradd` and `groupadd` give by themselves) and by their description (`Feroxd`), so the accounts of the system and the ones you created by hand are never touched.
