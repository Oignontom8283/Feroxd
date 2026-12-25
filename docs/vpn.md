# VPN

The **VPN** page runs a [WireGuard](https://www.wireguard.com/) server: phones and computers reach the machine, and its
network if allowed, from anywhere. It needs `vpn.view` or `vpn.manage` (see [permissions.md](permissions.md)).

It needs a kernel with WireGuard (Linux 5.6 or later, or the module) and the tools, installed from the **Services** list
of the Settings page (Debian package `wireguard-tools`).

## Setting it up

1. Turn the VPN on. The server keys are made the first time. It listens on UDP port `51820`, on the network
   `10.88.0.0/24`.
2. Give the **address** clients connect to: the public name or address of your connection (`NAME` or `NAME:PORT`), and
   forward that UDP port from your router to the machine.
3. **Add** a client. Its configuration file and a QR code are shown **once**: the private key of a client is not kept.
   Scan the code with the WireGuard app, or import the file. **Renew** gives a client new keys and a new file.

Each client is given one of three scopes: this machine only (`nas`), the machine and its network (`lan`), or all its
traffic (`full`). The last two need **routing** turned on, and the [firewall](firewall.md) program: it forwards the
traffic and hides it behind the address of the machine.

With the firewall on, the port of the VPN is opened automatically; a rule above may still limit who reaches it.

The configuration of the interface is written to `/etc/wireguard/feroxd0.conf` and started by the unit
`wg-quick@feroxd0`.

## Command line

```
feroxd vpn status | on | off
feroxd vpn set [--port N] [--subnet 10.88.0.0/24] [--endpoint NAME] [--dns ADDRESS] [--route | --no-route]
feroxd vpn peer-add NAME [--account USER] [--scope nas|lan|full] [--qr]
feroxd vpn peer-renew|peer-config|peer-enable|peer-disable|peer-remove NAME
```

## Systems

Linux is what has been used. On the BSDs the configuration goes to `/usr/local/etc/wireguard/` and starting it with the
machine is left to you.
