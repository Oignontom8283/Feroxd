#!/usr/bin/env python3
"""Virtual machines to try Feroxd on, built and started with only Python and QEMU.

Two profiles:

  server   (default) an ordinary Debian server of the architecture of this computer: two virtual disks in a RAID 1
           array carry the system, Feroxd is installed on it as a service, and the packages it needs are installed.
           This is what someone who runs Feroxd on a normal server would have.
  ts219    a copy of the QNAP TS-219 NAS (emulated 32-bit ARM, the system lives in the "debian" directory of the
           RAID volume, user data sits beside it): for the adaptations Feroxd applies to that model.

In both, the Feroxd interface and API are on http://127.0.0.1:8090 and SSH is on port 2222.

    python main.py                       build what is missing, then start the machine (profile "server")
    python main.py --profile ts219 ...   the same with the TS-219 copy
    python main.py build [--force | --resume] [--feroxd FILE]
    python main.py run [--spare]          start it here, with its console in this terminal
    python main.py start [--spare]        start it in the background (it keeps running when the terminal closes)
    python main.py stop [--force]         shut it down properly (--force: at once, as if the power were cut)
    python main.py restart [--spare]      stop, then start in the background
    python main.py status                 whether it runs, and where to reach it
    python main.py clean

Needs Python 3.8+ (standard library only) and QEMU. Everything created goes into the "build" folder next to this
file, which git ignores. The first build installs Debian on the virtual disks: minutes for the server profile
(longer without hardware acceleration), over an hour for the TS-219 copy (everything is emulated).
"""

import argparse
import gzip
import hashlib
import http.server
import io
import json
import lzma
import os
import platform
import re
import shutil
import socket
import subprocess
import sys
import tarfile
import threading
import time
import urllib.request
from pathlib import Path

# ---------------------------------------------------------------------------------------------------------------
# Settings. Plain constants on purpose: these are throw-away test machines, not products.
# ---------------------------------------------------------------------------------------------------------------
ROOT_PASSWORD = "feroxd"            # root, on the console and over SSH
FEROXD_PASSWORD = "admin"           # administrator of the Feroxd web interface
HOSTNAME = {"server": "server", "ts219": "nas"}
WEB_PORT = 8090                     # on this computer; goes to Feroxd (port 8080 in the machine)
WEB_INNER_PORT = WEB_PORT + 10000   # where QEMU itself listens; WEB_PORT is a small relay in front of it (see Relay)
SSH_PORT = 2222                     # on this computer; goes to SSH (port 22 in the machine)
CONTROL_PORT = WEB_PORT + 10001     # QEMU's control socket (QMP), only on 127.0.0.1: stop asks the machine to shut down there
STOP_TIMEOUT = 90                   # seconds the machine gets to shut down properly before it is stopped at once
DEBIAN_SUITE = "bookworm"
DEBIAN_MIRROR = "http://deb.debian.org/debian"
ALPINE = "http://dl-cdn.alpinelinux.org/alpine/latest-stable"   # the tools of the helper machine come from here
BUILD_TIMEOUT_MINUTES = 240

# What each profile looks like.
PROFILES = {
    "server": {
        "arch": "host", "layout": "root", "disk_mb": 3072, "system_mb": 2048, "ram_mb": 1024,
        "uuid": "7d2c91a4:5be0f6d3:92c4a1f8:03b7e65a", "md_meta": "1.2",
        "extra_packages": "samba smbclient smartmontools quota fdisk",   # the software Feroxd drives, with no share, no user and no volume made
    },
    "ts219": {
        "arch": "armhf", "layout": "subdir", "disk_mb": 2048, "system_mb": 0, "ram_mb": 512,
        "uuid": "a5343cc1:2f6a5345:b5692897:c33288cd",   # the RAID array of the real NAS
        "md_meta": "0.90", "extra_packages": "samba smbclient smartmontools fdisk",
    },
}

# What each processor family needs.
ARCHES = {
    "x86_64": {
        "deb": "amd64", "kernel_pkg": "linux-image-amd64", "alpine": "x86_64", "qemu": "qemu-system-x86_64",
        "rust": "x86_64-unknown-linux-musl", "console": "ttyS0", "machine": ["-M", "q35", "-cpu", "max"],
    },
    "aarch64": {
        "deb": "arm64", "kernel_pkg": "linux-image-arm64", "alpine": "aarch64", "qemu": "qemu-system-aarch64",
        "rust": "aarch64-unknown-linux-musl", "console": "ttyAMA0", "machine": ["-M", "virt", "-cpu", "max"],
    },
    "armhf": {
        "deb": "armhf", "kernel_pkg": "linux-image-armmp", "alpine": "armv7", "qemu": "qemu-system-arm",
        "rust": "armv5te-unknown-linux-musleabi", "console": "ttyAMA0",
        "machine": ["-M", "virt,highmem=off", "-cpu", "cortex-a15"],
    },
}

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
BUILD = HERE / "build"
CACHE = BUILD / "cache"

# Kernel modules the helper machine needs (loaded by hand, in dependency order): virtual disk and network,
# software RAID, and the ext4 file system.
HELPER_MODULES = ("virtio_pci", "virtio_blk", "virtio_net", "md_mod", "raid1", "crc32c_generic", "ext4")


class Fatal(Exception):
    """An error to show to the user without a traceback."""


def host_arch():
    machine = platform.machine().lower()
    if machine in ("x86_64", "amd64"):
        return "x86_64"
    if machine in ("arm64", "aarch64"):
        return "aarch64"
    raise Fatal(
        f"The processor of this computer ({platform.machine()}) is not supported by the 'server' profile. "
        "The 'ts219' profile works on any computer: python main.py --profile ts219"
    )


class Profile:
    def __init__(self, name):
        self.name = name
        self.settings = PROFILES[name]
        self.arch = host_arch() if self.settings["arch"] == "host" else self.settings["arch"]
        self.info = ARCHES[self.arch]
        self.native = self.arch == host_arch() if self.arch != "armhf" else False
        self.dir = BUILD / name
        self.disks = self.dir / "disks"
        self.out = self.dir / "out"
        self.helper = CACHE / f"helper-{self.info['deb']}"

    @property
    def subdir(self):
        return self.settings["layout"] == "subdir"

    @property
    def member(self):  # number of the partition that is a member of the RAID array
        return "3" if self.subdir else "1"

    def accel(self):
        """Hardware acceleration when the machine has the architecture of this computer (QEMU falls back to
        software emulation if the accelerator cannot start)."""
        if not self.native:
            return []
        if sys.platform.startswith("linux"):
            return ["-accel", "kvm", "-accel", "tcg"]
        if sys.platform == "darwin":
            return ["-accel", "hvf", "-accel", "tcg"]
        if os.name == "nt":
            return ["-accel", "whpx,kernel-irqchip=off", "-accel", "tcg"]
        return []

    def machine(self):
        args = list(self.info["machine"])
        if self.arch == "aarch64" and self.native and "max" in args:
            args[args.index("max")] = "host"
        if self.arch == "x86_64" and self.native and os.name == "nt" and "max" in args:
            args[args.index("max")] = "qemu64"  # the Windows accelerator does not support every feature of "max"
        return args


