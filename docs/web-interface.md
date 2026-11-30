# Web interface

`feroxd run` serves the web interface on the address set by `bind` in the [configuration](configuration.md)
(`http://ADDRESS:8080` by default). Nothing else has to be installed: the interface is part of the program, and it
works in any recent browser. It follows the language of the browser (English or French); the button in the top bar
switches it.

## Logging in

Log in with a user name and a password: `admin` and the administrator password, or one of the users you created. Users
see only the pages they have a permission for ([permissions.md](permissions.md)), and always **My account**, where they
change their password.

With `auth = "password"` the interface asks for the administrator password. After five wrong passwords in a minute from
the same address, logins from it are paused for a while; see [fail2ban.md](fail2ban.md) to ban such addresses. A login lasts `session_hours` hours; restarting Feroxd logs everybody out.

With `auth = "none"` there is no login screen. Only do that on a machine that nobody else can reach.

## Layout

A header bar with a language menu, the menu of the account (My account, log out) and, for who holds `system.power`, a
power menu (turn off, restart, and sleep when the machine can; each asks to confirm); a navigation column at the left;
the page; and a panel of tasks and logs at the bottom. The panel folds away when its top edge is dragged to the bottom of
the window (or with the arrow at its right), and comes back when it is dragged up again.

Every window (confirmations, assistants, properties, the login window) can be moved by dragging its title bar.

The navigation column, the panel of tasks and logs, and (on the Disks page) the table of volumes are resized by dragging the
thin handle on their edge with the mouse or a finger, or with the arrow keys when the handle has the focus; a double
click (or the Home key) gives back the usual size. The sizes are remembered by the browser.

## Pages

| Page | What it shows and does |
|---|---|
| Home | The NAS at a glance, made of the widgets you choose with **Customize**, in the order you like (each person has their own): uptime, load, graphs and bars of the processor and the memory, how full each volume is, RAID arrays, disks, temperatures, fan speeds, the last warning or error and the last update. Refreshes by itself. |
| Disks | Laid out like the disk manager of Windows: the table of **volumes** on top (volume, device, layout, file system, status, capacity, free space), and under it one line per disk or RAID array: its label at the left, then its partitions side by side as wide as they are big, and the unallocated room in black. A RAID array is one line of its own; the partitions that belong to it are shown as members on their disks, so that the room next to them stays visible. **Right click** on anything (or the Menu key) opens what can be done to it; what cannot be done stays in the menu, greyed, with the reason (the system, for example). The same actions are in the bar above. See [storage.md](storage.md). |
| Shares | The shares Samba serves. **Add** creates one on an existing folder, **Edit** changes who can use it, **Remove** stops sharing one that Feroxd created; the ones written in `smb.conf` are shown but not changed. When Samba has not been prepared yet, a button does it. See [shares.md](shares.md). |
| Users | The users and groups that can be given access to shares: create them, change a password, put users in groups. See [users.md](users.md). |
| Logs | What Feroxd recorded since it started, with a filter by level and by text. |
| Settings | What the [configuration](configuration.md) says (to change it, edit the file and restart Feroxd) and the Samba version and what Feroxd allows with it, and the [automatic updates](updates.md), with a button to run one now. |
| My account | Who you are, what you may do, and the form to change your password (for the administrator: the password of the configuration). |

Changing a password applies at once; the other sessions of that person have to log in again.

## Security

- The interface only loads its own files: no script, style, font or image comes from another site, and nothing is
  sent to anybody else.
- What comes from the machine (names of shares, comments, folder names) is always shown as text, never interpreted.
- It speaks plain HTTP for now. Use it on a private network, or behind a reverse proxy that provides HTTPS.
- Everything the interface does is also available with the [command line](command-line.md), with the same checks.
