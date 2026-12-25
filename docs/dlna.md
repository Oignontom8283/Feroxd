# DLNA (media for TVs and phones)

A share served by **DLNA** shows its pictures, music and videos to the TVs, consoles, phones and players of the network
(DLNA / UPnP). Feroxd uses the `minidlna` server.

**DLNA has no accounts and no password: whoever is on the network can see what a DLNA share holds.** Turn it on for the
shares of media you do not mind showing to the whole network.

## Turning it on

1. Install it: **Settings**, services, **DLNA (minidlna)** (or `apt install minidlna`).
2. In the share, tick **DLNA** (`services = ["smb", "dlna"]` in `shares.toml`).

Feroxd writes the folders of these shares in `/etc/minidlna.conf`, between the marks
`# BEGIN feroxd` and `# END feroxd`: the rest of the file is yours. It lets the `minidlna` account read the folders (it
joins the group `feroxd`) and restarts the server. The first scan of a large collection takes a while.

DLNA only reads: nothing is ever changed through it.