# ---------------------------------------------------------------------------------------------------------------
# Finding QEMU
# ---------------------------------------------------------------------------------------------------------------
def find_tool(name, required=True):
    found = shutil.which(name)
    if not found:
        candidates = []
        if os.name == "nt":
            for var in ("ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"):
                if os.environ.get(var):
                    candidates.append(Path(os.environ[var]) / "qemu" / (name + ".exe"))
        else:
            candidates += [Path("/opt/homebrew/bin") / name, Path("/usr/local/bin") / name, Path("/usr/bin") / name]
        found = next((str(c) for c in candidates if c.is_file()), None)
    if not found and required:
        raise Fatal(
            f"{name} was not found. Install QEMU (https://www.qemu.org/download/) and make sure it is on the PATH, "
            "then run this again."
        )
    return found


# ---------------------------------------------------------------------------------------------------------------
# Downloads
# ---------------------------------------------------------------------------------------------------------------
def download(url, dest, max_age_hours=None):
    if dest.exists() and dest.stat().st_size > 0:
        if max_age_hours is None or time.time() - dest.stat().st_mtime < max_age_hours * 3600:
            return
    dest.parent.mkdir(parents=True, exist_ok=True)
    print(f"downloading {url}", flush=True)
    tmp = dest.with_suffix(dest.suffix + ".part")
    try:
        with urllib.request.urlopen(url, timeout=120) as response, open(tmp, "wb") as out:
            shutil.copyfileobj(response, out, 1 << 20)
    except OSError as e:
        tmp.unlink(missing_ok=True)
        raise Fatal(f"cannot download {url}: {e}")
    tmp.replace(dest)


def parse_packages(text):
    """The "Packages" index of a Debian mirror as {name: {field: value}}."""
    packages = {}
    for block in text.split("\n\n"):
        fields, key = {}, None
        for line in block.splitlines():
            if line.startswith((" ", "\t")):
                if key:
                    fields[key] += "\n" + line.strip()
            elif ":" in line:
                key, _, value = line.partition(":")
                key = key.strip()
                fields[key] = value.strip()
        if "Package" in fields:
            packages[fields["Package"]] = fields
    return packages


def read_deb(path):
    """The (bytes, tarfile mode) of the data archive of a .deb file."""
    data = path.read_bytes()
    if data[:8] != b"!<arch>\n":
        raise Fatal(f"{path.name} is not a Debian package")
    pos = 8
    while pos + 60 <= len(data):
        header = data[pos:pos + 60]
        name = header[:16].decode().strip().rstrip("/")
        size = int(header[48:58])
        if name.startswith("data.tar"):
            modes = {"xz": "r:xz", "gz": "r:gz", "bz2": "r:bz2"}
            suffix = name.rsplit(".", 1)[-1]
            if suffix not in modes:
                raise Fatal(f"{path.name}: the package compression .{suffix} is not supported by this script")
            return data[pos + 60:pos + 60 + size], modes[suffix]
        pos += 60 + size + (size % 2)
    raise Fatal(f"{path.name} has no data archive")


def module_name(path):
    return os.path.basename(path).split(".ko")[0].replace("-", "_")


def module_depends(data):
    """The modules a kernel module needs, from the "depends=" line in its own header."""
    start = data.find(b"depends=")
    if start < 0:
        return []
    end = data.find(b"\0", start)
    return [d.replace("-", "_") for d in data[start + 8:end].decode("ascii", "ignore").split(",") if d]


def decompress_module(name, data):
    if name.endswith(".xz"):
        return lzma.decompress(data)
    if name.endswith(".gz"):
        return gzip.decompress(data)
    if name.endswith(".zst"):
        raise Fatal("This Debian kernel compresses its modules with zstd, which this script cannot read.")
    return data


def prepare_helper_kernel(prof):
    """The Debian kernel of this architecture and the modules the helper machine needs, from the Debian package."""
    folder = prof.helper
    info_file = folder / "kernel.json"
    if info_file.is_file():
        info = json.loads(info_file.read_text())
        if info.get("wanted") == list(HELPER_MODULES) and all(
            (folder / f).is_file() for f in ["vmlinuz"] + info["modules"]
        ):
            return info
    deb_arch = prof.info["deb"]
    index = CACHE / f"Packages-{deb_arch}.xz"
    download(f"{DEBIAN_MIRROR}/dists/{DEBIAN_SUITE}/main/binary-{deb_arch}/Packages.xz", index, max_age_hours=24)
    packages = parse_packages(lzma.decompress(index.read_bytes()).decode("utf8", "replace"))
    meta = packages.get(prof.info["kernel_pkg"])
    if not meta:
        raise Fatal(f"{prof.info['kernel_pkg']} is not in the Debian index")
    real = packages.get(meta["Depends"].split(",")[0].split("|")[0].split()[0])
    if not real:
        raise Fatal("the Debian kernel package was not found in the index")
    deb = CACHE / Path(real["Filename"]).name
    download(f"{DEBIAN_MIRROR}/{real['Filename']}", deb)
    if hashlib.sha256(deb.read_bytes()).hexdigest() != real["SHA256"]:
        deb.unlink()
        raise Fatal("the downloaded kernel package is corrupt (checksum mismatch): run again")
    body, mode = read_deb(deb)

    version, vmlinuz, raw_modules = None, None, {}
    with tarfile.open(fileobj=io.BytesIO(body), mode=mode) as tar:
        for member in tar:
            name = member.name.removeprefix("./")
            if name.startswith("boot/vmlinuz-"):
                version = name.split("vmlinuz-", 1)[1]
                vmlinuz = tar.extractfile(member).read()
            elif name.startswith("lib/modules/") and ".ko" in name and member.isreg():
                raw_modules[name] = tar.extractfile(member).read()
    if not (vmlinuz and version and raw_modules):
        raise Fatal("the Debian kernel package does not have the expected content")
    by_name = {module_name(path): path for path in raw_modules}

    ordered, seen = [], set()

    def visit(name):
        if name in seen or name not in by_name:  # a module built into the kernel has no file: nothing to load
            return
        seen.add(name)
        data = decompress_module(by_name[name], raw_modules[by_name[name]])
        for dep in module_depends(data):
            visit(dep)
        ordered.append((name, data))

    for wanted in HELPER_MODULES:
        visit(wanted)

    shutil.rmtree(folder, ignore_errors=True)
    (folder / "modules").mkdir(parents=True)
    (folder / "vmlinuz").write_bytes(vmlinuz)
    files = []
    for i, (name, data) in enumerate(ordered):
        rel = f"modules/{i:02d}-{name}.ko"
        (folder / rel).write_bytes(data)
        files.append(rel)
    info = {"version": version, "modules": files, "wanted": list(HELPER_MODULES)}
    info_file.write_text(json.dumps(info))
    return info


