# Devices

The **Devices** page lists what is on the local network: routers, computers, phones, printers, cameras and other
objects. It tells since when each one is there, how fast it answers and which usual ports are open, and it can act on
them. It needs the permission `devices.view` (see [permissions.md](permissions.md)).

## How the network is looked at

Every few minutes (`devices_scan_minutes`), Feroxd looks at the private networks the machine is part of:

- the table of neighbours of the system, after asking each address once (never more than about a thousand
  addresses);
- a connection to a few usual ports of each device (`devices_ports`);
- the names and services devices announce (multicast DNS, UPnP, NetBIOS, the DNS server, the leases of a DHCP server
  on the same machine).

`devices_scan = false` turns this off: the page then only shows what is added by hand or looked for with **Look now**.
The list, with names, notes and the history of presence, is kept in the state folder of Feroxd.

The maker of a network card comes from the first part of its hardware address, looked up in a table of common makers
taken from the public registry of the IEEE. Phones often invent this address for each network: their maker is then not
known.

## New devices

A device never seen before is marked **New** and written in the journal; a message is sent if the
[notifications](configuration.md#notifications) ask for the event `new-device`. **Accept** marks it as known.
`devices_alert_new = false` turns the alert off.

## Actions

Right-click a device (or use the bar above the table):

| Action | What it does | Permission |
|---|---|---|
| SSH… | Opens a terminal connected to the device | `devices.ssh` and `terminal.use` |
| Open the web page | Opens its web interface, when a usual web port is open | `devices.view` |
| Wake | Sends a Wake-on-LAN packet (the device must support it and have it turned on) | `devices.manage` |
| Ping | A few probes, with the time of each | `devices.manage` |
| Scan ports | Looks at a list or a range of ports (above 1024 ports it asks to confirm) | `devices.manage` |
| Route | The way to the device (needs `traceroute` or `tracepath`) | `devices.manage` |
| Details, Edit, Forget | History, name, tags, notes; removing it from the list | `devices.view` / `devices.manage` |

The table can be searched, sorted, grouped by tag or type, and exported as CSV or JSON.

## SSH

**SSH…** asks for the host, port, user and identity, then opens a floating window with the connection. The identity can
be what `ssh` would use by itself, a password, or one of the private keys in `~/.ssh` of your account. More options:
a jump host, how to treat the key of the machine, timeouts, compression, agent forwarding and one local port
forwarding (reachable from the NAS only). Settings are remembered per device in the browser.

The connection runs as your account of the machine (`admin` as `root`), so it uses your `known_hosts` and your keys.
Passwords and passphrases are typed in the terminal and are not kept by Feroxd. `ssh` must be installed
(`openssh-client`).

## Command line

```
feroxd devices list [--unknown] [--online] [--csv]
feroxd devices show DEVICE
feroxd devices add NAME [--ip ADDRESS] [--mac ADDRESS]
feroxd devices set DEVICE [--name ...] [--notes ...] [--tags a,b] [--known true|false] [--ignored true|false]
feroxd devices forget DEVICE
feroxd devices accept
feroxd devices scan
feroxd devices wake|ping|ports|trace DEVICE
```

`DEVICE` is a hardware address, an IP address or a name.

## Systems

Looking at the network relies on what the system tells: on Linux the table of neighbours and interfaces; on BSD,
macOS and Windows the output of `arp`, `ifconfig` or `ipconfig`. Traffic counters only appear where the system counts
them (Linux connection tracking).
