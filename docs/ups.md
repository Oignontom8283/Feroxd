# UPS

A UPS keeps the machine running when the power fails. The **UPS** page, through
[Network UPS Tools](https://networkupstools.org/) (Debian package `nut`, installed from the **Services** list of the
Settings page), shows its battery and turns the machine off cleanly before it is empty. It needs `ups.view` or
`ups.manage` (see [permissions.md](permissions.md)).

## Setting it up

Plug the UPS in (usually by USB), open **Configure…** and use **Detect**, or give the driver and the port yourself.

- **Turn off when the power fails**: at low battery, or after a number of minutes on battery. `upsmon` does it, whether
  Feroxd runs or not.
- **Other machines may follow this UPS**: they connect to this one with a login shown once when you turn it on.

Feroxd writes a marked block in the files of `/etc/nut` and leaves the rest of them alone. **Remove** takes the blocks
out.

Power failures, the return of the power and a battery to replace are written in the journal and sent as
[notifications](configuration.md#notifications) (event `power`).

## Command line

```
feroxd ups status | detect | test | remove
feroxd ups configure --help
```