def prepare_minirootfs(prof):
    alpine_arch = prof.info["alpine"]
    listing = CACHE / f"latest-releases-{alpine_arch}.yaml"
    download(f"{ALPINE}/releases/{alpine_arch}/latest-releases.yaml", listing, max_age_hours=24)
    match = re.search(rf"alpine-minirootfs-[0-9.]+-{alpine_arch}\.tar\.gz", listing.read_text())
    if not match:
        raise Fatal("the Alpine minimal root file system was not found in its release list")
    path = CACHE / match.group(0)
    download(f"{ALPINE}/releases/{alpine_arch}/{match.group(0)}", path)
    return path


def find_feroxd(explicit, rust_target):
    """The Feroxd program for the machine: the given file, or built from this repository."""
    if explicit:
        path = Path(explicit)
        if not path.is_file():
            raise Fatal(f"{path} does not exist")
        return path
    binary = REPO / "target" / rust_target / "release" / "feroxd"
    cargo = shutil.which("cargo")
    if cargo:
        print(f"building Feroxd for {rust_target} ...", flush=True)
        if shutil.which("rustup"):
            subprocess.run(["rustup", "target", "add", rust_target], check=False, stdout=subprocess.DEVNULL)
        if subprocess.run([cargo, "build", "--release", "--target", rust_target], cwd=REPO).returncode != 0:
            raise Fatal("building Feroxd failed")
    if not binary.is_file():
        raise Fatal(
            f"The Feroxd program for this machine was not found ({binary}).\n"
            "Install Rust (https://rustup.rs) so it can be built, or give the file with --feroxd PATH."
        )
    return binary


# ---------------------------------------------------------------------------------------------------------------
# The helper machine: Alpine's tools on top of the Debian kernel, started from memory (an "initramfs")
# ---------------------------------------------------------------------------------------------------------------
INIT_SCRIPT = r"""#!/bin/sh
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
mkdir -p /dev/pts && mount -t devpts devpts /dev/pts
for m in /lib/modules/helper/*.ko; do insmod "$m" || echo "TS219> could not load $m"; done
ip link set lo up
i=0; while [ ! -d /sys/class/net/eth0 ] && [ $i -lt 20 ]; do sleep 1; i=$((i+1)); done
ip link set eth0 up
ip addr add 10.0.2.15/24 dev eth0
ip route add default via 10.0.2.2
printf 'nameserver 10.0.2.3\nnameserver 1.1.1.1\nnameserver 8.8.8.8\n' > /etc/resolv.conf
printf '@ALPINE@/main\n@ALPINE@/community\n' > /etc/apk/repositories
sh /build.sh
sync
poweroff -f
"""

