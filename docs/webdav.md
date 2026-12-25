# WebDAV

A share served by WebDAV can be connected as a network drive: Windows ("Map network drive"), macOS (Finder, Go,
Connect to Server), Linux (`davs://` in the file managers, `davfs2`), and the applications that speak WebDAV (Office,
synchronisation tools, phone file managers).

Tick **WebDAV** in the services of a share (Shares, Edit). Its address is shown there:
`https://NAS:PORT/dav/NAME/` (`/dav/` alone lists the shares served by WebDAV that the person may use).

## A port of its own

A share can have its own WebDAV port: this share alone is then served there, at the root of the address
(`https://NAS:8443/`), and it is no longer one of the folders under `/dav/`. Fill **Port of its own** in the share (or
`webdav_port = 8443` in `shares.toml`, or `feroxd share set NAME --webdav-port 8443`; `--no-webdav-port` goes back to
`/dav/`). The listener starts and stops with the share, a few seconds after the change, with the certificate of the
interface. Two shares cannot have the same port, and a port the interface already uses is refused (the journal says
so). Open the port in the firewall of the NAS if it has one.

## Logging in

With the name and the password of the shares (the same as for Samba and the interface). Nothing answers on `/dav/`
while no share is served by WebDAV. Wrong passwords count with those of the interface (see
[configuration.md](configuration.md), `login_failures_per_address`).

### Keys

A WebDAV client cannot type a one-time code. An account that has set one up (see [users.md](users.md)) is therefore
refused its password on WebDAV; it uses a **key** instead: **My account**, **WebDAV and FTP keys**, a name
("office computer"), **Make a key**. The key is a long random secret (`fx-…`), shown once; type it as the password in the client, with the
name of the account. Make one key per computer or phone, and take it back alone when the device is lost
(`feroxd user key-list NAME`, `key-add NAME LABEL`, `key-remove NAME ID` do the same on the command line). A key works
for WebDAV and [FTP](ftp.md) only, never for the interface, and stops working when the account is removed. An
account without a one-time code can use its password or a key.

The password goes with every request (HTTP Basic): **use WebDAV over HTTPS only**. A checked password is remembered
for five minutes, so that a small processor does not check it again at each request.

## Windows needs HTTPS

Windows connects a WebDAV drive only over HTTPS, with a certificate it trusts: one that is not self-signed, or one made
by a certificate authority installed on the computer (see [certificates.md](certificates.md): the NAS makes its own
authority, whose certificate is installed once on each computer). Over plain HTTP, or with a certificate it does not trust, the
connection fails. (A registry setting, `BasicAuthLevel` of the WebClient service, lets it send a password over plain
HTTP; it is not advised.)

By default Windows also refuses files above 50 MB over WebDAV: the registry setting `FileSizeLimitInBytes` of the
WebClient service raises it (4 GB at most).

## What it does

- The same rights as everywhere else: a share the person may only read is read only.
- What is made belongs to the person; what is deleted goes to their recycle bin of the share, as from the explorer.
- The recycle bins are not shown in the drive.
- The free space of the drive is the free space of the volume of the share.
- Moving between two shares is a copy then a deletion, done by the client.
- Locks (LOCK, UNLOCK) are accepted so that Windows and Office write, but they do not keep anyone else out.

Measured on a QNAP TS-219P+ (ARMv5): over HTTPS 11 MB/s to the NAS and 10.5 MB/s from it; over plain HTTP 27 and 31 MB/s.
