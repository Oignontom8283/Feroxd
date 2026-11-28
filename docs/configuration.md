# Configuration

Feroxd is configured with one small text file in the TOML format: `/etc/feroxd/config.toml`. Use another file with
`feroxd --config FILE ...`.

If the file does not exist when `feroxd run` starts, Feroxd creates it with a random administrator password (the
file can only be read by `root`). Open it to see the password:

```
cat /etc/feroxd/config.toml
```

The file only holds what is specific to Feroxd. The shares are in the Samba configuration and the disks are the
ones of the system: Feroxd shows and changes them where they already are.

After editing the file, restart the service (`systemctl restart feroxd`). `feroxd check-config` reads the file and
tells whether it is acceptable. A setting that Feroxd does not know, or a value it cannot use, is an error: Feroxd
does not start on a file it only half understands.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `bind` | `"0.0.0.0:8080"` | Address and port of the web interface. Use `"127.0.0.1:8080"` to reach it only from the machine itself. |
| `auth` | `"password"` | `"password"`: one administrator password. `"none"`: no login at all, for a machine that nobody else can reach. |
| `password` | none | The administrator password, written in clear. It must follow `password_min_length` and `password_max_length`. |
| `hashed_password` | none | The administrator password as an Argon2 hash, written by `feroxd set-password`. Give `password` or `hashed_password`, not both. |
| `cert`, `cert_key` | none | Certificate and private key (PEM files) for HTTPS. Both or neither. HTTPS is not available yet: Feroxd refuses to start with them. |
| `session_hours` | `12` | How long a login stays valid, from 1 to 720. |
| `password_min_length` | `5` | The fewest characters in a password, from 1 to 65535. Applies to every password Feroxd sets. |
| `password_max_length` | `128` | The most characters in a password, up to 65535. Not less than `password_min_length`. |
| `login_failures_per_address` | `5` | Wrong passwords per minute from one address before it is paused: see [fail2ban.md](fail2ban.md). |
| `login_failures_total` | `50` | Wrong passwords per minute from everybody together before every login is paused. |
| `log_dir` | `"/var/log/feroxd"` | Where the journal is kept. |
| `log_retention_days` | `7` | Journal files older than this are deleted. `0` keeps them by size only. |
| `log_max_megabytes` | `20` | Size limit of the journal. `0` keeps it by age only. |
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
