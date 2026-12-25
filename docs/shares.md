# Shares

A share is a folder that other machines can open over the network. Feroxd keeps the shares in one file,
`shares.toml`, beside its [configuration file](configuration.md) (`/etc/feroxd/shares.toml`). It says which folder is
shared, by which services, and who may read or write it. Feroxd writes the configuration of each service from it:
for Samba, the file `/etc/samba/feroxd.conf`, which `smb.conf` includes.

## The file

```toml
[share.Photos]
path = "/srv/volumes/data/photos"
description = "Photos of the family"
services = ["smb"]          # the services that serve it: smb, sftp, webdav, ftp, nfs, dlna, rsync, s3 (sftp.md, webdav.md, ftp.md, nfs.md, dlna.md, rsync.md, s3.md)
guest = false               # true: no password needed (Samba)
smb_encrypt = true          # SMB traffic encrypted (the default)
webdav_port = 8443          # WebDAV: this share alone on its own port (webdav.md)
recycle = true              # what is deleted goes to the recycle bin (the default)
time_machine = false        # true: Macs may back up into it with Time Machine (SMB)

[share.Photos.access]       # r = read only, rw = read and write
anna = "rw"
"@family" = "r"             # @ = a group
"*" = "r"                   # every account

[smb]                       # Samba as a whole
signing = true              # every exchange signed (the default)

[rsync]                     # the rsync daemon as a whole (rsync.md)
networks = ["192.168.1.0/24"]   # who may connect (the private networks by default)
```

- Who is not named has no access. A share that names nobody is not served at all.
- A person gets the most of what their name, their groups and `*` give.
- The names are the users of the shares ([users.md](users.md)), their groups, and the accounts of the machine that
  were given access to the shares.

The file can be written by hand. Run `feroxd reload` afterwards (or restart Feroxd). The running service reads it
again, checks it, and makes Samba serve exactly what it says. If the file is not acceptable, the service says why in the
journal and keeps what was in force. `feroxd reload` checks the file first and says what is wrong there and then.

## Security of SMB

- **SMB 3 at least**, always: Windows 8 and later, macOS, Linux and current Android applications. Windows 7 and older,
  and many scanners, printers and media players that only speak SMB 1 or 2, are refused.
- **Encrypted SMB** (a share, `smb_encrypt`, ticked by default): what goes through the network cannot be read by
  someone who listens to it. Clients encrypt by themselves, nothing to set on them.
- **Signing** (Settings, Samba: Samba as a whole, `[smb] signing`, on by default): every exchange is signed, so that
  nobody on the way can change it. Encryption signs too.
- A share open to **visitors without a password** (`guest`) lets anyone on the network read it, with no account; the list of names then only gives rights (visitors write only where *All accounts* may). It cannot be encrypted, and the signing is not mandatory while
  one is served: a visitor has no password to make a key from.
- Both cost processor time. Measured on a QNAP TS-219P+ (ARMv5 at 1.2 GHz, no AES instructions), reading a file:

| | Speed |
|---|---|
| Nothing | 39 MB/s |
| Signed | 22 MB/s |
| Encrypted | 10 MB/s |

  A recent processor (with AES instructions) loses little. Windows 11 24H2 signs by itself in any case.

## The recycle bin

What is deleted from a share goes to its recycle bin, whether it is deleted from Windows, macOS or Linux over the
network (Samba) or from the [file explorer](files.md) of the interface. Each account has its own bin, the folder
`.recycle/NAME` at the root of the share, where things keep the folders they were in. Deleting a second thing of the
same name keeps both (`Copy #1 of …`). Temporary files of Office and LibreOffice (`~$…`, `.~lock.…#`) and `*.tmp`
files are not kept.

- The explorer shows your bin with the **Recycle bin** button of a share: put things back where they were, delete them
  for good, or empty the bin. Shift+Delete deletes for good without the bin.
- Over the network the bin is a hidden folder, `.recycle`, at the root of the share: Windows does not show it as its
  own Recycle Bin. Show hidden items to reach it.
