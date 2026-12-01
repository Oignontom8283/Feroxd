# SFTP

The users of the shares can reach their shares over SFTP: with FileZilla, WinSCP, Cyberduck, `sftp`, `rsync` over
SFTP clients, `sshfs`, or the file managers of Linux (`sftp://nas/`) and macOS (with a client).

OpenSSH does the work. Feroxd only writes its configuration and prepares what each user sees.

## Turning it on

1. Settings, Services: **SFTP (OpenSSH)** must be installed (the Debian package `openssh-server`, there on most
   machines). Feroxd installs it but never stops or removes it: the machine is reached through it.
2. Tick **SFTP** in the services of a share (Shares, Edit). As soon as one share is served by SFTP, the users of the
   shares can log in; when none is, nothing of Feroxd is left in the configuration of OpenSSH.

## What a user sees

- Only the shares served by SFTP that they may use, each as a folder at the root (`/Docs`, `/Photos`). A share they
  may only read is read only.
- Nothing else of the machine: no shell, no command, no port forwarding, no tunnel.
- What they make belongs to them and to the group of the shares, as with Samba. A file keeps the permissions the
  client asks for (most clients ask `rw-r--r--`); a folder can be written by the group.

Only the users created by Feroxd (Users page) are served. The other accounts of the machine keep their usual SSH
access, untouched.

## Logging in

- **With the password** of the user: the same as for the shares (Samba) and the interface. Users created before SFTP
  existed in Feroxd must be given a new password once (Users, Password).
- **With an SSH key**: My account, SSH keys (SFTP), or Users, right-click, SSH keys. Paste the public key
  (`ssh-ed25519 AAAA… name@computer`); its fingerprint is shown to compare with `ssh-keygen -lf key.pub`.
- Settings, SFTP: untick **Accounts may log in with their password** to accept keys only.

The first time a client connects, it shows the key of the NAS. Compare it with the fingerprints shown in Settings,
SFTP (`feroxd sftp status`).

## How it works

- `/etc/ssh/sshd_config.d/feroxd-sftp.conf`: a `Match Group feroxd-sftp` block. Every user created by Feroxd is in the
  group `feroxd-sftp`. When the main configuration does not read `sshd_config.d`, Feroxd adds one `Include` line at its
  top (a copy of the original is kept as `sshd_config.feroxd-backup`). OpenSSH checks the result before it is used;
  what it refuses is not kept.
- `/srv/feroxd-sftp/NAME`: the folder of each user, with the folder of each of their shares mounted in it (read only
  when they may only read). Feroxd makes these mounts again when it starts and when the shares or the users change.
- `/etc/feroxd/ssh-keys/NAME`: the public keys of each user (the format of `authorized_keys`).
- `AllowGroups` or `AllowUsers` in `/etc/ssh/sshd_config` keep the users out: Feroxd says so in Settings, SFTP. Add
  `feroxd-sftp` to the `AllowGroups` line.

## Commands

| Command | What it does |
|---|---|
| `feroxd sftp status` | Whether OpenSSH is there, how users log in, the fingerprints of the keys of the NAS. |
| `feroxd sftp set --passwords` / `--no-passwords` | Password or key, or key only. |
| `feroxd sftp keys NAME` | The keys of a user. With `--set`, replaces them by the lines read on the standard input (none: no key). |
| `feroxd share add NAME FOLDER --service sftp` | A share served by SFTP (repeat `--service` for SMB too). |
