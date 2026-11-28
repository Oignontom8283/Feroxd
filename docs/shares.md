# Shares (Samba)

Feroxd does not keep a list of shares of its own. It reads what Samba serves and creates the shares you ask for in
Samba's own configuration, so Samba stays the one source of truth: shares you wrote in `smb.conf` by hand are shown
too.

## Supported Samba versions

Feroxd checks the version of Samba (`smbd --version`) before it reads or changes anything.

| Version | What Feroxd does |
|---|---|
| 4.17 to 4.22 | Everything. |
| A newer 4.x | Shows the shares. Changes need `--confirm` (or `"confirm": true` in the API). |
| Older than 4.17, or another major (3.x, 5.x...) | Refuses everything and says why. |
| Not installed, or version unreadable | Refuses everything and says why. |

`feroxd samba status` shows the version found and the decision.

## Getting ready (once)

```
feroxd samba enable
```

Feroxd keeps the shares it creates in one file, `/etc/samba/feroxd.conf`. This command adds a single line,
`include = /etc/samba/feroxd.conf`, at the end of the `[global]` section of `/etc/samba/smb.conf`. A copy of your
original file is saved beside it as `smb.conf.feroxd-backup` (it is never overwritten). Samba must accept the result,
otherwise the original is put back. To undo it, delete that line.

## Commands

```
feroxd share list
feroxd share add Photos /srv/photos --comment "Family photos" --user maman --user @family
feroxd share add Public /srv/public --guest --read-only
feroxd share remove Photos
```

| Option of `share add` | Meaning |
|---|---|
| `--comment TEXT` | A description. |
| `--read-only` | Clients cannot write. |
| `--guest` | Clients need no password. |
| `--user NAME` | Who may use the share: a user, or `@group`. Repeat it for several. See [users.md](users.md). |
| `--everyone` | Every user who has a password for the shares may use it. |
| `--confirm` | Accept to change a Samba newer than the tested versions. |

Names of shares have at most 80 characters: letters, digits, space, `-`, `_` and `.`. Names reserved by Samba
(`global`, `homes`, `printers`...) are refused.

A share created without `--user` and without `--everyone` is open to **nobody**: it is not served until you choose.

`feroxd share set NAME` changes who can use a share (`--user`, `--everyone` or `--nobody`), its description (`--comment`), `--read-only` or `--read-write`, `--guest` or `--no-guest`.

`feroxd share remove` only stops sharing: the directory and its files are never touched. It only removes shares that
Feroxd created; the ones written in `smb.conf` are left alone.

## What is checked

- The directory must exist, and Feroxd must accept it: the running system, Feroxd itself and the volumes that carry
  them cannot be shared. `feroxd check-path DIRECTORY` tells why a directory is refused.
- Every change is first written, then checked by Samba (`testparm`) and only then applied (`smbcontrol reload-config`).
  If Samba refuses it, nothing changes.
- If the change is saved but Samba could not be told to reload it (it is not running), Feroxd says so: restart Samba.
- Everything is recorded in the journal.

The same operations are available in the web interface API: `GET /api/samba`, `POST /api/shares` and
`DELETE /api/shares/NAME`.
