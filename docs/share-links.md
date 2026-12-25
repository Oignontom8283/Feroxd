# Links to share

A link gives a file or a folder of a share to **whoever has the address**: no account, no password. The address holds a
long random token (`https://nas.example/s/k3x...`), and that token is the only secret: keep it as you would a key.

A link uses the rights of the account that made it. If that account loses the share, or the permission `links.use`, the
link stops working; if the account is removed, its links are removed.

## Making one

- In the explorer: right-click a file or a folder, **Share by link…**.
- On the **Shared links** page: **Add**.
- `feroxd link create ANNA Photos 2024 --mode both --view explorer --days 7`.

| | |
|---|---|
| Allows | **Download** (see and download), **Send files** (the folder can only receive: nothing of what is in it is shown), or both. A file link can only be downloaded. |
| Shown as | For a folder: a **simple page** (the files to download, a place to send files), or the **file explorer** of the interface, limited to the folder: folders, sizes, previews, searching, downloading, and sending files when the link allows it. Nothing can be moved, renamed or removed through a link. |
| Ends | Never, or in 1 hour, 1 day, 7 days, 30 days. |
| Downloads allowed | In all. `0`: no limit. |
| Downloads per address | For each address (IP) that downloads. `0`: no limit. |

The page of a link shows the file to download, or the folder to browse and to send files to. A file sent is never
allowed to replace one that is there, and weighs 4 GiB at most.

Each link shows how many downloads went through it, from how many addresses, and how many files were received. Only a
fingerprint of an address is kept. A resumed download counts once.

## Managing them

The **Shared links** page lists your links (everybody's, for `links.manage`): copy the address, change the name, the end
and the limits, turn a link off, remove it. A link that ended or ran out of downloads answers "this link has ended".

## Good to know

- Anyone with the address can use it and pass it on. Prefer a short end date, and a limit of downloads for sensitive
  files.
- Behind a reverse proxy, list it in `trusted_proxies` so that the limit per address sees the real address of each
  visitor (see [configuration.md](configuration.md)).
- Files are always sent as downloads, never shown in a page of the interface.
