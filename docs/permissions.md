# Logging in and permissions

## Who can log in

- **The administrator** is called `admin`. Its password is in the [configuration file](configuration.md)
  (`feroxd set-password` changes it). It may do everything.
- **Every user created by Feroxd** (see [users.md](users.md)) can log in to the web interface with their name and
  their password. It is the same password as for the shares: setting one sets the other. A user who changes their own
  password in the interface changes both.

A user can log in, see their account and change their password. Everything else needs a permission.

## Permissions

A new user has **no permission at all**. The administrator gives what each person needs, one permission at a time.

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
- **Everyone**: every user who has a password for the shares.
- **These users and groups**: only the ones ticked.

A person who can open a share can read, write and delete in it (unless the share is read-only), without any
permission in the interface.