# Runs inside the helper machine, never on your computer. Lines between "#IF name" and "#END" are kept only for
# the profiles whose layout is "name".
GUEST_SCRIPT = r"""#!/bin/sh
# Builds the disks of the virtual machine.
exec >/dev/console 2>&1
HOST=@HOST@
OK=0
say() { echo "TS219> $*"; }
finish() {
  if [ "$OK" = 1 ]; then echo "TS219-BUILD-DONE"; else echo "TS219-BUILD-FAILED"; fi
  sync; sleep 2; poweroff -f
}
trap finish EXIT
set -e
STOP="@STOP@"
stop_if() { if [ "$STOP" = "$1" ]; then say "stopping after $1 as requested"; OK=1; exit 0; fi; }
M=@MEMBER@

say "stage packages"
i=0; until ping -c1 -W2 10.0.2.2 >/dev/null 2>&1; do i=$((i+1)); [ $i -gt 60 ] && { say "no network"; exit 1; }; sleep 1; done
say "network: $(ip -4 -o addr show eth0 | cut -c1-80)"
say "dns: $(nslookup dl-cdn.alpinelinux.org 2>&1 | tr '\n' ' ' | cut -c1-200)"
i=0; until apk update >/dev/null 2>&1; do i=$((i+1)); [ $i -gt 10 ] && { say "the package index cannot be downloaded"; exit 1; }; sleep 3; done
apk add --no-progress mdadm e2fsprogs sfdisk debootstrap xz curl tar binutils
stop_if packages

if [ "@RESUME@" = 1 ]; then
say "resuming: assembling the existing RAID array"
i=0; while [ ! -b /dev/vdb$M ] && [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done
mdadm --assemble /dev/md0 /dev/vda$M /dev/vdb$M
mkdir -p /mnt && mount /dev/md0 /mnt
else
say "stage disks"
i=0; while [ ! -b /dev/vdb ] && [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done
[ -b /dev/vda ] && [ -b /dev/vdb ] || { say "the two virtual disks are missing"; exit 1; }
#IF subdir
# like the real NAS: two small partitions, then the big one that holds the RAID member
for d in vda vdb; do printf 'label: dos\n,2048,83\n,2048,83\n,,83\n' | sfdisk -q /dev/$d; done
#END
#IF root
# one RAID partition per disk; the rest of each disk stays free
for d in vda vdb; do printf 'label: dos\n,@SYSTEM_MB@M,fd\n' | sfdisk -q /dev/$d; done
#END
mdev -s 2>/dev/null || true
i=0; while [ ! -b /dev/vdb$M ] && [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done
[ -b /dev/vda$M ] && [ -b /dev/vdb$M ] || { say "the partitions did not appear"; exit 1; }
stop_if disks

say "stage raid"
# both disks are brand new (all zeros), so there is nothing to synchronise
mdadm --create /dev/md0 --run --assume-clean --metadata=@MDMETA@ --level=1 --raid-devices=2 --uuid=@UUID@ /dev/vda$M /dev/vdb$M
mdadm --detail /dev/md0 | head -12
mkfs.ext4 -q -L nasvol /dev/md0
mkdir -p /mnt && mount /dev/md0 /mnt
stop_if raid
fi

say "stage debian (Debian is downloaded and installed on the virtual disks)"
C=@ROOTDIR@
if [ ! -f @MARKER@ ]; then
  mkdir -p $C
  debootstrap --arch=@ARCH@ --variant=minbase --no-check-gpg \
    --include=gpgv,debian-archive-keyring,systemd-sysv,udev,dbus,kmod,iproute2,openssh-server,mdadm,initramfs-tools,busybox,e2fsprogs,ca-certificates,iputils-ping,procps,less,nano \
    @SUITE@ $C @MIRROR@
  touch @MARKER@
else
  say "Debian is already installed on the disks: skipping"
fi
stop_if debian

say "stage configure"
echo @HOSTNAME@ > $C/etc/hostname
printf '127.0.0.1 localhost\n127.0.1.1 @HOSTNAME@\n' > $C/etc/hosts
printf 'deb @MIRROR@ @SUITE@ main\ndeb @MIRROR@ @SUITE@-updates main\ndeb http://security.debian.org/debian-security @SUITE@-security main\n' > $C/etc/apt/sources.list
printf 'APT::Install-Recommends "false";\nAPT::Sandbox::User "root";\n' > $C/etc/apt/apt.conf.d/99test
cp /etc/resolv.conf $C/etc/resolv.conf
#IF subdir
# the volume md0 is also visible as /media/md0, like on the real NAS
printf '/dev/md0 /media/md0 ext4 noatime,nofail 0 0\n' > $C/etc/fstab
mkdir -p $C/media/md0
#END
#IF root
printf '/dev/md0 / ext4 errors=remount-ro 0 1\n' > $C/etc/fstab
#END
mkdir -p $C/etc/systemd/network $C/etc/ssh/sshd_config.d
printf '[Match]\nName=eth0\n\n[Network]\nDHCP=ipv4\n' > $C/etc/systemd/network/10-eth0.network
printf 'PermitRootLogin yes\n' > $C/etc/ssh/sshd_config.d/10-test.conf
mount -t proc proc $C/proc
mount -t sysfs sys $C/sys
mount --bind /dev $C/dev
mount -t devpts devpts $C/dev/pts
echo 'root:@ROOTPW@' | chroot $C chpasswd
chroot $C systemctl enable systemd-networkd ssh

# the initramfs must assemble md0 by its UUID
mkdir -p $C/etc/initramfs-tools/conf.d
echo 'BOOT_DEGRADED=true' > $C/etc/initramfs-tools/conf.d/mdadm-degraded
printf 'MAILADDR root\nHOMEHOST <ignore>\nAUTO -all\nARRAY /dev/md0 metadata=@MDMETA@ UUID=@UUID@\n' > $C/etc/mdadm/mdadm.conf
#IF subdir
# use the "debian" directory of the volume as the root (as on the real NAS)
sed -i 's/^MODULES=.*/MODULES=list/; s/^COMPRESS=.*/COMPRESS=gzip/' $C/etc/initramfs-tools/initramfs.conf
printf 'virtio\nvirtio_ring\nvirtio_mmio\nvirtio_pci\nvirtio_blk\nvirtio_net\nmd_mod\nraid1\next4\njbd2\nmbcache\ncrc16\ncrc32c_generic\n' > $C/etc/initramfs-tools/modules
mkdir -p $C/etc/initramfs-tools/scripts/local-bottom
cat > $C/etc/initramfs-tools/scripts/local-bottom/ts219-subroot <<'SUBROOT'
#!/bin/sh
# After the RAID volume is mounted: if it contains /debian, that directory becomes the root and the whole
# volume is moved to /media/md0 (this is how the real NAS runs Debian next to its data).
PREREQ=""
prereqs() { echo "$PREREQ"; }
case "$1" in prereqs) prereqs; exit 0 ;; esac
if [ -d "${rootmnt}/debian/etc" ]; then
	mkdir -p /mnt/md0root
	mount -n -o move "${rootmnt}" /mnt/md0root
	mount -n --bind /mnt/md0root/debian "${rootmnt}"
	mkdir -p "${rootmnt}/media/md0"
	mount -n --move /mnt/md0root "${rootmnt}/media/md0" || mount -n -o move /mnt/md0root "${rootmnt}/media/md0"
fi
exit 0
SUBROOT
chmod 755 $C/etc/initramfs-tools/scripts/local-bottom/ts219-subroot
#END

say "stage kernel"
APT="chroot $C env DEBIAN_FRONTEND=noninteractive apt-get"
# a service must not start while the system is being built
printf '#!/bin/sh\nexit 101\n' > $C/usr/sbin/policy-rc.d
chmod 755 $C/usr/sbin/policy-rc.d
# the minimal system cannot check signatures until gpgv is there
$APT -o Acquire::AllowInsecureRepositories=true update || true
$APT install -y --no-install-recommends --allow-unauthenticated gpgv debian-archive-keyring
$APT update
$APT install -y --no-install-recommends @KERNELPKG@
K=$(ls $C/boot/vmlinuz-* | tail -1)
R=$(ls $C/boot/initrd.img-* | tail -1)
say "kernel $K"
curl -sf -T "$K" "$HOST/upload/vmlinuz"
curl -sf -T "$R" "$HOST/upload/initrd.img"
stop_if kernel

say "stage packages of the machine"
EXTRA="@EXTRA@"
[ -n "$EXTRA" ] && $APT install -y --no-install-recommends $EXTRA

say "stage feroxd"
mkdir -p $C/usr/local/bin $C/etc/feroxd $C/var/log/feroxd
curl -sf -o $C/usr/local/bin/feroxd "$HOST/feroxd"
chmod 755 $C/usr/local/bin/feroxd
printf 'bind = "0.0.0.0:8080"\n' > $C/etc/feroxd/config.toml
echo '@FEROXDPW@' | chroot $C /usr/local/bin/feroxd --config /etc/feroxd/config.toml set-password
cat > $C/etc/systemd/system/feroxd.service <<'UNIT'
[Unit]
Description=Feroxd NAS interface
After=network.target

[Service]
ExecStart=/usr/local/bin/feroxd --config /etc/feroxd/config.toml run
ExecReload=/bin/kill -HUP $MAINPID
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
UNIT
chroot $C systemctl enable feroxd
#IF subdir
# some user data beside the system, like on the real NAS
mkdir -p /mnt/Share /mnt/Public /mnt/Maman
echo "existing data" > /mnt/Share/test.txt
echo "hello from the Public share" > /mnt/Public/hello.txt
#END

say "stage finish"
rm -f $C/usr/sbin/policy-rc.d
# debootstrap and this script may both have mounted the same place: unmount each one until nothing is left
for m in dev/pts dev sys proc; do
  while grep -q " $C/$m " /proc/mounts; do umount $C/$m || break; done
done
# stop what the installation left running inside the new system (a key agent started by apt, for example)
for p in /proc/[0-9]*; do
  for l in root cwd exe $p/fd/*; do
    case "$l" in /proc/*) t="$(readlink $l 2>/dev/null || true)";; *) t="$(readlink $p/$l 2>/dev/null || true)";; esac
    case "$t" in /mnt/*|/mnt) kill -9 "${p#/proc/}" 2>/dev/null || true;; esac
  done
done
sync
for i in 1 2 3 4 5 6; do
  umount /mnt && break
  echo "--- /mnt is busy (try $i): mounts below it, then the processes that use it"
  grep ' /mnt' /proc/mounts || true
  for p in /proc/[0-9]*; do
    if ls -l $p/root $p/cwd $p/exe $p/fd 2>/dev/null | grep -q ' /mnt'; then echo "holder: ${p#/proc/} $(cat $p/comm 2>/dev/null)"; fi
    if grep -q ' /mnt/' $p/maps 2>/dev/null; then echo "mapped: ${p#/proc/} $(cat $p/comm 2>/dev/null)"; fi
  done
  umount -R /mnt 2>/dev/null && break
  sleep 3
done
mdadm --stop /dev/md0
OK=1
"""


