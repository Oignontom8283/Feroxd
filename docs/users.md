# Users and groups

## How Samba sees users

To use a share, somebody needs two things:

- a **Linux account** on the NAS, because the files they create belong to it;
- a **Samba password**, which Samba keeps itself. It is separate from the Linux password: knowing one says nothing
  about the other.

Groups are ordinary Linux groups; a share given to `@family` is open to the members of the group `family`.

## What Feroxd creates

A user made by Feroxd is a Linux account that **cannot log in** (no shell, no home folder) with a Samba password. It
exists only to open shares.

Feroxd only ever creates, changes or deletes the users and groups it created. It recognises them by their numbers
(60514 to 61183, above the numbers that `useradd` and `groupadd` give by themselves) and by their description (`Feroxd`), so the accounts of the system, and the ones you made by hand, are never touched. A share can still
name any other account of the machine by its name (`--user maman`), but Feroxd does not manage it.

## Accounts that already exist

The accounts that were on the machine before Feroxd (the one you use to log in, or those made by OpenMediaVault) stay
as they are. A person's account (numbers 1000 to 59999) can be given access to the shares without being touched:

```
feroxd user list --all            # also lists these accounts and whether they can open shares
feroxd user grant maman           # asks the password this account will use for the shares
feroxd user revoke maman          # takes that password back
```

This only sets or deletes the **Samba password** of the account. The Linux account, its files and its own password are
not changed. These accounts are not shown in the web interface, which lists only what Feroxd manages.

The administrator (`root`) and the accounts of the system (numbers below 1000, and `nobody`) are never offered and
always refused: a share open to `root` would open the whole machine to the network.

## Commands

```
feroxd user add anna                      # asks for the password (twice, not shown)
feroxd user add paul --group family       # and puts the user in a group
feroxd user passwd anna
feroxd user remove anna
feroxd user list

feroxd group add family
feroxd group join family anna
feroxd group leave family anna
feroxd group remove family
feroxd group list
```

In a script, the password is read on the standard input: `echo 'a long password' | feroxd user add anna`. It is never
put in an argument, where every user of the machine could read it.

Names are lowercase letters, digits, `-` and `_`, and start with a letter. Passwords have as many characters as `password_min_length` and `password_max_length` allow (5 to 128 by default; see [configuration.md](configuration.md)).

Removing a user deletes its Samba password and its account, **not its files**. A user or a group that a share still
names cannot be removed: change the share first.

## Logging in to the interface

Users can also log in to the web interface with their name and password, with the permissions the administrator
gives them (none at first): see [permissions.md](permissions.md). An account can be refused the interface (Users,
**Requirements**, or `feroxd user require NAME --web denied`), the shares staying open to it.

## Who can use a share

```
feroxd share add Photos /srv/photos --user anna --user @family
feroxd share set Photos --user anna            # only anna
feroxd share set Photos --user anna --user @family
feroxd share set Photos --everyone             # every user who has a password for the shares
feroxd share set Photos --nobody               # nobody: the share is not served
feroxd share set Photos --read-only --no-guest
```

A new share is open to **nobody** until you choose: `--user` for some users or groups, `--everyone` for everybody who
has a password for the shares. The web interface does the same (Shares, then Edit). See [shares.md](shares.md).

## Strength of passwords

The setting `password_level` (Settings, **Password level**) asks every new password to reach a level:

| Level | A password needs |
|---|---|
| `weak` (default) | only the number of characters (`password_min_length`) |
| `medium` | 8 characters, with a letter and a digit |
| `high` | 12 characters, with a lower case letter, an upper case letter, a digit and a symbol |

