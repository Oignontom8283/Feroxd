# iSCSI (a disk over the network)

An **iSCSI target** gives a disk to another machine through the network: a hypervisor (Proxmox, VMware), a Windows PC or
a Linux server sees a new, empty disk, formats it and uses it as its own. Feroxd uses the iSCSI server of the Linux
kernel (LIO).

The disk is an **image file** on a volume, `/srv/volumes/VOLUME/iscsi/NAME.img`. Feroxd never gives a real disk, a
partition or a RAID array.

A share is what you want to open the same files from several machines. An iSCSI disk belongs to **one** machine.

## Before using it

- **Never connect two machines to the same target at the same time**, unless both use a file system made for it (VMFS,
  a cluster file system). With NTFS, ext4 or XFS the disk is damaged, and what it holds is lost.
- **Nothing is encrypted on the network.** The password protects who connects, not what goes through. Keep iSCSI on a
  network you trust, and never open port 3260 to the internet.
- The image takes room as it is written, not when it is made. If the **volume gets full**, the machine that uses the
  disk gets write errors. Leave room, or do not promise more than the volume has. Room freed inside the disk is not
  given back to the volume.
- Feroxd does not see the files inside the disk: no recycle bin, no explorer. Back them up from the machine that uses
  the disk. An image copied while a machine writes to it may not be usable.
- Turn off or disconnect the machines that use the disk **before** you stop the NAS.

## Turning it on

Install it: **Settings**, services, **iSCSI (LIO, targetcli)** (or `apt install targetcli-fb`). The kernel must have the
modules `target_core_mod`, `target_core_file` and `iscsi_target_mod`; those of Debian do. If they are missing, Feroxd
says so when a target is made. The service cannot load modules itself: have them loaded at boot, as
[service.md](service.md#as-a-service) shows.

Stopping the service stops every iSCSI target of the machine, including any made by hand with `targetcli`.

## Making a target

**iSCSI** page, **Add**, or:

```
feroxd iscsi create vm-disk --volume data --size 100G --initiator iqn.1993-08.org.debian:01:abcdef
```

| | |
|---|---|
| Name | `a-z`, `0-9` and `-`, 32 characters at most. |
| Volume, size | Where the image goes, and the size of the disk: 1 MiB to 16 TiB, no more than the size of the volume. It cannot be changed later. |
| Use the image already on the volume | Takes `iscsi/NAME.img` as it is, for example after its target was removed. Without this, a file that is already there is never replaced. |
| Allowed initiators | The machines that may connect, by their **IQN** (see below). |
| Allow any initiator | Any machine that has the password may connect. It has to be chosen: an empty list is refused. |
| CHAP user | The name of the target if left empty. |

The **CHAP password** (16 characters) is made by Feroxd and shown **once**. If it is lost, ask for a new one: the page
or `feroxd iscsi new-secret NAME`. A password is always needed, even for a machine of the list.

Changing the initiators or the password disconnects the machines that use the target.

## Finding the IQN of a machine

| | |
|---|---|
| Windows | **iSCSI Initiator**, tab **Configuration**, *Initiator Name*. |
| Linux | `cat /etc/iscsi/initiatorname.iscsi` (package `open-iscsi`). |
| Proxmox | The same file, on each node. |
| VMware ESXi | **Storage**, **Adapters**, *Software iSCSI*, *Name*. |

## Connecting

The address is the one of the NAS, port 3260.

**Windows**: open **iSCSI Initiator**; tab **Discovery**, **Discover Portal**, the address of the NAS. Tab **Targets**,
choose the target, **Connect**, **Advanced**, tick **Enable CHAP log on**, and replace the name with the CHAP user (Windows
proposes its own IQN). Then bring the disk online and format it in **Disk Management**.

**Linux**:

```
iscsiadm -m discovery -t sendtargets -p 192.168.1.10
iscsiadm -m node -T IQN -p 192.168.1.10 -o update -n node.session.auth.authmethod -v CHAP
iscsiadm -m node -T IQN -p 192.168.1.10 -o update -n node.session.auth.username -v USER
iscsiadm -m node -T IQN -p 192.168.1.10 -o update -n node.session.auth.password -v PASSWORD
iscsiadm -m node -T IQN -p 192.168.1.10 --login
```

In `/etc/fstab`, use the UUID of the file system and the options `_netdev,nofail`.

**Proxmox**: log in to the target on the node with the commands above, and add
`iscsiadm -m node -T IQN -p 192.168.1.10 -o update -n node.startup -v automatic`; then create an LVM volume group on the
disk and add it in **Datacenter**, **Storage**, **LVM**.

**VMware ESXi**: **Storage**, **Adapters**, **Software iSCSI**; add the address as a dynamic target and set the CHAP user
and password, then make a VMFS datastore on the disk.

A machine that is not in the list does not see the target at all. When any initiator is allowed, everybody on the network
can see its name, but not connect without the password.

## Removing a target

Removing a target **keeps its image**, unless you tick **Delete the image** (or give `--delete-image`): then everything on
the disk is lost.

A target can also be turned off, which keeps its settings and its image.

## Where things are

The targets and their passwords are in the file `iscsi` of `state_dir`, which only root can read. The folder `iscsi` of a
volume and its images are only open to root too. Feroxd gives the targets to the kernel again when the machine starts, and
within a minute when a volume is mounted later. A target whose image is not there is not served.

`iscsi_bind` in the [configuration file](configuration.md) is the address the targets are served on (every address of the
machine if not set).

## Commands

```
feroxd iscsi list
feroxd iscsi create vm-disk --volume data --size 100G --initiator IQN [--initiator IQN] [--user USER]
feroxd iscsi create vm-disk --volume data --size 100G --allow-any
feroxd iscsi create vm-disk --volume data --existing --initiator IQN
feroxd iscsi allow vm-disk --initiator IQN
feroxd iscsi new-secret vm-disk
feroxd iscsi disable vm-disk
feroxd iscsi enable vm-disk
feroxd iscsi remove vm-disk [--delete-image]
```

Permissions: `iscsi.view` and `iscsi.manage`. See [permissions.md](permissions.md).
