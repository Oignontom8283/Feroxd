# Test virtual machines

Virtual machines to try Feroxd on, without touching a real server. They are built and started with only Python
and QEMU.

| Profile | What it is |
|---|---|
| `server` (default) | An ordinary Debian server of the architecture of your computer. Two virtual disks of the same size are joined in a RAID 1 array that carries the system. Feroxd is installed on it as a service, with the programs it drives (Samba and its client, smartmontools, quota tools, disk tools). Nothing is set up: no share, no user, no volume. A part of each disk is left free. |
| `ts219` | A copy of the QNAP TS-219 NAS: emulated 32-bit ARM, the system lives in the `debian` directory of the RAID volume and the user's data sits beside it. It is for the adaptations Feroxd applies to that model. |

In both, once the machine runs:

| What | Where |
|---|---|
| Feroxd interface and API | http://127.0.0.1:8090 (user `admin`, password `admin`) |
| SSH | `ssh -p 2222 root@127.0.0.1` (password `feroxd`) |
| Console | the terminal that runs `main.py run` (log in as `root`), or the file `build/<profile>/console.log` for a machine started with `start` |

The passwords, the ports and the sizes are plain constants at the top of `main.py`.

## Requirements

- Python 3.8 or later. Nothing else to install for Python: only the standard library is used.
- QEMU: `qemu-system-x86_64` (or `qemu-system-aarch64` on an ARM computer) for the `server` profile,
  `qemu-system-arm` for `ts219`, and `qemu-img` if you have it. If QEMU is missing, the script says so and stops.
- A Rust toolchain with `cargo`, to build the Feroxd program for the machine, or a ready-made program given with
  `--feroxd`.
- An internet connection for the first build (Debian and a few tools are downloaded).

Windows, Linux and macOS are supported wherever QEMU runs. The `server` profile uses the hardware acceleration of
your system when QEMU offers it (KVM, Hypervisor.framework, Windows Hypervisor Platform) and falls back to software
emulation otherwise. It has been tried on Windows with an x86-64 computer; the ARM variant of the `server` profile
and macOS and Linux hosts are written but have not been tried yet.

## Use

```
python main.py                       build what is missing, then start the machine
python main.py --profile ts219       the same with the TS-219 copy
python main.py build                 build only (--force starts over, --feroxd FILE uses that Feroxd program)
python main.py run                   start it here, its console in this terminal (--spare adds an empty third disk)
python main.py start                 start it in the background (--spare too)
python main.py stop                  shut it down properly (--force: at once, as if the power were cut)
python main.py restart               stop it, then start it in the background (a spare disk it had is kept)
python main.py status                whether it runs, and where to reach it
python main.py clean                 delete the machine of the chosen profile
```

A machine started with `start` does not need a terminal: it keeps running when the terminal closes, until
`python main.py stop` or until the computer stops. Its console goes to `build/<profile>/console.log`.

`stop` presses the power button of the machine: the system inside shuts down cleanly. If it has not stopped after
90 seconds, it is stopped at once. `stop` also works on a machine started with `run`; `Ctrl+C` in the terminal of
`run` still stops it at once. Only one machine runs at a time (they use the same ports).

`start`, `stop` and `status` talk to QEMU through its control socket on `127.0.0.1:18091`.

Everything is created in the `build` folder next to `main.py`, which git ignores: the downloads are shared, each
profile has its own folder.

## How long it takes

- `server`: about five minutes the first time with hardware acceleration, longer without it. Starting it takes a
  few seconds.
- `ts219`: more than an hour the first time, because everything is emulated. Starting it takes about a minute.

If a build stops half way (network problem...), `python main.py build --resume` keeps the disks and the Debian that
is already installed and only does what is left. The full log of the helper machine that does the work is in
`build/<profile>/build.log`.

## What they are, and are not

- The machines are throw-away test machines with fixed passwords: never expose them on a network.
- `server` runs a stock Debian kernel on a virtual PC. It is the setup of someone who installs Feroxd on a classic
  server.
- `ts219` is an ARM machine emulated by QEMU, running a 32-bit ARM Debian with Debian's generic ARM kernel. The real
  TS-219 has an ARMv5 processor and its own kernel, which QEMU cannot emulate: boot loader, drivers of the board,
  buzzer and fan are not part of this copy. The Feroxd program inside is the one built for the real NAS processor.