- What has been in a bin for longer than `recycle_days` (7 by default, see [configuration.md](configuration.md)) is
  deleted for good, once an hour. `0` keeps everything until the bin is emptied.
- What is in a bin still takes room on the disk.
- `recycle = false` in a share deletes at once, without a bin.

The bin of Samba is the module `vfs_recycle`, in the Debian package `samba-vfs-modules`, which Feroxd installs with
Samba (Settings, Services). Without it, Feroxd says so and the shares are served without a bin.

When `shares.toml` does not exist yet, Feroxd writes it once from the shares it had created before (in
`/etc/samba/feroxd.conf`).

## Supported Samba versions

Feroxd checks the version of Samba (`smbd --version`) before it changes anything.

| Version | What Feroxd does |
|---|---|
| 4.17 to 4.22 | Everything. |
| A newer 4.x | Changes need `--confirm` (or `"confirm": true` in the API). |
| Older than 4.17, or another major (3.x, 5.x...) | Refuses to change Samba and says why. |
| Not installed, or version unreadable | The shares are kept in `shares.toml` and served once Samba is there. |

`feroxd samba status` shows the version found and the decision.

## Getting Samba ready (once)

```
feroxd samba enable
```

This adds a single line, `include = /etc/samba/feroxd.conf`, at the end of the `[global]` section of
`/etc/samba/smb.conf`. A copy of your original file is saved beside it as `smb.conf.feroxd-backup` (it is never
overwritten). Samba must accept the result, otherwise the original is put back. To undo it, delete that line.

Shares written in `smb.conf` by hand are shown (as "written in smb.conf") and left alone. A share of Feroxd cannot take
the name of one of them.

## Commands

```
feroxd share list
feroxd share add Photos /srv/volumes/data/photos --description "Family" --allow anna=rw --allow @family=r
feroxd share add Photos --volume data --allow anna=rw        # the folder is /srv/volumes/data/Photos, made for you
feroxd share set Photos --allow '*=r' --deny @family
feroxd share prepare Photos
feroxd share remove Photos
feroxd reload
```

| Option | Meaning |
|---|---|
| `--allow WHO=r` or `WHO=rw` | Give a right to a user, a `@group` or `*` (every account). Repeat it for several. |
| `--deny WHO` | `share set`: take every right of someone away. |
| `--nobody` | `share set`: take every right away (the share is no longer served). |
| `--description TEXT` | A description (empty to remove it). |
| `--path FOLDER` | `share set`: share another folder. |
| `--service NAME` | The services that serve it (`smb`, `sftp`, `webdav`, `ftp`, `nfs`, `dlna`, `rsync`, `s3`). |
| `--webdav-port PORT` | WebDAV on a port of its own for this share (`set`: `--no-webdav-port` to take it away). |
| `--guest`, `--no-guest` | No password needed, or a password needed. |
| `--smb-encrypt`, `--no-smb-encrypt` | SMB traffic encrypted (the default), or not. `share add` has `--no-smb-encrypt`. |
| `--confirm` | Accept to change a Samba newer than the tested versions. |

Names of shares have at most 80 characters: letters, digits, space, `-`, `_` and `.`. Names reserved by Samba
(`global`, `homes`, `printers`...) are refused.

`feroxd share remove` only stops sharing: the folder and its files are never touched.

`feroxd samba set --signing` or `--no-signing` changes the signing of Samba as a whole.

## A share in a volume

A volume can hold as many shares as you want: you do not need a partition for each. In the web interface, **Add**
asks for the **name**, the **volume** and the **folder**, `/srv/volumes/VOLUME/FOLDER/`; the folder takes the name of
the share unless you type another. Choose **Manual** in the volume list to type any folder yourself. On the command
line, `--volume VOLUME` (and `--folder FOLDER`) does the same instead of the folder argument. The folder is made if it
is not there, and left as it is if it is.

The name of a share and the name of its folder can be changed one without the other. Changing the **folder** of a
share in **Edit** renames it on the disk, with its files; it follows the name of the share when the two were the same.

```
feroxd share set Photos --rename Pictures              # what clients see
feroxd share set Pictures --folder Pictures            # the folder on the disk
```

