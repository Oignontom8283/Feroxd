# Automatic updates

Feroxd can update the packages of the machine by itself, about once a week. It never updates the **kernel**: new
kernels (`linux-image`, `linux-headers`, `linux-modules`, `linux-kbuild`, `linux-compiler`, `linux-source`) are left
for you to install when you decide to restart.

## When it runs

An update runs when all of this is true:

- `enabled = true` in the `[updates]` section of the [configuration](configuration.md) (the default);
- the machine can do it: `apt-get` is found in a version Feroxd knows, or you gave a `command`;
- the last update is older than `interval_days` days (7 by default) and it is the `hour` (UTC, 3 by default). If that
  hour was missed (the machine was off), the update starts the next day, at any hour, as soon as Feroxd is running.
  The first update also waits for its hour: nothing happens the moment Feroxd starts.

With apt, Feroxd runs `apt-get update`, lists what would be upgraded without the kernel, and upgrades only those
packages. Nothing is removed and no new package is installed.

## Your own command

```toml
[updates]
command = ["/usr/local/bin/my-update", "--quiet"]
```

replaces apt: the program is run with these arguments at the same moments. Use it for a distribution without apt, or
for your own way of updating.

## Looking and running by hand

```
feroxd update status
feroxd update run
```

`update status` says whether updates are on, whether this machine can do them, the method, and how the last one went.
`update run` does one now, whatever the schedule. The home page has a widget for the last update, and Settings shows
the same. Running one from the interface needs `updates.manage`; seeing needs `updates.view`.

The record of the last update is kept in `state_dir` (`/var/lib/feroxd`).
