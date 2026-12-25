# Protection against password guessing

## What Feroxd does by itself

Each address may try **5 logins per minute** (`login_failures_per_address`, set in the
[configuration](configuration.md)). An attempt is counted as soon as it arrives, so sending many at once does not
get more of them examined; a right password gives its attempt back. After that, logins from that address are refused
for the rest of the minute, even with the right password, and the interface says how long to wait. The other
addresses are not affected: nobody can lock the others out. An IPv6 address counts as its whole /64 network.

Passwords are checked two at a time. When many are waiting, the answer is "busy, try again in a moment" instead of
slowing the whole interface down.

This applies to the login screen, to WebDAV, FTP and S3, to the form that changes a password and to the one-time links. The
address is the one of the connection: a header written by the client (such as `X-Forwarded-For`) is never believed.

Every wrong password is written in the [journal](configuration.md) with the address it came from:

```
2026-11-28T21:02:20Z WARN  login login failed from 192.168.1.50 user "admin"
```

and so is each refusal for too many attempts (`login blocked from 192.168.1.50: too many wrong passwords`).

## With fail2ban

[fail2ban](https://github.com/fail2ban/fail2ban) reads that journal and bans, at the firewall, the addresses that keep
guessing. Two small files are provided in the `contrib/fail2ban` folder of the repository.

`/etc/fail2ban/filter.d/feroxd.conf`

```ini
[Definition]
failregex = ^\s*WARN\s+login login failed from <HOST> user ".*"$
ignoreregex =
datepattern = ^%%Y-%%m-%%dT%%H:%%M:%%S%%z
```

`/etc/fail2ban/jail.d/feroxd.local`

```ini
[feroxd]
enabled  = true
filter   = feroxd
logpath  = /var/log/feroxd/feroxd-*.log
port     = 8080
maxretry = 5
findtime = 10m
bantime  = 1h
```

Change `port` if you changed `bind`, and `logpath` if you changed `log_dir` in the [configuration](configuration.md).
To ban from FTP too, give both ports: `port = 8080,21`. Then:

```
fail2ban-client reload
fail2ban-client status feroxd
```

The address comes first in the journal line and the user name, which anybody can choose, comes last, and is cleaned
of anything that could look like part of the line: a name cannot be used to get another address banned.

Behind a reverse proxy, every request comes from the proxy: fail2ban would ban the proxy. Use the protection of the
proxy itself there.

## Passwords

A password has at least 5 and at most 128 characters; both numbers are settings (`password_min_length`,
`password_max_length`, from 1 to 65535). Short passwords are easy to guess: raise the minimum on a machine that other
people can reach, and keep the limits above and fail2ban turned on.
