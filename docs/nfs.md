# NFS

NFS shares a folder with Linux computers, Proxmox VE and other servers. Feroxd has the NFS server of Linux serve the
shares that use it: it writes `/etc/exports.d/feroxd.exports` from `shares.toml` and has the server read it again. The
rest of `/etc/exports` is left alone.

## Getting NFS ready

In **Settings**, install **NFS (kernel server)**, or run `apt install nfs-kernel-server`. Until it is installed, the
NFS shares are kept and the journal says they are not served.

## Sharing a folder

NFS does not ask for a password: it trusts the computers it is told to. A share says which computers may mount it,
each with read (`r`) or read and write (`rw`):

```toml
[share.VMs]
path = "/srv/volumes/data/VMs"
services = ["nfs"]
nfs_squash = "none"          # root, none or all (below)

[share.VMs.nfs_clients]
"192.168.1.20" = "rw"        # one address
"192.168.1.0/24" = "r"       # a network
```

A computer is an address, a network (`192.168.1.0/24`, `fd00::/64`), a name (`pve.lan`, `*.lan`) or `*` (any computer:
avoid it). A share served by NFS with no computer is not exported.

```
feroxd share add VMs --volume data --service nfs --nfs-client 192.168.1.20=rw --nfs-squash none
feroxd share set VMs --nfs-client 192.168.1.21=r --no-nfs-client 192.168.1.20
```

In the interface, tick **NFS** among the services of the share: one computer a line, `HOST=r` or `HOST=rw`.

### The accounts of the computers

NFS sees the numbers of the accounts of the computer that writes, not names. `nfs_squash` says what becomes of them:

| `nfs_squash` | What it does |
|---|---|
| `root` (default) | The `root` of the computer is nobody here; the other accounts keep their numbers. |
| `none` | Every account keeps its number, `root` too. **Proxmox VE needs it.** Only for computers you trust. |
| `all` | Every account is nobody, in the group `feroxd` of the shares: what one writes, the others can change. |

`root` is never limited by the maximum size of a share: with `none`, a computer can fill the volume.

## Proxmox VE

In Proxmox: **Datacenter > Storage > Add > NFS**. **Server**: the address of the NAS; **Export**: the folder of the
share, which Proxmox lists. Give the share `nfs_squash = "none"` and the address of each Proxmox node, in `rw`.

## Other computers

- Linux: `mount -t nfs NAS:/srv/volumes/data/VMs /mnt/vms`
- macOS: `sudo mount -t nfs -o resvport NAS:/srv/volumes/data/VMs /private/nfs`
- Windows (Pro editions): turn on **Client for NFS**, then `mount \\NAS\srv\volumes\data\VMs Z:`

## Ports

TCP and UDP 2049 (NFS), 111 (rpcbind) and the port of `mountd` (NFS 3, which Proxmox uses to list the exports).
