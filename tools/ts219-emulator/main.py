#!/usr/bin/env python3
"""A virtual copy of the QNAP TS-219 to try Feroxd without touching a real NAS.

It builds two virtual disks of the same size, joined in a RAID 1 array, with a Debian system on them that is
laid out like the real NAS (the system lives in the "debian" directory of the RAID volume, user data sits beside
it) and Feroxd installed as a service. Then it starts the machine in QEMU:

    Feroxd interface and API   http://127.0.0.1:8080
    SSH                        ssh -p 2222 root@127.0.0.1

Needs only Python 3.8+ (standard library) and QEMU (qemu-system-arm, plus qemu-img if you have it).
Everything it creates goes into the "build" folder next to this file, which git ignores.

    python main.py            build what is missing, then start the machine
    python main.py build      build the images (use --force to start over)
    python main.py run        start the machine
    python main.py clean      delete the build folder

The first build takes a long time (one to two hours): a small helper machine installs Debian on the virtual disks
and everything is emulated. It is done once; starting the machine afterwards takes about a minute.
"""

import argparse
import gzip
import hashlib
import http.server
import io
import json
import lzma
import os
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
# Settings. These are plain constants on purpose: this is a throw-away test machine, not a product.
# ---------------------------------------------------------------------------------------------------------------
ROOT_PASSWORD = "feroxd"            # root, on the console and over SSH
FEROXD_PASSWORD = "feroxd-test"     # administrator of the Feroxd web interface
HOSTNAME = "nas"
WEB_PORT = 8080                     # on this computer; goes to Feroxd (port 8080 in the machine)
SSH_PORT = 2222                     # on this computer; goes to SSH (port 22 in the machine)
DISK_MB = 2048                      # size of each of the two disks
RAM_MB = 512                        # like the real TS-219
MD0_UUID = "a5343cc1:2f6a5345:b5692897:c33288cd"   # the RAID array of the real NAS
DEBIAN_SUITE = "bookworm"
DEBIAN_ARCH = "armhf"               # the 32-bit ARM Debian that the emulated machine runs with its generic kernel
DEBIAN_MIRROR = "http://deb.debian.org/debian"
ALPINE = "http://dl-cdn.alpinelinux.org/alpine/latest-stable"   # the tools of the helper machine come from here
RUST_TARGET = "armv5te-unknown-linux-musleabi"                  # the processor of the real NAS (ARMv5)
BUILD_TIMEOUT_MINUTES = 180

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
BUILD = HERE / "build"
CACHE = BUILD / "cache"
DISKS = BUILD / "disks"
OUT = BUILD / "out"

# Kernel modules the helper machine needs (loaded by hand, in dependency order): virtual disk and network,
# software RAID, and the ext4 file system.
HELPER_MODULES = ("virtio_pci", "virtio_blk", "virtio_net", "md_mod", "raid1", "crc32c_generic", "ext4")


class Fatal(Exception):
    """An error to show to the user without a traceback."""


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


def prepare_helper_kernel():
    """The Debian ARM kernel and the modules the helper machine needs, extracted from the Debian package."""
    folder = CACHE / "helper"
    info_file = folder / "kernel.json"
    if info_file.is_file():
        info = json.loads(info_file.read_text())
        if info.get("wanted") == list(HELPER_MODULES) and all(
            (folder / f).is_file() for f in ["vmlinuz"] + info["modules"]
        ):
            return info
    index = CACHE / "Packages.xz"
    download(f"{DEBIAN_MIRROR}/dists/{DEBIAN_SUITE}/main/binary-{DEBIAN_ARCH}/Packages.xz", index, max_age_hours=24)
    packages = parse_packages(lzma.decompress(index.read_bytes()).decode("utf8", "replace"))
    meta = packages.get("linux-image-armmp")
    if not meta:
        raise Fatal("linux-image-armmp is not in the Debian index")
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


def prepare_minirootfs():
    listing = CACHE / "latest-releases.yaml"
    download(f"{ALPINE}/releases/armv7/latest-releases.yaml", listing, max_age_hours=24)
    match = re.search(r"alpine-minirootfs-[0-9.]+-armv7\.tar\.gz", listing.read_text())
    if not match:
        raise Fatal("the Alpine minimal root file system was not found in its release list")
    path = CACHE / match.group(0)
    download(f"{ALPINE}/releases/armv7/{match.group(0)}", path)
    return path


