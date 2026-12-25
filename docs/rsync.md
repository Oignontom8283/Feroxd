# rsync

A share served by **rsync** can be reached with the rsync daemon protocol, on port 873: backup scripts, another NAS
(Synology, QNAP, TrueNAS...), and every tool that takes an `rsync://` address or an "rsync server".

```
rsync -a photos anna@nas::Photos/
```

**The rsync protocol is not encrypted**: the key never travels in clear, but the files and their names do. Use it on
your own network. Elsewhere, go through a VPN, or use [SFTP](sftp.md).

## Turning it on

1. **Settings**, services, **rsync (daemon)**: install it, or turn it on when it is already installed
   (`apt install rsync`, then `systemctl enable --now rsync`).
2. Tick **rsync** in the services of the share (`services = ["smb", "rsync"]` in `shares.toml`, or
   `feroxd share add Photos --volume data --service smb --service rsync`).
3. Make an **rsync key** for each account that uses it (below).

The name of the module is the name of the share, capitals included. `rsync nas::` lists them: the names and the
descriptions of the shares served by rsync are shown to every computer that may connect, without a key.

## The key of an account

rsync does not take the password of the account. Each account has a **key** of its own for it: **My account**,
**rsync key**, **Make a key**. The panel is there once a share the account may open is served by rsync. The key is shown
once. It works for rsync only, for every share served by rsync that the account may open.

An account has one key: making another replaces it, and the programs that used the old one must be given the new one.
Taking it back closes rsync to the account at the next connection. To close one computer without the others, give each
its own account. The key goes away with the account.

```
feroxd rsync key anna --make
feroxd rsync key anna --remove
```

In a script, give the key in a file that only its owner can read:

```
echo 'THE KEY' > ~/.nas-rsync && chmod 600 ~/.nas-rsync
rsync -a --password-file=$HOME/.nas-rsync photos anna@nas::Photos/
```

On another NAS, choose an "rsync server" or "rsync-compatible server" as the destination, port 873, without encryption:
the user is the account, the password is its key, and the module is the share.

## What an account may do

- The rights are those of the share: `r` reads, `rw` reads and writes, and who is not named has no access. A share
  open to visitors (`guest`) still needs a key here.
- What is written belongs to the account. In a folder that was prepared (`feroxd share prepare`), it also belongs to
  the group of the shares and the others who may write can change it, whatever permissions the sender asks for. In a
  folder that was not, the permissions of the folder itself decide.
- Owners and groups of the sender are not kept (`-a` works, without them).
- The recycle bin of the share is neither shown nor touched. **What rsync deletes or replaces does not go to the
  recycle bin.**
- Nothing outside the folder of the share can be reached. Symbolic links are kept and come back as they were when they
  are copied back with rsync, but do not work on the NAS itself in the meantime.

Copy into a folder of the share (`nas::Photos/laptop/`) rather than to its root when the source ends with `/`: rsync
would try to set the date and the permissions of the share's own folder, which belongs to the system, and end with
code 23 although the files were copied. `--omit-dir-times --no-perms` avoids it too.

## Who may connect

Only this machine and the private networks (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`,
`fc00::/7`, `fe80::/10`) may connect. A computer that uses a public IPv6 address on your network is refused: use the
IPv4 address of the NAS, or allow its network. To change the list: **Settings**, **rsync**, or

```
feroxd rsync set --network 192.168.1.0/24 --network 10.8.0.0/24
feroxd rsync set --local-networks          # back to the private networks
```

which writes in `shares.toml`:

```toml
[rsync]
networks = ["192.168.1.0/24", "10.8.0.0/24"]
```

`feroxd rsync status` shows the networks and the shares. At most 8 connections are served at once.

## The files

- `/etc/rsyncd.feroxd.conf`: the modules, written from `shares.toml`. Changes made there are lost.
- `/etc/rsyncd.conf`: one line that reads the file above, between the marks `# BEGIN feroxd` and `# END feroxd`. The
  rest is yours. Write your own modules above the marks; a share with the name of one of them is not served by rsync,
  and the journal says so.
- `/etc/feroxd/rsync.secrets`: the keys, readable by root only. The rsync daemon needs them in clear: include this file
  in a backup only if the backup is private.

A name with two spaces in a row, or a folder whose path has a `%` followed by a capital letter, cannot be served by
rsync.
The connections and the refusals are in the journal of the system: `journalctl -t rsyncd`.
