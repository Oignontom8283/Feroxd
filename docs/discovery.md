# Being found on the network

Feroxd makes the NAS visible to the computers of the local network, with nothing to install:

- **Multicast DNS** (setting `mdns`): the NAS answers to `NAME.local`, `NAME` being the name of the machine
  (`hostname`). The Finder of a Mac lists it under **Network** with its SMB shares, and the file managers of Linux
  (GNOME, KDE) show its SMB, SFTP and WebDAV shares. Windows 10 and 11 reach `\\NAME.local`.
- **WS-Discovery** (setting `wsd`): the NAS appears in the **Network** of Windows Explorer, in the workgroup of Samba;
  opening it lists its SMB shares.

Both are on by default, and can be turned off in **Settings** or in the configuration file (see
[configuration.md](configuration.md)). A change applies within thirty seconds.

What is announced follows the shares: a service is announced as long as at least one active share uses it (SMB only
while Samba runs). WebDAV is announced on the ports of the web interface, under `/dav/`.

## Ports

| Port | What |
|---|---|
| UDP 5353 | Multicast DNS |
| UDP 3702 | WS-Discovery |
| TCP 5357 | WS-Discovery: the description of the NAS that Windows asks for |

A firewall on the NAS must let these through from the local network. Feroxd only answers computers of the networks
the NAS is on.

## Another program already does it

If Avahi (`avahi-daemon`) or `wsdd` runs on the machine, Feroxd leaves that part to it and says so once in the
journal. To let Feroxd do it, stop them:

```sh
systemctl disable --now avahi-daemon avahi-daemon.socket
systemctl disable --now wsdd-server    # or wsdd, depending on the package
```

## Limits

- IPv4 only.
- Feroxd does not check that another machine of the network has the same name: give each machine its own name.
