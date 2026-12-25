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
the same address, logins from it are paused for a while; see [fail2ban.md](fail2ban.md) to ban such addresses. A login lasts a year after its last use by default (`session` and `session_hours` in [configuration.md](configuration.md): a number of hours, never, or until the browser is closed). The logins are kept in a private file of the state folder (only a fingerprint of each), so restarting Feroxd logs nobody out; changing a password ends the logins of that account.

With `auth = "none"` there is no login screen. Only do that on a machine that nobody else can reach.

## Layout

A header bar with a language menu, a theme menu (as the system, light or dark; remembered by the browser), the menu of the account (My account, log out) and, for who holds `system.power`, a
power menu (turn off, restart, and sleep when the machine can; each asks to confirm); a navigation column at the left;
the page; and a panel of tasks and logs at the bottom. The panel folds away when its top edge is dragged to the bottom of
the window (or with the arrow at its right), and comes back when it is dragged up again.

Every window (confirmations, assistants, properties, the login window) can be moved by dragging its title bar.

A right click on a row of a table (shares, users, groups…) opens the menu of what can be done to it (the Menu key or
Shift+F10 too); on the empty part of a table, what can be added. Elsewhere on a page, a right click opens nothing,
except on fields, links and selected text, where the menu of the browser stays.

The navigation column, the panel of tasks and logs, and (on the Disks page) the table of volumes are resized by dragging the
thin handle on their edge with the mouse or a finger, or with the arrow keys when the handle has the focus; a double
click (or the Home key) gives back the usual size. The sizes are remembered by the browser.

## Terminals and files in windows

The terminal and the file explorer can also open in windows of their own, over the page: **New window** under the
terminal, **Open in a window** in the menus of the explorer. Several can be open at once.

With the mouse, what is selected in an explorer can be dragged:

- to another explorer: a copy, or a move with **Shift** held when letting go;
- to a terminal: the paths are typed there, quoted, and nothing is run;
- files dragged from the computer onto an explorer are uploaded.

## Phones and tablets

Below 800 pixels of width the navigation becomes a row at the top that scrolls sideways, the windows fill the screen,
and the panel of tasks and logs starts folded. On a touch screen the buttons and rows are larger, and in the file
explorer a tap opens a folder or a file, a long press starts choosing (then a tap chooses or drops an item), and a long
press on a chosen item opens its menu.

## Pages

| Page | What it shows and does |
|---|---|
| Home | The widgets you choose, for you only. **Customize** turns on editing: drag a widget by its bar to move it, choose its width (1 to 3 columns), take it away, or add one with **Add**. **My shares** shows the shares open to you and how full they are (`shares.stats`); the other widgets (uptime, processor and memory, volumes, RAID arrays, disks, temperatures, fans, last warning, last update) need `home.view`. |
| Files | The shares open to you, as drives, then their folders in a file explorer in the manner of Windows: views and columns, rectangle selection, drag and drop, uploads that go on after a cut, downloads as .zip, archives, recycle bin, search, viewers for images, texts, PDF, sound and video. See [files.md](files.md). |
| Disks | Laid out like the disk manager of Windows: the table of **volumes** on top (volume, device, layout, file system, status, capacity, free space), and under it one line per disk or RAID array: its label at the left, then its partitions side by side as wide as they are big, and the unallocated room in black. A RAID array is one line of its own; the partitions that belong to it are shown as members on their disks, so that the room next to them stays visible. **Right click** on anything (or the Menu key) opens what can be done to it; what cannot be done stays in the menu, greyed, with the reason (the system, for example). The same actions are in the bar above. See [storage.md](storage.md). |
| Shares | The shares of `shares.toml`: the services that serve each one, its folder (and whether the folder is prepared), who may read or write it. **Add** and **Edit** open a window with the settings common to every service, then the services and their own settings; who may use the share is chosen in one field, as tags (`@` for a group, *Everyone* for every account, a click on r/rw switches the right). **Prepare the folder** gives it to the group of the shares. The shares written by hand in `smb.conf` are listed apart and left alone. See [shares.md](shares.md). |
| Users | The users and groups of the shares: create them, change a password, put users in groups, set their permissions. The account `admin` of the configuration file is listed first; removing it asks three times and writes `admin_enabled = false` in the file, which only an edit of the file undoes. Who manages the accounts also sees what each account has under way and can stop it. See [users.md](users.md). |
| Logs | What Feroxd recorded, with a filter by level and by text. Lines are selected with the mouse (drag, Shift, Ctrl, Ctrl+A) and Ctrl+C copies them as journal lines; **Export all** or **Export the last N lines** saves the journal files as one text file. The folder of the files is shown. |
| Settings | The settings of the [configuration file](configuration.md), changed in place with `settings.manage` (they are written into the file, comments kept; what waits for a restart is marked). `state_dir`, `log_dir` and the `command` of the updates are only changed in the file: what the interface can change never decides what runs as root; the password of the e-mails is only in the file too; **Send a test message** checks the [notifications](configuration.md#notifications); the services of the shares (install, turn on or off, uninstall) and the archive tool of the explorer (install, uninstall); the days things stay in the recycle bins; the Samba version; the [automatic updates](updates.md), with a button to run one now. |
| Shared links | The links that give a file or a folder to whoever has the address. See [share-links.md](share-links.md). |
| Backups | The scheduled backups and their snapshots. See [backups.md](backups.md). |
| Scheduled tasks | Self-tests and checks of the disks and the arrays, backups, cleaning and updates that run by themselves. See [schedule.md](schedule.md). |
| Devices | What is on the local network, with actions on each device (SSH, wake, ping, ports). See [devices.md](devices.md). |
| Firewall | Which services are reached, and from where, with a way back if a change shuts you out. See [firewall.md](firewall.md). |
| VPN | The WireGuard server and its clients. See [vpn.md](vpn.md). |
| UPS | The battery that keeps the machine running, and turning off cleanly. See [ups.md](ups.md). |
| Time and SNMP | The clock and its servers ([time.md](time.md)), and the monitoring agent ([snmp.md](snmp.md)). |
| iSCSI | The disks given to other machines over the network, who may connect and who is connected. See [iscsi.md](iscsi.md). |
| Terminal | A shell of the machine in the page (xterm.js), for who holds `terminal.use`. See [terminal.md](terminal.md). |
| My account | Who you are, what you may do, and the form to change your password (for the administrator: the password of the configuration). It also holds the keys for programs: WebDAV and FTP, rsync, and [S3](s3.md). |

Changing a password applies at once; the other sessions of that person have to log in again.

## Security

- The interface only loads its own files: no script, style, font or image comes from another site, and nothing is
  sent to anybody else.
- What comes from the machine (names of shares, comments, folder names) is always shown as text, never interpreted.
- It speaks HTTPS with its own certificate (see [certificates.md](certificates.md)). On the HTTPS port the session
  cookie is marked `Secure` and browsers are told to stay on HTTPS for six months (`Strict-Transport-Security`). The
  plain HTTP port is meant for a private network: `http = "redirect"` sends everything from it to HTTPS, `http = "off"`
  closes it.
- Everything the interface does is also available with the [command line](command-line.md), with the same checks.

## Search

**Ctrl+K** (or the magnifying glass at the top) finds a page or a share by typing part of its name, and opens it, in a
window too.
