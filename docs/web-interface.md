# Web interface

`feroxd run` serves the web interface on the address set by `bind` in the [configuration](configuration.md)
(`http://ADDRESS:8080` by default). Nothing else has to be installed: the interface is part of the program, and it
works in any recent browser. It follows the language of the browser (English or French); the button in the top bar
switches it.

## Logging in

With `auth = "password"` the interface asks for the administrator password. After five wrong passwords in a minute,
logins are paused for a while. A login lasts `session_hours` hours; restarting Feroxd logs everybody out.

With `auth = "none"` there is no login screen. Only do that on a machine that nobody else can reach.

## Layout

The layout is that of a classic administration console: a header bar, the server and its disks as a tree on the left
("Server View"), the pages of the server in a vertical menu next to the content, toolbars above the grids, and a
panel of tasks and journal at the bottom.

## Pages

| Page | What it shows and does |
|---|---|
| Summary | Host name, uptime, load, memory, the disks at a glance, the places Feroxd never alters, and anything Feroxd could not read. Refreshes by itself. |
| Disks | Each disk as a bar of its partitions, with the free space between them. Select a disk or a partition to see its details and, when it is protected, why (the system lives on it, something is mounted from it, a RAID array uses it...). Changing disks is not available yet. |
| Shares | The shares Samba serves. Shares created by Feroxd can be removed; the ones written in `smb.conf` are shown but not changed. **Add a share** creates one on an existing folder. When Samba has not been prepared yet, a button does it. See [shares.md](shares.md). |
| Journal | What Feroxd recorded since it started, with a filter by level and by text. |

The panel at the bottom lists the tasks and the journal and updates by itself. The arrow on its right hides it.

## Security

- The interface only loads its own files: no script, style, font or image comes from another site, and nothing is
  sent to anybody else.
- What comes from the machine (names of shares, comments, folder names) is always shown as text, never interpreted.
- It speaks plain HTTP for now. Use it on a private network, or behind a reverse proxy that provides HTTPS.
- Everything the interface does is also available with the [command line](command-line.md), with the same checks.
