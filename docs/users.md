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
gives them (none at first): see [permissions.md](permissions.md).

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