Computers that mount the share over NFS use the path of the folder: after renaming it, change it on them too.

## The size of a share

A share can have a **maximum size**: the most its folder may hold, whatever the room left in the volume.

```
feroxd share add Photos --volume data --quota 100G
feroxd share set Photos --quota 200G        # or --no-quota
```

In the interface it is the **Maximum size** field (empty: no limit), and the grid shows what is used against the limit.
Writing more is refused with "disk full" for the account that writes (Samba, SFTP, WebDAV), and the explorer too. In
`shares.toml`: `quota = "100G"` (K, M, G, T; a plain number is bytes).

It is a project quota of the file system (ext4), which costs nothing while nobody writes and survives a restart. The
volume must have it: the volumes Feroxd makes do, and a volume mounted with **Keep its files** gets it when its file
system allows it. The command that says whether a volume has it is `findmnt -no OPTIONS /srv/volumes/NAME` (`prjquota`).
To give it to a volume made some other way: unmount it, `tune2fs -O project,quota -Q prjquota DEVICE`, add `prjquota`
to its options in `/etc/fstab`, and mount it. `root` is never limited by a quota, as everywhere on Linux. A folder
moved from another share keeps its old number until the size of its new share is set.

## Time Machine

A share served by SMB can receive the backups of Macs (Time Machine):

```
feroxd share add Backups --volume data --quota 1T --allow anna=rw --time-machine
feroxd share set Backups --time-machine           # or --no-time-machine
```

In the interface it is the **Time Machine** box of the SMB part. The Macs of the network then offer the share in
**System Settings > General > Time Machine** (the NAS announces it, see [discovery.md](discovery.md)); otherwise, connect
to `smb://NAME.local/Backups` in the Finder first, then choose it.

- The **maximum size** of the share is also the most Time Machine may use: it deletes its oldest backups to stay under
  it. Without one, it fills the volume.
- Several Macs can share one share: each has its own backup inside. Give each person their own share to keep their
  backups apart.
- A Time Machine share has no recycle bin through SMB: Time Machine deletes old parts of its backups all the time.
- The Apple extensions of Samba (`vfs_fruit`, package `samba-vfs-modules`) are then loaded on every SMB share, as macOS
  expects; Windows and Linux are not affected.

## Disabling a share

A share is **enabled** by default. A disabled share stays in `shares.toml` with all its settings, but nothing serves it:
Samba, SFTP, WebDAV (a port of its own included), FTP and the file explorer close it, and nothing of Feroxd opens its
folder any more, so the volume it lives on can be unmounted (see [storage.md](storage.md)). Enable it again and it is
served as before.

```
feroxd share set Photos --disable
feroxd share set Photos --enable
```

In the interface, **Disable** / **Enable** is in the toolbar and in the right-click menu of the share. In the file,
`enabled = false`.

## Preparing the folder

Samba checks the rights of `shares.toml`, and Linux checks the rights of the files. If the folder belongs to root,
nobody can write in it, whatever the share says. `feroxd share prepare NAME` (or **Prepare the folder** in the
interface, ticked by default when a share is created) fixes that once:

- the folder and everything in it are given to the group `feroxd` (made as a system group if needed: no account is
  changed), which may read and write;
- what is created in it keeps that group;
- Samba works in it as that group.

The owners of the files do not change. Who may read or write is still what `shares.toml` says. The Shares page shows
which folders are prepared.

## What is checked

- The folder must exist, and Feroxd must accept it: the running system, Feroxd itself and the volumes that carry them
  cannot be shared. `feroxd check-path FOLDER` tells why a folder is refused. A share whose folder is refused is left
  out and said in the journal.
- Samba's file is written, checked by Samba (`testparm`), then Samba is told to reload it (`smbcontrol
  reload-config`). If Samba refuses it, the previous file is put back and nothing changes.
- If the change is saved but Samba could not be told (it is not running), Feroxd says so: restart Samba.
- Everything is recorded in the journal.

The same operations are in the API: `GET /api/samba`, `POST /api/shares`, `PUT /api/shares/NAME`,
`DELETE /api/shares/NAME` and `POST /api/shares/NAME/prepare`.