def find_feroxd(explicit):
    """The Feroxd program for the emulated machine: the given file, or built from this repository."""
    if explicit:
        path = Path(explicit)
        if not path.is_file():
            raise Fatal(f"{path} does not exist")
        return path
    binary = REPO / "target" / RUST_TARGET / "release" / "feroxd"
    cargo = shutil.which("cargo")
    if cargo:
        print(f"building Feroxd for {RUST_TARGET} ...", flush=True)
        if shutil.which("rustup"):
            subprocess.run(["rustup", "target", "add", RUST_TARGET], check=False, stdout=subprocess.DEVNULL)
        if subprocess.run([cargo, "build", "--release", "--target", RUST_TARGET], cwd=REPO).returncode != 0:
            raise Fatal("building Feroxd failed")
    if not binary.is_file():
        raise Fatal(
            f"The Feroxd program for the NAS processor was not found ({binary}).\n"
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

# Runs inside the helper machine, never on your computer.
GUEST_SCRIPT = r"""#!/bin/sh
# Builds the disks of the virtual TS-219.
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

say "stage packages"
i=0; until ping -c1 -W2 10.0.2.2 >/dev/null 2>&1; do i=$((i+1)); [ $i -gt 60 ] && { say "no network"; exit 1; }; sleep 1; done
say "network: $(ip -4 -o addr show eth0 | cut -c1-80)"
say "dns: $(nslookup dl-cdn.alpinelinux.org 2>&1 | tr '\n' ' ' | cut -c1-200)"
i=0; until apk update >/dev/null 2>&1; do i=$((i+1)); [ $i -gt 10 ] && { say "the package index cannot be downloaded"; exit 1; }; sleep 3; done
apk add --no-progress mdadm e2fsprogs sfdisk debootstrap xz curl tar binutils
stop_if packages

if [ "@RESUME@" = 1 ]; then
say "resuming: assembling the existing RAID array"
i=0; while [ ! -b /dev/vdb3 ] && [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done
mdadm --assemble /dev/md0 /dev/vda3 /dev/vdb3
mkdir -p /mnt && mount /dev/md0 /mnt
else
say "stage disks"
i=0; while [ ! -b /dev/vdb ] && [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done
[ -b /dev/vda ] && [ -b /dev/vdb ] || { say "the two virtual disks are missing"; exit 1; }
# like the real NAS: two small partitions, then the big one that holds the RAID member
for d in vda vdb; do printf 'label: dos\n,2048,83\n,2048,83\n,,83\n' | sfdisk -q /dev/$d; done
mdev -s 2>/dev/null || true
i=0; while [ ! -b /dev/vdb3 ] && [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done
[ -b /dev/vda3 ] && [ -b /dev/vdb3 ] || { say "the partitions did not appear"; exit 1; }
stop_if disks

say "stage raid"
# both disks are brand new (all zeros), so there is nothing to synchronise
mdadm --create /dev/md0 --run --assume-clean --metadata=0.90 --level=1 --raid-devices=2 --uuid=@UUID@ /dev/vda3 /dev/vdb3
mdadm --detail /dev/md0 | head -12
mkfs.ext4 -q -L nasvol /dev/md0
mkdir -p /mnt && mount /dev/md0 /mnt
stop_if raid
fi

say "stage debian (long: Debian is downloaded and installed on the emulated machine)"
C=/mnt/debian
if [ ! -f /mnt/.debian-installed ]; then
  rm -rf $C
  mkdir -p $C
  debootstrap --arch=@ARCH@ --variant=minbase --no-check-gpg \
    --include=gpgv,debian-archive-keyring,systemd-sysv,udev,dbus,kmod,iproute2,openssh-server,mdadm,initramfs-tools,busybox,e2fsprogs,ca-certificates,iputils-ping,procps,less,nano,smartmontools \
    @SUITE@ $C @MIRROR@
  touch /mnt/.debian-installed
else
  say "Debian is already installed on the disks: skipping"
fi
stop_if debian

say "stage configure"
echo @HOSTNAME@ > $C/etc/hostname
printf '127.0.0.1 localhost\n127.0.1.1 @HOSTNAME@\n' > $C/etc/hosts
printf 'deb @MIRROR@ @SUITE@ main\ndeb @MIRROR@ @SUITE@-updates main\ndeb http://security.debian.org/debian-security @SUITE@-security main\n' > $C/etc/apt/sources.list
printf 'APT::Install-Recommends "false";\n' > $C/etc/apt/apt.conf.d/99norecommends
cp /etc/resolv.conf $C/etc/resolv.conf
# the volume md0 is also visible as /media/md0, like on the real NAS
printf '/dev/md0 /media/md0 ext4 noatime,nofail 0 0\n' > $C/etc/fstab
mkdir -p $C/media/md0 $C/etc/systemd/network $C/etc/ssh/sshd_config.d
printf '[Match]\nName=eth0\n\n[Network]\nDHCP=ipv4\n' > $C/etc/systemd/network/10-eth0.network
printf 'PermitRootLogin yes\n' > $C/etc/ssh/sshd_config.d/10-test.conf
mount -t proc proc $C/proc
mount -t sysfs sys $C/sys
mount --bind /dev $C/dev
mount -t devpts devpts $C/dev/pts
echo 'root:@ROOTPW@' | chroot $C chpasswd
chroot $C systemctl enable systemd-networkd ssh

# the initramfs: assemble md0 by its UUID and use its "debian" directory as the root (as on the real NAS)
sed -i 's/^MODULES=.*/MODULES=list/; s/^COMPRESS=.*/COMPRESS=gzip/' $C/etc/initramfs-tools/initramfs.conf
printf 'virtio\nvirtio_ring\nvirtio_mmio\nvirtio_pci\nvirtio_blk\nvirtio_net\nmd_mod\nraid1\next4\njbd2\nmbcache\ncrc16\ncrc32c_generic\n' > $C/etc/initramfs-tools/modules
mkdir -p $C/etc/initramfs-tools/conf.d $C/etc/initramfs-tools/scripts/local-bottom
echo 'BOOT_DEGRADED=true' > $C/etc/initramfs-tools/conf.d/mdadm-degraded
printf 'MAILADDR root\nHOMEHOST <ignore>\nAUTO -all\nARRAY /dev/md0 metadata=0.90 UUID=@UUID@\n' > $C/etc/mdadm/mdadm.conf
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

say "stage kernel"
say "devices in the new system: $(ls -l $C/dev/null | tr -s ' ' | cut -c1-70) / $(grep ' /mnt/debian/dev ' /proc/mounts | head -1 | cut -c1-90)"
printf 'APT::Sandbox::User "root";\n' > $C/etc/apt/apt.conf.d/99sandbox
APT="chroot $C env DEBIAN_FRONTEND=noninteractive apt-get"
# the minimal system cannot check signatures yet: add the tools for it first, then use the signed index
$APT -o Acquire::AllowInsecureRepositories=true update || true
$APT install -y --no-install-recommends --allow-unauthenticated gpgv debian-archive-keyring
$APT update
$APT install -y --no-install-recommends linux-image-armmp
K=$(ls $C/boot/vmlinuz-* | tail -1)
R=$(ls $C/boot/initrd.img-* | tail -1)
say "kernel $K"
curl -sf -T "$K" "$HOST/upload/vmlinuz"
curl -sf -T "$R" "$HOST/upload/initrd.img"
stop_if kernel

say "stage feroxd"
mkdir -p $C/usr/local/bin $C/etc/feroxd $C/var/lib/feroxd $C/var/log/feroxd
curl -sf -o $C/usr/local/bin/feroxd "$HOST/feroxd"
chmod 755 $C/usr/local/bin/feroxd
printf 'listen = "0.0.0.0:8080"\n' > $C/etc/feroxd/feroxd.toml
echo '@FEROXDPW@' | chroot $C /usr/local/bin/feroxd --config /etc/feroxd/feroxd.toml set-password
cat > $C/etc/systemd/system/feroxd.service <<'UNIT'
[Unit]
Description=Feroxd NAS interface
After=network.target

[Service]
ExecStart=/usr/local/bin/feroxd --config /etc/feroxd/feroxd.toml run
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
UNIT
chroot $C systemctl enable feroxd

# some user data beside the system, like on the real NAS
mkdir -p /mnt/Share /mnt/Public /mnt/Maman
echo "existing data" > /mnt/Share/test.txt
echo "hello from the Public share" > /mnt/Public/hello.txt

say "stage finish"
umount $C/dev/pts $C/dev $C/sys $C/proc
umount /mnt
mdadm --stop /dev/md0
OK=1
"""


def fill(template, host, stop_after, resume=False):
    return (
        template.replace("@HOST@", host)
        .replace("@STOP@", stop_after or "")
        .replace("@RESUME@", "1" if resume else "0")
        .replace("@UUID@", MD0_UUID)
        .replace("@ARCH@", DEBIAN_ARCH)
        .replace("@SUITE@", DEBIAN_SUITE)
        .replace("@MIRROR@", DEBIAN_MIRROR)
        .replace("@HOSTNAME@", HOSTNAME)
        .replace("@ROOTPW@", ROOT_PASSWORD)
        .replace("@FEROXDPW@", FEROXD_PASSWORD)
        .replace("@ALPINE@", ALPINE)
    )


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


def make_helper_initramfs(host, stop_after, kernel_info, minirootfs, resume=False):
    cpio = Cpio()
    cpio.add("dev", 0o040755)
    cpio.add("dev/console", 0o020600, rdev=(5, 1))
    cpio.add("dev/null", 0o020666, rdev=(1, 3))
    cpio.add("init", 0o100755, fill(INIT_SCRIPT, host, stop_after, resume).encode())
    cpio.add("build.sh", 0o100755, fill(GUEST_SCRIPT, host, stop_after, resume).encode())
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
        cpio.add(f"lib/modules/helper/{base}", 0o100644, (CACHE / "helper" / rel).read_bytes())
    path = BUILD / "helper-initramfs.gz"
    path.write_bytes(gzip.compress(cpio.finish(), 6))
    return path


# ---------------------------------------------------------------------------------------------------------------
# A small web server the helper machine talks to (it is reachable from the machine as http://10.0.2.2:PORT)
# ---------------------------------------------------------------------------------------------------------------
def start_server(files):
    """Serves the given {url_path: Path} and accepts uploads to /upload/<name> into OUT."""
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
            OUT.mkdir(parents=True, exist_ok=True)
            remaining = int(self.headers.get("Content-Length", "0"))
            tmp = OUT / (name + ".part")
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
            tmp.replace(OUT / name)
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


def is_built():
    return all(p.is_file() for p in (OUT / "vmlinuz", OUT / "initrd.img", DISKS / "disk1.img", DISKS / "disk2.img"))


def build(args):
    qemu = find_tool("qemu-system-arm")
    qemu_img = find_tool("qemu-img", required=False)
    if is_built() and not args.force and not args.stop_after and not args.resume:
        print("The virtual NAS is already built (use --force to build it again).")
        return
    feroxd = find_feroxd(args.feroxd)
    kernel = prepare_helper_kernel()
    minirootfs = prepare_minirootfs()

    # start from nothing: old disks and old results are replaced
    if args.resume:
        if not (DISKS / "disk1.img").is_file() or not (DISKS / "disk2.img").is_file():
            raise Fatal("There is nothing to resume: build once first.")
        shutil.rmtree(OUT, ignore_errors=True)
    else:
        for path in (OUT, DISKS):
            shutil.rmtree(path, ignore_errors=True)
        create_disk(DISKS / "disk1.img", DISK_MB, qemu_img)
        create_disk(DISKS / "disk2.img", DISK_MB, qemu_img)

    server = start_server({"/feroxd": feroxd})
    host = f"http://10.0.2.2:{server.server_address[1]}"
    initramfs = make_helper_initramfs(host, args.stop_after, kernel, minirootfs, args.resume)

    cmd = [
        qemu, "-M", "virt,highmem=off", "-cpu", "cortex-a15", "-smp", str(min(4, os.cpu_count() or 1)), "-m", "1024",
        "-display", "none", "-monitor", "none", "-serial", "stdio", "-no-reboot",
        "-kernel", str(CACHE / "helper" / "vmlinuz"), "-initrd", str(initramfs),
        "-append", "console=ttyAMA0 rdinit=/init loglevel=4 panic=-1",
        *drive(DISKS / "disk1.img"), *drive(DISKS / "disk2.img"),
        "-netdev", "user,id=n0", "-device", "virtio-net-pci,netdev=n0,romfile=",
    ]
    log_path = BUILD / "build.log"
    print(f"Building the virtual NAS (full log: {log_path}).")
    print("This takes a long time the first time: Debian is installed on an emulated machine. Leave it running.")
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
    if not (OUT / "vmlinuz").is_file() or not (OUT / "initrd.img").is_file():
        raise Fatal("The kernel was not received from the helper machine.")
    (BUILD / "manifest.json").write_text(json.dumps({"built": time.strftime("%Y-%m-%d %H:%M:%S"), "arch": DEBIAN_ARCH}))
    print(f"Done in {int((time.time() - started) // 60)} minutes. Start it with: python main.py run")


# ---------------------------------------------------------------------------------------------------------------
# Running
# ---------------------------------------------------------------------------------------------------------------
def port_is_free(port):
    with socket.socket() as s:
        try:
            s.bind(("127.0.0.1", port))
        except OSError:
            return False
        return True


def run(args):
    qemu = find_tool("qemu-system-arm")
    if not is_built():
        raise Fatal("The virtual NAS is not built yet: run  python main.py build")
    for port, what in ((WEB_PORT, "the web interface"), (SSH_PORT, "SSH")):
        if not port_is_free(port):
            raise Fatal(f"Port {port} ({what}) is already used on this computer. Change it at the top of main.py.")
    cmd = [
        qemu, "-M", "virt,highmem=off", "-cpu", "cortex-a15", "-smp", str(min(2, os.cpu_count() or 1)), "-m", str(RAM_MB),
        "-nographic", "-no-reboot",
        "-kernel", str(OUT / "vmlinuz"), "-initrd", str(OUT / "initrd.img"),
        "-append", "console=ttyAMA0 root=/dev/md0 rootfstype=ext4 rw rootwait net.ifnames=0",
        *drive(DISKS / "disk1.img"), *drive(DISKS / "disk2.img"),
    ]
    if args.spare:
        spare = DISKS / "spare.img"
        if not spare.exists():
            create_disk(spare, 512, find_tool("qemu-img", required=False))
        cmd += drive(spare)
    cmd += [
        "-netdev", f"user,id=n0,hostfwd=tcp:127.0.0.1:{WEB_PORT}-:8080,hostfwd=tcp:127.0.0.1:{SSH_PORT}-:22",
        "-device", "virtio-net-pci,netdev=n0,romfile=",
    ]
    print(f"""
Virtual TS-219 starting (about a minute until the interface answers).

  Feroxd interface and API   http://127.0.0.1:{WEB_PORT}       password: {FEROXD_PASSWORD}
  SSH                        ssh -p {SSH_PORT} root@127.0.0.1    password: {ROOT_PASSWORD}
  Console                    this terminal (log in as root with the same password)

  Two disks of {DISK_MB} MB in a RAID 1 array hold the system; stop the machine with Ctrl+C here.
""")
    try:
        subprocess.run(cmd)
    except KeyboardInterrupt:
        pass


def clean(_args):
    shutil.rmtree(BUILD, ignore_errors=True)
    print("The build folder was deleted.")


def main():
    parser = argparse.ArgumentParser(description="A virtual copy of the QNAP TS-219 with Feroxd installed.")
    sub = parser.add_subparsers(dest="command")
    p_build = sub.add_parser("build", help="build the virtual disks")
    p_build.add_argument("--force", action="store_true", help="build again even if it is already built")
    p_build.add_argument("--feroxd", help="use this Feroxd program instead of building one from the repository")
    p_build.add_argument("--resume", action="store_true", help="keep the disks and the Debian already installed on them, redo the rest")
    p_build.add_argument("--stop-after", help=argparse.SUPPRESS)
    p_run = sub.add_parser("run", help="start the virtual NAS")
    p_run.add_argument("--spare", action="store_true", help="add an empty third disk to try the disk manager")
    sub.add_parser("clean", help="delete everything this tool created")
    args = parser.parse_args()
    try:
        if args.command == "build":
            build(args)
        elif args.command == "run":
            run(args)
        elif args.command == "clean":
            clean(args)
        else:  # no command: build what is missing, then run
            namespace = argparse.Namespace(force=False, resume=False, feroxd=None, stop_after=None, spare=False)
            build(namespace)
            run(namespace)
    except Fatal as e:
        print(f"\n{e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
