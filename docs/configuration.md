# Configuration

Feroxd is configured with one small text file in the TOML format: `/etc/feroxd/config.toml`. Use another file with
`feroxd --config FILE ...`.

If the file does not exist when `feroxd run` starts, Feroxd creates it with a random administrator password (the
file can only be read by `root`). Open it to see the password:

```
cat /etc/feroxd/config.toml
```

Three files sit in the same folder, all in TOML and all meant to be readable and editable by hand:

- `config.toml`: the settings of Feroxd (this page);
- `users.toml`: the users of the interface and their permissions ([permissions.md](permissions.md));
- `shares.toml`: the shares, their services and who may read or write them ([shares.md](shares.md)).

The disks are the ones of the system: Feroxd shows and changes them where they already are.

Feroxd reads these files when it starts and keeps them in memory. After editing one, run `feroxd reload` (or
`systemctl reload feroxd`, or restart the service): the running service reads them again, checks them, and keeps what
was in force if a file is not acceptable. The login and how long it lasts, the users, the shares and the length of passwords change at once;
the address, the folders, the limits of logins and `web` take a restart. `feroxd config check` reads the file and
tells whether it is acceptable. A setting that Feroxd does not know, or a value it cannot use, is an error: Feroxd
does not start on a file it only half understands.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `bind` | `"0.0.0.0:8080"` | Address and port of the web interface. Use `"127.0.0.1:8080"` to reach it only from the machine itself. |
| `admin_enabled` | `true` | The account `admin` of this file can log in. Set to `false` when the administrator is removed from the interface; set it back to `true` by hand. |
| `web` | `true` | Serve the web interface. `false`: no web page at all; the service only keeps the configuration and everything is done with the [command line](command-line.md). |
| `auth` | `"password"` | `"password"`: one administrator password. `"none"`: no login at all, for a machine that nobody else can reach. |
| `password` | none | The administrator password, written in clear. It must follow `password_min_length` and `password_max_length`. |
| `hashed_password` | none | The administrator password as an Argon2 hash, written by `feroxd set-password`. Give `password` or `hashed_password`, not both. |
| `certificate` | none | A certificate of the Certificates page HTTPS is served with ([certificates.md](certificates.md)). |
| `cert`, `cert_key` | none | Or the certificate (then its chain) and its private key, PEM files made elsewhere. Both or neither, not with `certificate`. |
| `https_bind` | `0.0.0.0:8443` | Address and port of HTTPS, when a certificate is given. |
| `http` | `serve` | What `bind` does once HTTPS is served: `serve`, `redirect` (to HTTPS) or `off`. |
| `trusted_proxies` | `[]` | Reverse proxies (addresses) whose `X-Forwarded-For` gives the address of the client. |
| `session` | `hours` | How long a login lasts: `hours` (see below), `never` (until the person logs out), or `browser` (until the browser is closed). |
| `session_hours` | `8760` | With `session = "hours"`: how long a login stays valid after its last use, from 1 to 87600 (a year by default). |
| `password_min_length` | `5` | The fewest characters in a password, from 1 to 65535. Applies to every password Feroxd sets. |
| `password_max_length` | `128` | The most characters in a password, up to 65535. Not less than `password_min_length`. |
| `password_level` | `weak` | How strong a new password must be: `weak` (its length only), `medium` (8 characters, a letter and a digit) or `high` (12 characters, a lower case letter, an upper case letter, a digit and a symbol). See [users.md](users.md). |
| `login_failures_per_address` | `5` | Login attempts per minute from one address before it is paused: see [fail2ban.md](fail2ban.md). |
| `log_dir` | `"/var/log/feroxd"` | Where the journal is kept. |
| `log_retention_days` | `7` | Journal files older than this are deleted. `0` keeps them by size only. |
| `log_max_megabytes` | `20` | Size limit of the journal. `0` keeps it by age only. |
| `recycle_days` | `7` | Days things stay in the recycle bins of the shares before they are deleted for good. `0` keeps them until a bin is emptied. See [shares.md](shares.md). |
| `transfer_block_mib` | `25` | Size in MiB of the blocks the web interface sends and receives files in, from 1 to 64. A proxy that limits a request (Cloudflare: 100 MB) needs blocks under its limit. A change applies to the next transfer. See [files.md](files.md). |
| `verify_uploads` | `true` | A file sent through the web interface is read again from the disk and checked before it takes its name. `false` is quicker on a small machine; each block is still checked as it arrives. A change applies to the next transfer. |
| `mdns` | `true` | Answer multicast DNS: the NAS is reached as `NAME.local`, and its shares appear in the Finder and in the file managers of Linux. See [discovery.md](discovery.md). |
| `notify_url` | empty | Where messages about problems (a backup that failed) are sent: an [ntfy](https://ntfy.sh) topic or a web hook, `http://` or `https://`. Needs `curl`. A change applies at the next start. |
| `notify_format` | `ntfy` | `ntfy`: the text is the body and the title a header. `json`: `{"title", "text", "message"}`. |
| `random_beacons` | `true` | Mix the latest values of public random beacons (drand, NIST) into the random numbers of WebDAV and FTP keys and generated passwords, on top of the random generator of the system. They only add to it, and need `curl` and internet. A change applies at the next start. |
| `wsd` | `true` | Answer WS-Discovery: the NAS appears in the **Network** of Windows Explorer. See [discovery.md](discovery.md). |
| `ftp_bind` | `"0.0.0.0:21"` | Address and port of FTP, while a share uses it. See [ftp.md](ftp.md). A change applies at once. |
| `ftp_passive_ports` | `"30000-30099"` | The ports of the transfers of FTP: the first and the last, from 1024 up. A change applies at once. |
| `ftp_plain` | `false` | `true`: FTP clients that do not encrypt are let in too; their passwords and files go in clear. A change applies at once. |
| `state_dir` | `"/var/lib/feroxd"` | Where Feroxd keeps what it must remember (the record of the last update). |

### Updates

The `[updates]` section (see [updates.md](updates.md)):

| Setting | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Update the packages by itself. It only runs on a machine that can. |
| `interval_days` | `7` | Days between two updates. |
| `hour` | `3` | The hour (UTC, 0 to 23) the update starts at. |
| `command` | none | A program and its arguments that replace apt. |

The users of the interface and their permissions are in `users.toml`, in the same folder. It is written by Feroxd
(`feroxd user ...`): see [permissions.md](permissions.md).

## Changing the password

```
feroxd set-password
```

reads the new password on the standard input, writes its hash as `hashed_password` in the file, removes any
`password` line and keeps the rest of the file (comments included). It also sets `auth = "password"`. Restart the
service to apply it.

## Without a login

With `auth = "none"`, everybody who can reach the address can use all of Feroxd, including erasing disks. Only do
that on a machine reachable by you alone (for example with `bind = "127.0.0.1:8080"`). Feroxd warns at each start.