def select_layout(text, layout):
    out, keep = [], True
    for line in text.splitlines(keepends=True):
        stripped = line.strip()
        if stripped.startswith("#IF "):
            keep = stripped[4:].strip() == layout
        elif stripped == "#END":
            keep = True
        elif keep:
            out.append(line)
    return "".join(out)


def fill(template, prof, host, stop_after, resume):
    s = prof.settings
    values = {
        "HOST": host, "STOP": stop_after or "", "RESUME": "1" if resume else "0", "UUID": s["uuid"],
        "MDMETA": s["md_meta"], "ARCH": prof.info["deb"], "SUITE": DEBIAN_SUITE, "MIRROR": DEBIAN_MIRROR,
        "HOSTNAME": HOSTNAME[prof.name], "ROOTPW": ROOT_PASSWORD, "FEROXDPW": FEROXD_PASSWORD, "ALPINE": ALPINE,
        "MEMBER": prof.member, "SYSTEM_MB": str(s["system_mb"]), "KERNELPKG": prof.info["kernel_pkg"],
        "EXTRA": s["extra_packages"], "ROOTDIR": "/mnt/debian" if prof.subdir else "/mnt",
        # kept outside the system directory when the system has its own directory, inside /var/lib otherwise
        "MARKER": "/mnt/.debian-installed" if prof.subdir else "/mnt/var/lib/.test-vm-installed",
    }
    text = select_layout(template, s["layout"])
    for key, value in values.items():
        text = text.replace(f"@{key}@", value)
    return text


class Cpio:
    """A minimal writer of the "newc" archive format that Linux unpacks as an initramfs."""

    def __init__(self):
        self.blob = bytearray()
        self.names = set()

    def add(self, name, mode, data=b"", rdev=(0, 0)):
        if name in self.names:
            return
        self.names.add(name)
        encoded = name.encode() + b"\0"
        header = b"070701" + b"".join(
            b"%08X" % v for v in (0, mode, 0, 0, 1, 0, len(data), 0, 0, rdev[0], rdev[1], len(encoded), 0)
        )
        header += encoded
        header += b"\0" * (-len(header) % 4)
        header += data
        header += b"\0" * (-len(data) % 4)
        self.blob += header

    def parents(self, name):
        parts = name.split("/")[:-1]
        for i in range(1, len(parts) + 1):
            self.add("/".join(parts[:i]), 0o040755)

    def finish(self):
        self.add("TRAILER!!!", 0)
        return bytes(self.blob)


def make_helper_initramfs(prof, host, stop_after, kernel_info, minirootfs, resume):
    cpio = Cpio()
    cpio.add("dev", 0o040755)
    cpio.add("dev/console", 0o020600, rdev=(5, 1))
    cpio.add("dev/null", 0o020666, rdev=(1, 3))
    cpio.add("init", 0o100755, fill(INIT_SCRIPT, prof, host, stop_after, resume).encode())
    cpio.add("build.sh", 0o100755, fill(GUEST_SCRIPT, prof, host, stop_after, resume).encode())
    with tarfile.open(minirootfs, "r:gz") as tar:
        for member in tar:
            name = member.name.removeprefix("./")
            if name in ("", "."):
                continue
            if member.isdir():
                cpio.add(name, 0o040000 | (member.mode & 0o7777))
            elif member.issym():
                cpio.parents(name)
                cpio.add(name, 0o120777, member.linkname.encode())
            elif member.isreg() or member.islnk():
                source = tar.extractfile(member)
                if source is None:
                    continue
                cpio.parents(name)
                cpio.add(name, 0o100000 | (member.mode & 0o7777), source.read())
    cpio.parents("lib/modules/helper/x")
    for rel in kernel_info["modules"]:
        base = os.path.basename(rel)
        cpio.add(f"lib/modules/helper/{base}", 0o100644, (prof.helper / rel).read_bytes())
    path = prof.dir / "helper-initramfs.gz"
    prof.dir.mkdir(parents=True, exist_ok=True)
    path.write_bytes(gzip.compress(cpio.finish(), 6))
    return path


# ---------------------------------------------------------------------------------------------------------------
# A small web server the helper machine talks to (it is reachable from the machine as http://10.0.2.2:PORT)
# ---------------------------------------------------------------------------------------------------------------
def start_server(files, out):
    """Serves the given {url_path: Path} and accepts uploads to /upload/<name> into the folder `out`."""
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            item = files.get(self.path)
            if item is None:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Length", str(item.stat().st_size))
            self.end_headers()
            with open(item, "rb") as f:
                shutil.copyfileobj(f, self.wfile, 1 << 20)

        def do_PUT(self):
            name = self.path.removeprefix("/upload/")
            if name not in ("vmlinuz", "initrd.img"):
                self.send_error(403)
                return
            out.mkdir(parents=True, exist_ok=True)
            remaining = int(self.headers.get("Content-Length", "0"))
            tmp = out / (name + ".part")
            with open(tmp, "wb") as f:
                while remaining > 0:
                    chunk = self.rfile.read(min(1 << 20, remaining))
                    if not chunk:
                        break
                    f.write(chunk)
                    remaining -= len(chunk)
            if remaining:
                tmp.unlink(missing_ok=True)
                self.send_error(400)
                return
            tmp.replace(out / name)
            self.send_response(200)
            self.send_header("Content-Length", "0")
            self.end_headers()

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


