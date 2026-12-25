# Time

The **Time and SNMP** page shows the clock of the machine, and lets you choose the time zone and the servers it follows
(NTP). It needs `time.view` or `time.manage` (see [permissions.md](permissions.md)).

Feroxd does not set the clock itself: it asks systemd (`timedatectl`) and configures the program that keeps the time,
`systemd-timesyncd` or `chrony`.

With `chrony` installed, the machine can also give the time to other machines: list the networks in **Give the time
to**. If the [firewall](firewall.md) is on, add a rule for `123/udp`.

## Command line

```
feroxd time --help
```
