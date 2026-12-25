# Command line

Everything the web interface shows or does is available with the `feroxd` command, which uses the same code and the
same safeguards. Run `feroxd --help`, or `feroxd COMMAND --help`, for the list of options.

```
feroxd [--config FILE] [--json] COMMAND
```

- `--config FILE` (or the `FEROXD_CONFIG` environment variable) chooses the [configuration file](configuration.md).
  The default is `/etc/feroxd/config.toml`.
- Every command must be run as `root` (`sudo feroxd ...`): Feroxd changes disks, shares and accounts, and its
  configuration can only be read by `root`. Any other user is refused, whatever the command. Only `--help` and
  `--version` work for everybody.
- `--json` prints the result as JSON instead of text, for scripts. It can be given before or after the command.
- The exit code is `0` when it worked, `1` when the request was refused or failed, and `2` when the command line
  is wrong.

## Commands

| Command | What it does |
|---|---|
| `run` | Starts the web interface. This is what the service runs. |
| `status` | Host name, uptime, load, memory, number of disks, the places Feroxd never alters, and what it could not read. |
| `disks` | The disks and their partitions, with the ones Feroxd refuses to alter marked `PROTECTED` and the reasons (the system lives on it, something is mounted from it, a RAID array uses it...). |
| `smart DISK [--test short\|long]` | The health of a whole disk (`sda`): verdict, temperature, attributes, self-tests, warnings. With `--test`, starts a self-test. Needs `smartctl`. |
| `link list\|create\|remove` | The [links to share](share-links.md). |
| `backup list\|add\|remove\|run\|snapshots` | The scheduled [backups](backups.md). |
| `schedule list\|add\|enable\|disable\|remove\|run` | The [scheduled tasks](schedule.md). |
| `devices list\|show\|add\|set\|forget\|accept\|scan\|wake\|ping\|ports\|trace` | The [devices](devices.md) of the local network. |
| `firewall …`, `vpn …` | The [firewall](firewall.md) and the [VPN](vpn.md). |
| `ups …`, `snmp …`, `time …` | The [UPS](ups.md), [SNMP](snmp.md) and the [clock](time.md). |
| `notify test` | Sends a test message to the address and the e-mails of the [notifications](configuration.md#notifications). |
| `versions SHARE PATH`, `restore-version SHARE PATH VERSION [--beside]` | The [previous versions](backups.md#previous-versions) of a file or a folder of a share, and putting one back. |
| `iscsi list\|create\|allow\|new-secret\|enable\|disable\|remove` | The [iSCSI targets](iscsi.md). |
| `check-path PATH` | Says whether Feroxd would accept to delete, replace or share `PATH`, and why not when it refuses. Exit code `1` when refused. |
| `set-password` | Sets the administrator password in the configuration file. Reads one line on the standard input. |
| `config path` | Prints the path of the configuration file. |
| `config show` | Prints the settings in force. Passwords are never printed. |
| `config check` | Checks that the file is acceptable. Exit code `1` when it is not. |
| `config init` | Creates the file with a random administrator password if it does not exist. An existing file is left alone. |
| `config export FILE`, `config import FILE` | Saves all the settings, shares, accounts, keys and certificates in one file, and puts them back. |
| `wol status`, `wol on CARD`, `wol off CARD` | Which network cards wake the machine when it is off ([wake-on-lan.md](wake-on-lan.md)). |
| `samba status` | The version of Samba found, what Feroxd allows with it, and whether Samba is prepared for Feroxd. |
| `samba enable` | Prepares Samba once: `smb.conf` includes the file of the shares Feroxd manages. |
| `samba set --signing` / `--no-signing` | Every exchange of Samba signed, or only when the client wants it (SMB 3 is always asked). |
| `sftp status`, `sftp set`, `sftp keys NAME` | SFTP, see [sftp.md](sftp.md). |
| `user key-list`, `user key-add`, `user key-remove` | The keys of an account for WebDAV and FTP: see [webdav.md](webdav.md) and [ftp.md](ftp.md). |
| `user s3-key-list`, `user s3-key-add`, `user s3-key-remove` | The access keys of an account for S3: see [s3.md](s3.md). |
| `rsync status`, `rsync set`, `rsync key NAME` | The rsync daemon: who may connect, and the keys of the accounts, see [rsync.md](rsync.md). |
| `cert list`, `cert authority`, `cert create`, `cert import`, `cert renew`, `cert remove`, `cert use` | Certificates and HTTPS, see [certificates.md](certificates.md). |
| `share list` | The shares of `shares.toml`, and the ones written in `smb.conf` by hand. |
| `share add NAME PATH` | Shares a folder. |
| `share set NAME` | Changes who may read or write, the folder, the description or the services. |
| `share prepare NAME` | Gives the folder to the group of the shares, so that the rights of the share are what counts. |
| `share remove NAME` | Stops sharing a folder (its files are not touched). |
| `reload` | Tells the running service to read its files again (configuration, users, shares). |
| `operations list [--user NAME]`, `operations cancel (--user NAME \| --id ID \| --all)` | What is under way for every account, and stopping it. See [users.md](users.md). The service must be running. |
| `user list`, `user add`, `user passwd`, `user remove` | The users of the shares: see [users.md](users.md). |
| `user perms`, `permissions` | What a user may do in the interface, and the list of permissions: see [permissions.md](permissions.md). |
| `user grant`, `user revoke` | Let an account that already exists on the machine open shares, or take that back. |
| `group list`, `group add`, `group remove`, `group join`, `group leave` | The groups of users. |
| `disk partition`, `disk add-partition`, `disk delete-partition`, `disk resize`, `disk format` | Wipe a disk and give it a new partition table, or make a file system: see [storage.md](storage.md). |
| `raid create`, `raid add`, `raid stop`, `raid dissolve` | Build, extend and stop RAID arrays: see [storage.md](storage.md). |
| `volume list`, `volume create`, `volume remove` | The volumes mounted in `/srv/volumes`: see [storage.md](storage.md). |
| `update status`, `update run` | The automatic updates: see [updates.md](updates.md). |

The shares are described in [shares.md](shares.md).

## Examples

```
feroxd status
feroxd disks
feroxd --json disks | jq '.[] | select(.protected | not) | .name'
feroxd check-path /srv/photos && echo "ok to share"
feroxd config check
```
