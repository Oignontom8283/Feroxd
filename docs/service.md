# Running Feroxd all the time

Feroxd is made to run for months on a small machine. A running service uses a few megabytes of memory (about 2 to 5 MB
on a Debian server, and a short burst of about 20 MB while somebody logs in, because passwords are hashed with a
deliberately costly function). Everything it remembers is bounded: the history of the graphs, the journal kept in
memory, the tasks and their lines, the logins.

## What protects it

- It uses a single thread, plus at most four more while something blocks (a command, a password hash).
- At most 256 connections are served at once, and no more than 64 from the same address (a browser with several tabs
  opens a few dozen); a connection that does
  nothing for 30 seconds is closed. A machine that opens connections and says nothing cannot starve the others.
- Every command it runs has a time limit, and updates and disk operations run apart, as tasks, so the interface keeps
  answering while they work.
- The journal is kept within `log_retention_days` and `log_max_megabytes`.

## As a service

If Feroxd stops, the service manager must start it again. With systemd, the unit of the `contrib/systemd` folder of the
repository does it, and also puts a ceiling on the memory so that a fault could never take the machine down with it:

```
cp contrib/systemd/feroxd.service /etc/systemd/system/
cp contrib/systemd/feroxd-modules.conf /etc/modules-load.d/feroxd.conf
systemctl daemon-reload
systemctl enable --now feroxd
```

It contains:

```ini
[Unit]
Description=Feroxd NAS interface
After=network.target

[Service]
ExecStart=/usr/local/bin/feroxd --config /etc/feroxd/config.toml run
Restart=on-failure
ExecReload=/bin/kill -HUP $MAINPID
RestartSec=5
MemoryMax=64M
# nothing the service starts can gain more rights than it has
NoNewPrivileges=yes
LockPersonality=yes
ProtectControlGroups=yes
# what a flaw in the service (or the terminal of the administrator) could never do: load kernel modules, set the clock,
# restart the kernel, load BPF programs, change the security policy
CapabilityBoundingSet=~CAP_SYS_MODULE CAP_SYS_TIME CAP_SYS_BOOT CAP_BPF CAP_PERFMON CAP_MAC_ADMIN CAP_MAC_OVERRIDE CAP_AUDIT_CONTROL CAP_SYS_TTY_CONFIG CAP_SYS_PACCT CAP_WAKE_ALARM CAP_BLOCK_SUSPEND

[Install]
WantedBy=multi-user.target
```

`systemctl reload feroxd` (like `feroxd reload`) makes the service read its files again.

The terminal of the web interface inherits these limits: it cannot load kernel modules or change the clock. Do that over
SSH. For the same reason the modules Feroxd needs (iSCSI, disk temperatures) are loaded at boot, by
`feroxd-modules.conf`.

Feroxd must run as root: it creates users, mounts volumes and drives the disks. The interface should only be reachable
from your own network.

## Looking at it

```
systemctl status feroxd          # memory and uptime
journalctl -u feroxd             # what it printed
feroxd status                    # the state of the machine
```

The Logs page of the interface shows what Feroxd recorded since it started.