# ---------------------------------------------------------------------------------------------------------------
# Building
# ---------------------------------------------------------------------------------------------------------------
def create_disk(path, size_mb, qemu_img):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.unlink(missing_ok=True)
    if qemu_img:
        subprocess.run([qemu_img, "create", "-q", "-f", "qcow2", str(path), f"{size_mb}M"], check=True)
    else:
        with open(path, "wb") as f:  # a sparse raw file (the machine is told the format below)
            f.truncate(size_mb * 1024 * 1024)


def disk_format(path):
    with open(path, "rb") as f:
        return "qcow2" if f.read(4) == b"QFI\xfb" else "raw"


def drive(path):
    return ["-drive", f"file={path},if=virtio,format={disk_format(path)}"]


def is_built(prof):
    return all(p.is_file() for p in (prof.out / "vmlinuz", prof.out / "initrd.img", prof.disks / "disk1.img", prof.disks / "disk2.img"))


def build(prof, args):
    qemu = find_tool(prof.info["qemu"])
    qemu_img = find_tool("qemu-img", required=False)
    if is_built(prof) and not args.force and not args.stop_after and not args.resume:
        print(f"The '{prof.name}' machine is already built (use --force to build it again).")
        return
    feroxd = find_feroxd(args.feroxd, prof.info["rust"])
    kernel = prepare_helper_kernel(prof)
    minirootfs = prepare_minirootfs(prof)

    if args.resume:
        if not (prof.disks / "disk1.img").is_file() or not (prof.disks / "disk2.img").is_file():
            raise Fatal("There is nothing to resume: build once first.")
        shutil.rmtree(prof.out, ignore_errors=True)
    else:
        for path in (prof.out, prof.disks):
            shutil.rmtree(path, ignore_errors=True)
        create_disk(prof.disks / "disk1.img", prof.settings["disk_mb"], qemu_img)
        create_disk(prof.disks / "disk2.img", prof.settings["disk_mb"], qemu_img)

    server = start_server({"/feroxd": feroxd}, prof.out)
    host = f"http://10.0.2.2:{server.server_address[1]}"
    initramfs = make_helper_initramfs(prof, host, args.stop_after, kernel, minirootfs, args.resume)

    cmd = [
        qemu, *prof.machine(), *prof.accel(), "-smp", str(min(4, os.cpu_count() or 1)), "-m", "1024",
        "-display", "none", "-monitor", "none", "-serial", "stdio", "-no-reboot",
        "-kernel", str(prof.helper / "vmlinuz"), "-initrd", str(initramfs),
        "-append", f"console={prof.info['console']} rdinit=/init loglevel=4 panic=-1",
        *drive(prof.disks / "disk1.img"), *drive(prof.disks / "disk2.img"),
        "-netdev", "user,id=n0", "-device", "virtio-net-pci,netdev=n0,romfile=",
    ]
    log_path = prof.dir / "build.log"
    print(f"Building the '{prof.name}' machine (full log: {log_path}).")
    print("Debian is installed on the virtual disks by a helper machine. Leave it running.")
    state = {"last": "", "result": None}
    process = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    def read_output():
        with open(log_path, "wb") as log:
            for raw in process.stdout:
                log.write(raw)
                log.flush()
                line = raw.decode("utf-8", "replace").rstrip()
                if line:
                    state["last"] = line
                if "TS219-BUILD-DONE" in line:
                    state["result"] = "done"
                elif "TS219-BUILD-FAILED" in line:
                    state["result"] = "failed"
                if "TS219>" in line:
                    print(line[line.index("TS219>"):], flush=True)

    reader = threading.Thread(target=read_output, daemon=True)
    reader.start()
    started = time.time()
    try:
        last_report = started
        while process.poll() is None:
            time.sleep(1)
            now = time.time()
            if now - started > BUILD_TIMEOUT_MINUTES * 60:
                raise Fatal(f"The build did not finish within {BUILD_TIMEOUT_MINUTES} minutes.")
            if now - last_report > 60:
                last_report = now
                print(f"  ... {int((now - started) // 60)} min, last message: {state['last'][:100]}", flush=True)
    except KeyboardInterrupt:
        process.kill()
        raise Fatal("Stopped. The disks are incomplete: build again with --force.")
    finally:
        if process.poll() is None:
            process.kill()
        reader.join(timeout=5)
        server.shutdown()

    if state["result"] != "done":
        raise Fatal(f"The build failed. See {log_path} (the last lines show what went wrong).")
    if args.stop_after:
        print(f"Stopped after the stage '{args.stop_after}' as requested (the disks are not complete).")
        return
    if not (prof.out / "vmlinuz").is_file() or not (prof.out / "initrd.img").is_file():
        raise Fatal("The kernel was not received from the helper machine.")
    (prof.dir / "manifest.json").write_text(
        json.dumps({"built": time.strftime("%Y-%m-%d %H:%M:%S"), "profile": prof.name, "arch": prof.arch})
    )
    print(f"Done in {int((time.time() - started) // 60)} minutes. Start it with: python main.py run")


# ---------------------------------------------------------------------------------------------------------------
# Running
# ---------------------------------------------------------------------------------------------------------------
def port_is_free(port):
    with socket.socket() as s:
        if os.name != "nt":
            # connections that just closed (TIME_WAIT) do not hold the port; on Windows this option would instead let
            # two programs share a port, so it is left off there
            s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            s.bind(("127.0.0.1", port))
        except OSError:
            return False
        return True


class Relay(threading.Thread):
    """Listens on `port` and passes every connection to QEMU's own forwarding port.

    QEMU's forwarding port refuses connections that arrive together (a browser loading the many small files of the
    interface opens a dozen at once), which broke the page at random. This relay accepts them all and connects to QEMU
    one by one, trying again when it is refused.
    """

    def __init__(self, port, target):
        super().__init__(daemon=True)
        self.target = target
        self.server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.server.bind(("127.0.0.1", port))
        self.server.listen(256)

    def run(self):
        while True:
            try:
                client, _ = self.server.accept()
            except OSError:
                return
            threading.Thread(target=self.handle, args=(client,), daemon=True).start()

    def handle(self, client):
        upstream = None
        for _ in range(150):
            try:
                upstream = socket.create_connection(("127.0.0.1", self.target), timeout=5)
                break
            except OSError:
                time.sleep(0.02)
        if upstream is None:
            client.close()
            return
        upstream.settimeout(None)
        client.settimeout(None)
        threading.Thread(target=self.pump, args=(client, upstream), daemon=True).start()
        self.pump(upstream, client)

    @staticmethod
    def pump(source, sink):
        try:
            while True:
                data = source.recv(65536)
                if not data:
                    break
                sink.sendall(data)
        except OSError:
            pass
        finally:
            for sock in (source, sink):
                try:
                    sock.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
                sock.close()

    def stop(self):
        self.server.close()


