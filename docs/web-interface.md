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

A header bar with the name of the NAS, a language button and the administrator menu; a navigation column at the left;
the page; and a panel of tasks and logs at the bottom (the arrow at its right hides it).

## Pages

| Page | What it shows and does |
|---|---|
| Home | The NAS at a glance, made of the widgets you choose with **Customize**, in the order you like (each person has their own): uptime, load, graphs and bars of the processor and the memory, how full each volume is, RAID arrays, disks, temperatures, fan speeds, the last warning or error and the last update. Refreshes by itself. |
| Disks | A grid of the disks and their partitions with their usage, and for the selected one its layout as a bar of partitions (free space between them included) and its details. When it is protected, it says why (the system lives on it, something is mounted from it, a RAID array uses it...). The buttons above the grid partition, format, create RAID arrays, add a disk to one, stop one and create volumes ([storage.md](storage.md)). Arrays show all their properties, and a check or a rebuild live. Below, the volumes of Feroxd. |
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
