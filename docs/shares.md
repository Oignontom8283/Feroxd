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
services = ["smb"]          # the services that serve it (smb for now)
guest = false               # true: no password needed (Samba)

[share.Photos.access]       # r = read only, rw = read and write
anna = "rw"
"@family" = "r"             # @ = a group
"*" = "r"                   # every account
```

- Who is not named has no access. A share that names nobody is not served at all.
- A person gets the most of what their name, their groups and `*` give.
- The names are the users of the shares ([users.md](users.md)), their groups, and the accounts of the machine that
  were given access to the shares.

The file can be written by hand. Run `feroxd reload` afterwards (or restart Feroxd). The running service reads it
again, checks it, and makes Samba serve exactly what it says. If the file is not acceptable, the service says why in the
journal and keeps what was in force. `feroxd reload` checks the file first and says what is wrong there and then.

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
| `--service NAME` | The services that serve it (`smb`). |
| `--guest`, `--no-guest` | No password needed, or a password needed. |
| `--confirm` | Accept to change a Samba newer than the tested versions. |

Names of shares have at most 80 characters: letters, digits, space, `-`, `_` and `.`. Names reserved by Samba
(`global`, `homes`, `printers`...) are refused.

`feroxd share remove` only stops sharing: the folder and its files are never touched.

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