def qemu_command(prof, spare, console_log=None):
    """The QEMU command line. Without `console_log`, the console is this terminal; with it, the console goes to that
    file and the machine needs no terminal (to run in the background)."""
    qemu = find_tool(prof.info["qemu"])
    cmd = [qemu, *prof.machine(), *prof.accel(), "-smp", str(min(2, os.cpu_count() or 1)), "-m", str(prof.settings["ram_mb"])]
    if console_log is None:
        cmd += ["-nographic"]
    else:
        cmd += ["-display", "none", "-monitor", "none", "-serial", f"file:{console_log}"]
    cmd += [
        "-no-reboot",
        "-qmp", f"tcp:127.0.0.1:{CONTROL_PORT},server=on,wait=off",
        "-kernel", str(prof.out / "vmlinuz"), "-initrd", str(prof.out / "initrd.img"),
        "-append", f"console={prof.info['console']} root=/dev/md0 rootfstype=ext4 rw rootwait net.ifnames=0",
        *drive(prof.disks / "disk1.img"), *drive(prof.disks / "disk2.img"),
    ]
    if spare:
        path = prof.disks / "spare.img"
        if not path.exists():
            create_disk(path, 512, find_tool("qemu-img", required=False))
        cmd += drive(path)
    cmd += [
        "-netdev", f"user,id=n0,hostfwd=tcp:127.0.0.1:{WEB_INNER_PORT}-:8080,hostfwd=tcp:127.0.0.1:{SSH_PORT}-:22",
        "-device", "virtio-net-pci,netdev=n0,romfile=",
    ]
    return cmd


def check_can_start(prof):
    if not is_built(prof):
        raise Fatal(f"The '{prof.name}' machine is not built yet: run  python main.py build")
    if control() is not None:
        raise Fatal("A machine is already running (python main.py status). Stop it first: python main.py stop")
    ports = ((WEB_PORT, "the web interface"), (WEB_INNER_PORT, "the web interface (inside)"), (SSH_PORT, "SSH"), (CONTROL_PORT, "the control of QEMU"))
    for port, what in ports:
        if not port_is_free(port):
            raise Fatal(f"Port {port} ({what}) is already used on this computer. Change it at the top of main.py.")


def where(prof):
    return f"""  Feroxd interface and API   http://127.0.0.1:{WEB_PORT}       user: admin   password: {FEROXD_PASSWORD}
  SSH                        ssh -p {SSH_PORT} root@127.0.0.1    password: {ROOT_PASSWORD}"""


def run(prof, args):
    check_can_start(prof)
    cmd = qemu_command(prof, args.spare)
    print(f"""
Virtual machine '{prof.name}' starting (the interface answers within a minute or two).

{where(prof)}
  Console                    this terminal (log in as root with the same password)

  Two disks of {prof.settings['disk_mb']} MB in a RAID 1 array hold the system; stop the machine with Ctrl+C here
  (or python main.py stop from another terminal).
""")
    relay = Relay(WEB_PORT, WEB_INNER_PORT)
    relay.start()
    try:
        subprocess.run(cmd)
    except KeyboardInterrupt:
        pass
    finally:
        relay.stop()


# ---------------------------------------------------------------------------------------------------------------
# In the background: start, stop, restart, status
# ---------------------------------------------------------------------------------------------------------------
class Control:
    """A connection to QEMU's control socket (QMP: one JSON object per line)."""

    def __init__(self, sock):
        self.sock = sock
        self.file = sock.makefile("rwb")
        self.file.readline()  # the greeting
        self.call("qmp_capabilities")

    def call(self, command, **arguments):
        message = {"execute": command}
        if arguments:
            message["arguments"] = arguments
        self.file.write(json.dumps(message).encode() + b"\n")
        self.file.flush()
        while True:
            line = self.file.readline()
            if not line:
                raise OSError("QEMU closed the control socket")
            answer = json.loads(line)
            if "return" in answer or "error" in answer:  # events ("event": ...) are skipped
                return answer

    def close(self):
        for thing in (self.file, self.sock):
            try:
                thing.close()
            except OSError:
                pass


def control():
    """The control socket of the running machine, or None when no machine runs."""
    try:
        sock = socket.create_connection(("127.0.0.1", CONTROL_PORT), timeout=3)
    except OSError:
        return None
    try:
        return Control(sock)
    except (OSError, ValueError):
        sock.close()
        return None


def state_file(prof):
    return prof.dir / "running.json"


