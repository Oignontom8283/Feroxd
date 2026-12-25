# Terminal

The **Terminal** page opens a shell of the machine in the browser (xterm.js). It is for the accounts that hold the
permission `terminal.use` (see [permissions.md](permissions.md)); nobody has it by default.

## Who the shell runs as

- A user runs it as **their own account of the machine**: their user and group numbers, their groups, their home
  folder and their shell (`/etc/shells` must list it, else `bash` is used). They have what that account has on the
  machine, nothing more. A user who has no account on the machine has no terminal.
- The administrator `admin` of the configuration file is no account of the machine: its terminal is `root`'s.

Giving `terminal.use` to somebody gives them a shell as themselves: it is meant for people who already have an account
on the machine and may use it.

## Using it

- A terminal stays open while the page asks for it. Leaving the page, or reloading it, keeps the shell for three
  minutes; coming back to the page picks it up where it was (the last 256 KiB of output are kept).
- **New** closes the shell and starts another; **Close** ends it.
- On a touch screen a row of keys under the terminal gives Esc, Tab, Ctrl (then a letter), the arrows and the signs
  that are hard to type.
- Each account has at most 4 terminals open, and the machine 16.
- Opening and closing a terminal is written in the journal. What is typed is not.
- A terminal is closed when its account is removed, loses `terminal.use`, or is refused the web interface.

The [Devices](devices.md) page also opens terminals: an SSH connection to a device, in a floating window.

It works over plain HTTP requests (no WebSocket), so it goes through the proxies that serve the rest of the interface.
Use HTTPS: what is typed, passwords included, goes in the requests.
