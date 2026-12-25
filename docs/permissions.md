# Logging in and permissions

## Who can log in

- **The administrator** is called `admin`. Its password is in the [configuration file](configuration.md)
  (`feroxd set-password` changes it). It may do everything.
- **Every user created by Feroxd** (see [users.md](users.md)) can log in to the web interface with their name and
  their password. It is the same password as for the shares: setting one sets the other. A user who changes their own
  password in the interface changes both.

A user can log in, see their account and change their password. Everything else needs a permission.

An account can be refused the web interface altogether (Users, **Requirements**, **Web interface**, or
`feroxd user require NAME --web denied`): it cannot log in, and a session it has open is closed at its next request.
Samba, SFTP, WebDAV and FTP are not concerned. By default every account may use the interface. The administrator of the
configuration file cannot be refused it, and nobody can refuse it to their own account.

## Permissions

A new user gets the permissions **ticked by default**: `shares.stats` and `files.browse`. They see the shares open to
them and nothing of the machine. The window of the permissions marks them and has a button to go back to them.

| Permission | What it allows |
|---|---|
| `*` | Everything. This is what the administrator holds. |
| `home.view` | See the home page. |
| `logs.view` | See the logs and the tasks. |
| `disks.view` | See the disks. |
| `disks.manage` | Partition and format disks. Includes `disks.view`. |
| `raid.manage` | Create, extend and stop RAID arrays. Includes `disks.view`. |
| `volumes.manage` | Create and remove volumes. Includes `disks.view`. |
| `shares.view` | See the shares. |
| `shares.manage` | Create, change and remove shares. Includes `shares.view`. |
| `users.view` | See the users, the groups and their permissions. |
| `users.manage` | Create and remove users and groups, give permissions. Includes `users.view`. |
| `settings.view` | See the settings. |
| `updates.view` | See the state of the automatic updates. |
| `updates.manage` | Run an update now. Includes `updates.view`. |
| `settings.manage` | Change the settings of the configuration file from the interface, and restart Feroxd (Settings, **Restart Feroxd**). Includes `settings.view`. |
| `shares.stats` | See how full the shares open to oneself are (home page). Ticked by default. |
| `links.use` | Make [links](share-links.md) to share files and folders, and manage one's own. Not ticked by default. |
| `links.manage` | See and remove everybody's links. Includes `links.use`. |
| `backups.view` | See the [backups](backups.md). |
| `backups.manage` | Create, change, run and remove backups. Includes `backups.view`. |
| `schedule.view` | See the [scheduled tasks](schedule.md). |
| `schedule.manage` | Create, change, run and remove scheduled tasks, for the actions one has the permission to do by hand. Includes `schedule.view`. |
| `iscsi.view` | See the [iSCSI targets](iscsi.md) (never their passwords). |
| `iscsi.manage` | Create, change and remove iSCSI targets and their images. Includes `iscsi.view`. |
| `terminal.use` | Open a [terminal](terminal.md) on the machine, as the Linux account of the person. Not ticked by default. |
| `devices.view` | See the [devices](devices.md) of the local network. |
| `devices.manage` | Name, accept, wake, ping, scan and remove devices. Includes `devices.view`. |
| `devices.ssh` | Connect to a device with SSH from the Devices page (also needs `terminal.use`). Not ticked by default. |
| `firewall.view`, `firewall.manage` | See, or change, the [firewall](firewall.md). |
| `vpn.view`, `vpn.manage` | See, or manage, the [VPN](vpn.md) and its clients. |
| `ups.view`, `ups.manage` | See, or configure, the [UPS](ups.md). |
| `snmp.manage` | Manage [SNMP](snmp.md). |
| `time.view`, `time.manage` | See, or change, the [time](time.md) settings. |
| `files.browse` | Open the shares open to oneself in the [file explorer](files.md) of the interface, with the right `shares.toml` gives. Ticked by default. |
| `system.power` | Turn the machine off, restart it, or put it to sleep (the power menu of the top bar). |

`shares.*` stands for every permission of a group, and `*` for all of them.

`feroxd permissions` lists them. To change what somebody may do:

```
feroxd user perms anna                          # show
feroxd user perms anna --add shares.manage --add logs.view
feroxd user perms anna --remove logs.view
feroxd user perms anna --set shares.view        # replace
feroxd user perms anna --none
```

In the web interface: Users, select the user, Permissions.

### Rules

- Nobody can give or take away a permission they do not have themselves. A user with `users.manage` can pass on
  `shares.view` if they hold it, but never `*`.
- Nobody except the administrator can change their own permissions.
- What the interface hides is also refused by the server: a user without a permission gets an error even if they
  type the address by hand.
- Removing a user, or taking their login away, ends their sessions at once.

## Permissions are not access to the shares

Who can open a **share** is set on the share, and is separate from what somebody can do in the interface:

- **Nobody** (the default for a new share): the share is not served until a user, a group or everyone is chosen.
- **All accounts** (`*`): every user who has a password for the shares. Visitors without a password are another setting of the share (see [shares.md](shares.md)).
- **The administrator and the users with the permission `*`** open every share that is served, with the right to write, whatever its list says, through every service (SMB, SFTP, WebDAV, FTP, the explorer). `admin` gets for this an account of the machine that cannot log in and a password for the shares, the same as the one of the interface (made at its first login, and updated when the password changes).
- **These users and groups**: only the ones ticked.

A person who can open a share can read, write and delete in it (unless the share is read-only), without any
permission in the interface.