def running_profile():
    """The profile of the machine started in the background, from its state file (None if unknown)."""
    for name in PROFILES:
        path = BUILD / name / "running.json"
        if path.exists():
            try:
                return name, json.loads(path.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                continue
    return None, {}


def web_answers():
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{WEB_PORT}/api/health", timeout=3) as response:
            return response.status == 200
    except OSError:
        return False


def serve(prof, args):
    """What `start` runs, detached: QEMU with its console in a file, and the relay in front of the web port. Ends
    when QEMU ends."""
    console = prof.dir / "console.log"
    cmd = qemu_command(prof, args.spare, console_log=console)
    relay = Relay(WEB_PORT, WEB_INNER_PORT)
    relay.start()
    state = state_file(prof)
    try:
        process = subprocess.Popen(cmd, stdin=subprocess.DEVNULL)
        state.write_text(json.dumps({"profile": prof.name, "spare": args.spare, "started": int(time.time()), "qemu_pid": process.pid}), encoding="utf-8")
        process.wait()
    finally:
        relay.stop()
        try:
            state.unlink()
        except OSError:
            pass


def start(prof, args):
    check_can_start(prof)
    prof.dir.mkdir(parents=True, exist_ok=True)
    log = open(prof.dir / "background.log", "wb")
    command = [sys.executable, str(Path(__file__).resolve()), "--profile", prof.name, "_serve"] + (["--spare"] if args.spare else [])
    options = {"stdin": subprocess.DEVNULL, "stdout": log, "stderr": subprocess.STDOUT, "cwd": str(HERE)}
    if os.name == "nt":
        options["creationflags"] = subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP | subprocess.CREATE_NO_WINDOW
    else:
        options["start_new_session"] = True  # not stopped with the terminal, nor by its Ctrl+C
    subprocess.Popen(command, **options)
    log.close()
    print(f"Virtual machine '{prof.name}' starting in the background", end="", flush=True)
    begun = time.time()
    deadline = begun + (600 if not prof.native else 180)
    while time.time() < deadline:
        if web_answers():
            print(" - ready.\n")
            print(where(prof))
            print(f"\n  Console log: {prof.dir / 'console.log'}\n  Stop it with: python main.py stop")
            return
        # QEMU holds its control socket within a few seconds; if it does not, it did not start
        if time.time() - begun > 15:
            c = control()
            if c is None:
                tail = (prof.dir / "background.log").read_text(encoding="utf-8", errors="replace")[-1500:]
                raise Fatal(f"\nThe machine did not start. End of {prof.dir / 'background.log'}:\n{tail}")
            c.close()
        print(".", end="", flush=True)
        time.sleep(2)
    print("\nThe machine was started but its interface does not answer yet. "
          f"See {prof.dir / 'console.log'} and {prof.dir / 'background.log'}.")


def wait_gone(seconds):
    deadline = time.time() + seconds
    while time.time() < deadline:
        c = control()
        if c is None:
            return True
        c.close()
        time.sleep(1)
    return False


def stop(_prof, args):
    c = control()
    if c is None:
        if port_is_free(WEB_PORT) and port_is_free(SSH_PORT):
            print("No machine is running.")
            return
        raise Fatal("Something holds the ports of the machine but QEMU's control does not answer: a machine started "
                    "by an older main.py? Stop it with Ctrl+C in its terminal, or end its qemu process.")
    name, _ = running_profile()
    label = f"'{name}' " if name else ""
    if not args.force:
        print(f"Shutting the machine {label}down properly", end="", flush=True)
        try:
            c.call("system_powerdown")  # the power button: the system inside shuts down cleanly
        except OSError:
            pass
        c.close()
        deadline = time.time() + STOP_TIMEOUT
        while time.time() < deadline:
            if wait_gone(2):
                print(" - stopped.")
                wait_ports_free()
                return
            print(".", end="", flush=True)
        print(f"\nIt did not stop within {STOP_TIMEOUT} s: stopping it at once.")
        c = control()
        if c is None:
            return
    try:
        c.call("quit")
    except OSError:
        pass
    c.close()
    if wait_gone(15):
        print("Stopped (at once).")
        wait_ports_free()
    else:
        raise Fatal("QEMU did not stop. End its process by hand.")


def wait_ports_free():
    for _ in range(20):
        if all(port_is_free(port) for port in (WEB_PORT, WEB_INNER_PORT, SSH_PORT, CONTROL_PORT)):
            return
        time.sleep(0.5)


def restart(prof, args):
    _, state = running_profile()
    stop(prof, argparse.Namespace(force=args.force))
    if not args.spare and state.get("spare"):
        args.spare = True  # keeps the spare disk it had
    start(prof, args)


def status(prof, _args):
    c = control()
    if c is None:
        print("No machine is running.")
        return
    try:
        answer = c.call("query-status").get("return", {})
    finally:
        c.close()
    name, state = running_profile()
    since = ""
    if state.get("started"):
        minutes = int((time.time() - state["started"]) // 60)
        since = f", for {minutes // 60} h {minutes % 60:02d} min" if minutes >= 60 else f", for {minutes} min"
    how = "in the background" if name else "in a terminal (python main.py run)"
    print(f"Machine '{name or prof.name}' running {how}{since}: QEMU {answer.get('status', 'unknown')}, "
          f"interface {'answers' if web_answers() else 'does not answer yet'}.\n")
    print(where(prof))
    if name:
        print(f"\n  Console log: {BUILD / name / 'console.log'}")


def clean(prof, _args):
    shutil.rmtree(prof.dir, ignore_errors=True)
    print(f"The '{prof.name}' machine was deleted (the downloads in build/cache are kept).")


def main():
    parser = argparse.ArgumentParser(description="Virtual machines to try Feroxd on.")
    parser.add_argument("--profile", choices=sorted(PROFILES), default="server", help="the machine to use (default: server)")
    sub = parser.add_subparsers(dest="command")
    p_build = sub.add_parser("build", help="build the virtual disks")
    p_build.add_argument("--force", action="store_true", help="build again even if it is already built")
    p_build.add_argument("--feroxd", help="use this Feroxd program instead of building one from the repository")
    p_build.add_argument("--resume", action="store_true", help="keep the disks and the Debian already installed on them, redo the rest")
    p_build.add_argument("--stop-after", help=argparse.SUPPRESS)
    p_run = sub.add_parser("run", help="start the virtual machine")
    p_run.add_argument("--spare", action="store_true", help="add an empty third disk to try the disk manager")
    p_start = sub.add_parser("start", help="start the virtual machine in the background")
    p_start.add_argument("--spare", action="store_true", help="add an empty third disk to try the disk manager")
    p_stop = sub.add_parser("stop", help="shut the virtual machine down")
    p_stop.add_argument("--force", action="store_true", help="stop it at once, as if the power were cut")
    p_restart = sub.add_parser("restart", help="stop the virtual machine, then start it in the background")
    p_restart.add_argument("--spare", action="store_true", help="add an empty third disk to try the disk manager")
    p_restart.add_argument("--force", action="store_true", help="stop it at once, as if the power were cut")
    sub.add_parser("status", help="whether the virtual machine runs, and where to reach it")
    p_serve = sub.add_parser("_serve")  # what start runs in the background
    p_serve.add_argument("--spare", action="store_true")
    sub.add_parser("clean", help="delete the machine of this profile")
    args = parser.parse_args()
    try:
        prof = Profile(args.profile)
        if args.command == "build":
            build(prof, args)
        elif args.command == "run":
            run(prof, args)
        elif args.command in ("start", "stop", "restart", "status", "_serve"):
            {"start": start, "stop": stop, "restart": restart, "status": status, "_serve": serve}[args.command](prof, args)
        elif args.command == "clean":
            if control() is not None:
                raise Fatal("A machine is running: stop it first (python main.py stop).")
            clean(prof, args)
        else:  # no command: build what is missing, then run
            namespace = argparse.Namespace(force=False, resume=False, feroxd=None, stop_after=None, spare=False)
            build(prof, namespace)
            run(prof, namespace)
    except Fatal as e:
        print(f"\n{e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
