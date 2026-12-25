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

## A copy of the configuration

**Settings → Download a copy** (administrator only), or `feroxd config export FILE`, saves in one file the settings, the
shares, the accounts of the interface, the keys, the certificates and the lists of Feroxd (backups, scheduled tasks,
devices, VPN, iSCSI, firewall rules, share links). **Keep it as carefully as a password file: it holds the secrets.**

**Restore**, or `feroxd config import FILE`, puts the files back; each one replaced is kept beside it as
`NAME.before-restore`. Restart the service afterwards. Not in the copy: your files and disks, the accounts of the system
(create the users first on a new machine), and whether the firewall is on (apply it again).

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
| `notify_url` | empty | Where [messages](#notifications) are sent: an [ntfy](https://ntfy.sh) topic or a web hook, `http://` or `https://`. Needs `curl`. |
| `notify_format` | `ntfy` | `ntfy`: the text is the body and the title a header. `json`: `{"title", "text", "message"}`. |
| `notify_mail_server` | empty | The server that sends the messages by e-mail: `smtps://HOST[:PORT]` (TLS) or `smtp://HOST[:PORT]` (turns to TLS). Needs `curl`. |
| `notify_mail_from` | empty | The address the e-mails are from. |
| `notify_mail_to` | `[]` | The addresses they go to. |
| `notify_mail_username` | empty | The login of the server, if it asks for one. |
| `notify_mail_password` | none | Its password. It is only read from this file: the interface neither shows nor changes it. |
| `notify_events` | `["backup-failed", "smart-warning", "task-failed", "update-failed", "new-device", "power"]` | Which events are sent, see [Notifications](#notifications). |
| `iscsi_bind` | `"0.0.0.0"` | The address the [iSCSI targets](iscsi.md) are served on, port 3260. A change applies at the next start, and disconnects the machines that use a target. |
| `random_beacons` | `true` | Mix the latest values of public random beacons (drand, NIST) into the random numbers of WebDAV and FTP keys and generated passwords, on top of the random generator of the system. They only add to it, and need `curl` and internet. A change applies at the next start. |
| `wsd` | `true` | Answer WS-Discovery: the NAS appears in the **Network** of Windows Explorer. See [discovery.md](discovery.md). |
| `ftp_bind` | `"0.0.0.0:21"` | Address and port of FTP, while a share uses it. See [ftp.md](ftp.md). A change applies at once. |
| `ftp_passive_ports` | `"30000-30099"` | The ports of the transfers of FTP: the first and the last, from 1024 up. A change applies at once. |
| `ftp_plain` | `false` | `true`: FTP clients that do not encrypt are let in too; their passwords and files go in clear. A change applies at once. |
| `s3_bind` | empty | Address and port of the [S3 service](s3.md), for example `0.0.0.0:9000`. Empty: off. Needs a restart. |
| `s3_region` | `us-east-1` | The region S3 clients sign with. |
| `devices_scan` | `true` | Look at the local network by itself to list its [devices](devices.md). A change applies at once. |
| `devices_scan_minutes` | `5` | Minutes between two looks. |
| `devices_ports` | `22,53,80,139,443,445,554,631,1883,3389,5900,8006,8080,8123,8443,32400` | The ports tried on each device (64 at most). |
| `devices_alert_new` | `true` | Tell about a device never seen before. |
| `state_dir` | `"/var/lib/feroxd"` | Where Feroxd keeps what it must remember (the record of the last update). |

### Notifications

Messages go to `notify_url`, to the e-mail addresses, or both. `notify_events` says which ones:

| Event | When |
|---|---|
| `backup-failed` | A [backup](backups.md) failed. |
| `backup-ok` | A backup ended well. |
| `smart-warning` | A disk reports a problem it did not report before. |
| `task-failed` | A [scheduled task](schedule.md) failed. |
| `update-failed` | An [update of the packages](updates.md) failed. |
| `login-new-address` | An account logged in to the interface from an address it never used (its first one is not told). While this event is on, the addresses of the logins are kept in `state_dir`. |
| `new-device` | A [device](devices.md) never seen before is on the local network. |
| `power` | The power failed or came back, or the [UPS](ups.md) needs attention. |

```toml
notify_mail_server = "smtps://mail.example.org:465"
notify_mail_from = "nas@example.org"
notify_mail_to = ["me@example.org"]
notify_mail_username = "nas@example.org"
notify_mail_password = "..."
```

With a login, nothing is sent unless the connection is encrypted. Once `notify_mail_password` is set,
`notify_mail_server` is only changed in this file.

**Settings**, **Send a test message** or `feroxd notify test` sends a message to check them. A change in the interface
applies at once; after a change in the file, run `feroxd reload`.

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
