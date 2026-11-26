# TS-219 emulator

A virtual copy of the QNAP TS-219 NAS, to try Feroxd without touching a real machine.

It builds two virtual disks of the same size joined in a RAID 1 array, with a Debian system laid out like the
real NAS (the system lives in the `debian` directory of the RAID volume, user data sits beside it, and the whole
volume is also visible as `/media/md0`). Feroxd is installed as a service. Then it starts the machine in QEMU.

| What | Where |
|---|---|
| Feroxd interface and API | http://127.0.0.1:8080 (password `feroxd-test`) |
| SSH | `ssh -p 2222 root@127.0.0.1` (password `feroxd`) |
| Console | the terminal that runs `main.py` (log in as `root`) |

The passwords, the ports, the size of the disks and the memory are plain constants at the top of `main.py`.

## Requirements

- Python 3.8 or later. Nothing else to install for Python: only the standard library is used.
- QEMU with `qemu-system-arm` (and `qemu-img` if you have it). If QEMU is missing, the script says so and stops.
- A Rust toolchain with `cargo` to build the Feroxd program for the NAS processor (ARMv5), or a ready-made
  program given with `--feroxd`.
- An internet connection for the first build (Debian and a few tools are downloaded).

Windows, Linux and macOS are supported wherever QEMU runs.

## Use

```
python main.py            build what is missing, then start the machine
python main.py build      build the images (--force starts over, --feroxd FILE uses that Feroxd program)
python main.py run        start the machine (--spare adds an empty third disk to try the disk manager)
python main.py clean      delete everything the script created
```

Stop the machine with `Ctrl+C` in the terminal that runs it.

Everything is created in the `build` folder next to `main.py`, which git ignores (about 2 GB).

## How long it takes

The first build takes one to two hours: a small helper machine installs Debian on the virtual disks, and every
instruction is emulated. It is done once. Starting the finished machine takes under a minute.

If a build stops half way (network problem...), `python main.py build --resume` keeps the disks and the Debian
that is already installed and only does what is left. The full log of the helper machine is in `build/build.log`.

## What it is, and is not

- It is an ARM machine emulated by QEMU, running a 32-bit ARM Debian (armhf) with Debian's generic ARM kernel.
  The real TS-219 has an ARMv5 processor and its own kernel, which QEMU cannot emulate: boot loader, drivers of
  the board, buzzer and fan are not part of this copy.
- The Feroxd program inside is the one built for the real NAS processor (ARMv5).
- The disks, the RAID array, the way the system is mounted and the data beside it are the same as on the NAS,
  which is what matters to try the disk manager and the protection of the running system.
- It is a throw-away test machine with fixed passwords: never expose it on a network.
