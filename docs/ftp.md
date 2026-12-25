# FTP

FTP is for the devices and programs that speak nothing else: scanners and printers that send their pages, cameras, old
software. For a computer or a phone, SMB, [SFTP](sftp.md) or [WebDAV](webdav.md) are better choices.

Feroxd serves it itself: there is nothing to install. It listens only while a share uses it.

## Turning it on

1. Have a certificate for HTTPS (**Certificates**, see [certificates.md](certificates.md)): FTP uses the same one.
2. Tick **FTP** in the services of a share (Shares, Edit), or `services = ["smb", "ftp"]` in `shares.toml`, or
   `feroxd share set NAME --service smb --service ftp`.

It starts a few seconds later on port 21. Without a certificate it does not start: the share, the command line and the
journal say so.

## Connecting

| In the client | Value |
|---|---|
| Protocol | FTP with **explicit TLS** (also called FTPES, or "Require explicit FTP over TLS") |
| Port | 21 |
| Mode | **Passive** |
| Name, password | Those of the shares (the same as for Samba and the interface) |

`/` lists the shares served by FTP that the person may use; `/NAME/` is the inside of one. For example:

```
curl --ssl-reqd --cacert authority.pem -u anna -T scan.pdf ftp://nas.local/Scans/
```

An account with a one-time code (see [users.md](users.md)) cannot use its password here: it uses a **key**, made in **My
account** or with `feroxd user key-add NAME LABEL`. The keys are the same as for [WebDAV](webdav.md). A key is also a
good choice for a device such as a scanner: it can be taken back alone.

When its password changes, one of its keys is made or taken back, or the account is removed, the open connections of an
account end.

## Ports

The commands use port 21 and each transfer another one, from 30000 to 30099. A firewall on the NAS must let them all
through. To change them, in **Settings** or in the [configuration](configuration.md):

```toml
ftp_bind = "0.0.0.0:21"
ftp_passive_ports = "30000-30099"
```

A change applies within a few seconds and closes the open connections.

## Devices that do not encrypt

By default a client that does not encrypt is refused before it can send its password. For an old device that cannot do
better:

```toml
ftp_plain = true
```

or **FTP: allow connections without encryption** in Settings. **The passwords and the files of these connections can be
read by anybody on the way.** Clients that encrypt still do. Make an account for the device alone, with a right to one
share only, and never open this port to the internet.

## What it does

- The same rights as everywhere else: a share the person may only read is read only. Nothing outside the folder of a
  share can be reached, and symbolic links are not shown.
- What is made belongs to the person. A deleted file goes to their recycle bin of the share, when it has one; a folder
  is deleted once it is empty. The recycle bins are only shown to the administrator.
- A file sent under the name of another one replaces it, and so does a file renamed to it: what was there does not go to
  the recycle bin.
- An interrupted transfer can be resumed, both ways. What was received of a file stays under its name.
- The dates of the files are kept by the clients that send them (`MFMT`).
- An encrypted transfer that ends without being properly closed is reported as cut.
- Wrong passwords count with those of the interface and are written in the journal: see [fail2ban.md](fail2ban.md).
  A connection is closed after three of them, after a minute without a login, or after five minutes without a command.
- 32 connections at once, 16 from the same address.

## Limits

- Active mode (`PORT`, `EPRT`) and implicit TLS (port 990) are not available.
- Files are sent as they are, in text mode (`TYPE A`) too.
- A file or a folder cannot be moved from one share to another: copy it, then delete it.
- Behind a router, a client that only knows `PASV` is given the address of the NAS on the local network; those that use
  `EPSV` (most of them) are not concerned. Forward the port 21 and those of the transfers, with the same numbers.
