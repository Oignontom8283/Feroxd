# Firewall

The **Firewall** page decides which services of the machine can be reached, and from where. It is off until you turn it
on, and needs `firewall.view` or `firewall.manage` (see [permissions.md](permissions.md)). It uses nftables, installed
from the **Services** list of the Settings page (Debian package `nftables`).

Feroxd only writes its own table, `inet feroxd`: the rules of other programs (Docker, fail2ban…) are left alone. Do not
load the `nftables` unit of Debian on top of it: its default file empties every table of the machine.

## How it decides

- The web interface and SSH are **always** reachable from the private networks, whatever the rules say.
- Then the rules, in order: the first that matches decides. A rule names a service (web, SSH, SMB, NFS, WebDAV, DLNA,
  FTP, S3, rsync, the VPN…) or ports (`8080/tcp`, `6000-6010/udp`), where it may come from (anywhere, the local
  networks, or a list of networks) and whether it lets in or refuses. The ports of a service follow the settings of the
  machine; **FTP** opens those of its transfers too.
- Everything else is refused: silently (`drop`), or saying so (`reject`).

Turning the firewall on therefore closes every service that no rule opens: add the rules for the shares you use before
you apply.

## Applying changes safely

Changing the rules does nothing until you **apply** them. They are then loaded and you have 60 seconds to confirm, from
a new connection. Without a confirmation (the new rules shut you out, or the browser is closed), the machine goes back
to the rules in force before. This is done by the service itself, and rules never confirmed are also forgotten if the
machine restarts.

From a shell of the machine, `feroxd firewall off` always turns it off.

## Refusing password guessing

With a number of minutes set, an address outside the private networks that used all its attempts to log in is refused by
the firewall for that long. See also [fail2ban.md](fail2ban.md).

## Command line

```
feroxd firewall status | services | show
feroxd firewall rule-add --service smb --from lan
feroxd firewall rule-add --ports 8080/tcp --from 192.168.1.0/24 [--deny]
feroxd firewall rule-remove|rule-enable|rule-disable ID
feroxd firewall rule-move ID up|down
feroxd firewall set [--refuse drop|reject] [--ban-minutes N]
feroxd firewall apply [--confirm-within 60 | --now]
feroxd firewall confirm | revert | off | unban ADDRESS
```

## Systems

The rules are independent of the system. Linux uses nftables; a `pf` writer exists for the BSDs but has not been tried on
a real one.