It applies when a password is chosen (a new user, a reset, a change of one's own password); the passwords already set are
not asked again. When a password is refused, the answer says what is missing.

An account can be asked for more than the global level, or be let off it. This is not a permission: it is kept apart
(Users, **Requirements**, or `feroxd user require NAME --password-level LEVEL`):

- `medium` or `high`: this account needs at least that level (the stronger of it and the global level counts);
- `exempt`: this account does not need the global level, only the length. It can only be chosen while the global level is
  above `weak`;
- `none`: nothing more than the global level.

Only the administrator changes the requirements of their own account.

## One-time codes (two-step login)

An account can ask for a one-time code at each login of the interface, on top of its password: a 6 digit number that an
authenticator application (any TOTP application: Aegis, Google Authenticator, a password manager...) shows and changes
every 30 seconds. It works without a domain name and without the internet.

Each person sets it up for themselves, on the page of their account (**Two-step login**): scan the QR code, or type the
secret, then give a code the application shows. Feroxd then shows **8 recovery codes** once: each replaces the code of
the application once, if the phone is lost. Keep them somewhere safe. The code covers the interface only; Samba, SFTP,
WebDAV and FTP still use the password; WebDAV and FTP do not take the password of an account that has a code, but a key
(see [webdav.md](webdav.md)).

- `require_totp = true` (Settings, **Everybody must use a one-time code**) asks it of every account. An account that has
  none yet can log in, but nothing else works until it has set it up.
- An account can be required to have it whatever the global setting says, or be exempt from it (Users,
  **Requirements**, or `feroxd user require NAME --totp required|exempt|none`). Like the level of the password, this is
  not a permission. The exemption can only be chosen while the global setting asks for it.
- A code is accepted once: the same one cannot be used twice. Wrong codes count with the wrong passwords against the
  limit of failures per address.
- A lost phone and lost recovery codes: `feroxd user totp-reset NAME` (as root on the machine) forgets the code of the
  account, which sets it up again at its next login. This works for `admin` too.

## One-time links

To give somebody a new password without knowing the old one (a first login, a forgotten password, a lost phone), make a
**one-time link**: Users, select the account, **One-time link**. Choose how long it works (15 minutes by default, a week
at most) and the address of the interface as the person will reach it (a domain, or an IP address and port); the window
shows the link and a QR code of it, to send. The person opens it, chooses a new password (it must follow the level asked,
see above), and the link is used up: it works once. Their other logins end. With **Also forget the one-time code**, the
code of their authenticator is forgotten too (they set it up again).

The link carries a long random secret after the `#`, which a browser never sends to a server; Feroxd keeps only a
fingerprint of it, until it ends. A new link for the same account replaces the old one. Making one is written in the
journal.

### The account `admin`

`admin` has a link too (Users, **admin**, needs the permission `*`), and `root` can make one on the machine, which is how
a lost administrator password is recovered without editing a file:

```
feroxd admin enable            # only if the account was turned off (admin_enabled = false)
feroxd admin link              # prints the link; --minutes 5, --base https://nas.example.org, --reset-totp
```

The account must be turned on first: a link for a turned off account is refused.

## What is under way

Who may manage the accounts (`users.manage`) sees what every account is doing: copies, archives and uploads of files,
work on disks, services being installed or started, updates. In **Users**, the **Operations** column gives the number
for each account; click it (or **Operations** in the toolbar for every account) to see them with their progress, stop one,
or **Stop all**.

What can be stopped without harm is stopped: copies, moves, archives and uploads. Work on disks, partitions, RAID,
services and packages cannot be interrupted half way, so it goes on and is listed as such. Stopping is written in the
journal with who asked.

```
feroxd operations list [--user anna]
feroxd operations cancel --user anna        # everything of one account
feroxd operations cancel --id task:12       # one operation, by the id the list gives
feroxd operations cancel --all              # everything, for every account
```

Downloads are not listed: the server does not follow them.


## Who may change which account

Somebody with `users.manage` can change another account (its password, its one-time link, its keys, its
requirements, its groups, its permissions, or remove it) only if they hold **every permission that account holds**.
Otherwise the change is refused: an account that manages the accounts cannot take over the administrator or an
account that can do more. Changing the password of another account also ends that account's open logins.

## One-time codes and guessing

Five wrong one-time codes for an account, from any addresses, close the code step of that account for a quarter of an
hour: even the right code is refused until then. A code is accepted once; if it cannot be marked as used, it is
refused.
