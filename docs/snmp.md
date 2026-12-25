# SNMP

Monitoring programs can read the state of the machine (processor, memory, disks, network) through the SNMP agent
(Debian package `snmpd`, installed from the **Services** list of the Settings page). Nothing can be changed through it.
It needs `snmp.manage` (see [permissions.md](permissions.md)).

On the **Time and SNMP** page:

- **Version 3** (recommended): each user has two passphrases, for authentication and encryption, shown once.
- **Version 2c**: one password (the community), which travels in clear. It is off unless you turn it on, and is answered
  only to the networks you give (the local ones by default).

The agent listens on UDP port 161. If the [firewall](firewall.md) is on, add a rule for `161/udp`.

## Command line

```
feroxd snmp --help
```
