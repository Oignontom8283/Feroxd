# File explorer

The **Files** page of the web interface opens the shares from a browser, to put things in the NAS or take them out
from anywhere, without mounting a network drive. It needs the permission `files.browse`, which new users get by default.

## Where you are

The page opens on **This NAS**: the shares open to you, each as a drive with a bar of how full its disk is (red past
90 %). It is a place of the explorer like any folder: the same views (tiles by default, or details with the total size,
the free space and the description of each share), the same selection and the same menus. Double-click a share to open
it; its right-click menu also copies its network path, shows its properties and, for the people who manage the
shares, opens it in the **Shares** page (**Edit the share**).

Who may open which share, and with which right, is what [`shares.toml`](shares.md) says, the same as for Samba: a user
listed with `r` (directly, through a group, or through `*`) reads, a user listed with `rw` also writes. An account
holding every permission sees every share, with `rw`. Nobody can leave the folder of a share: `..` and symbolic links
that point outside are refused.

Where you are is in the address of the page (`#/files/Docs/Invoices/2025`): the back and forward buttons of the
browser and of the mouse, Alt+← and Alt+→, move through the folders you opened; a reload stays where you are; the
address can be kept as a bookmark.

- The **address bar** shows the folder: click a part of it to go there; the **›** after a part lists the folders in
  it. Click the empty part of the bar to type an address: `/Docs/Invoices/2025` (`/` alone is This NAS). A network
  path (`\\NAS\Docs\Invoices`, `smb://NAS/Docs/Invoices`) or an address of the page can be pasted too.
- The arrows go back, forward and up one folder (Backspace and Alt+↑ too).

## The views

**View** in the command bar, or the two buttons at the bottom right:

- **Details**: columns. Drag the edge of a column title to resize it (double-click the edge: as wide as its
  content), drag a title to move the column, click it to sort (again: reverse order). Right-click the titles to
  choose the columns (name, date modified, type, size, extension).
- **Tiles**: an icon with the type and the size under the name.
- **List**, **small icons**, **medium icons**, **large icons**. In the tiles, medium and large icons, images (JPEG,
  PNG, GIF, WebP, BMP) and PDF files show a small picture of what they hold, made by the NAS the first time and kept
  (`/var/lib/feroxd/thumbs`, pictures not shown for 30 days are removed). PDF files need the tool **PDF previews
  (poppler)** in Settings, Services (the Debian package `poppler-utils`).
- **Preview pane** (Alt+P): what the selected file holds (an image, the beginning of a text, a PDF, a player).
- Hidden items (whose name starts with a dot), file name extensions, compact rows.

The view, the columns and their widths, the order and these choices are kept for your account: they follow you from
one browser to another.

## Selecting

- Click selects one item, **Ctrl+click** adds or removes one, **Shift+click** selects a range, **Ctrl+A** everything,
  **Escape** nothing.
- Press the mouse on the empty part of the list (beside or below the items) and drag: a **rectangle** selects what it
  crosses; with Ctrl held it adds to the selection. The list scrolls when the mouse nears its top or bottom.
- Keys: arrows (with Shift to extend), Home, End, Page Up/Down; typing the first letters of a name goes to it.
- The status bar says how many items there are, how many are selected and what the selected files weigh.

## Opening

Double-click (or Enter):

- a **folder** opens it;
- an **image** opens in a viewer: ← and → go to the other images of the folder, the wheel zooms, a double click
  switches between "fit the window" and 100 %;
- a **text file** opens in the editor (below);
- a **PDF** opens in the reader of the browser, inside a window;
- **sound and video** play with the player of the browser (you can move in them at once);
- an **archive** asks where to extract it (below);
- anything else is downloaded.

The right-click menu also has **Open as text** (any file, in the editor) and **Open in the browser** (the file alone in
a new tab; text of every kind, web pages included, is shown as plain text there: nothing in a file of a share ever
runs in your session).

The viewers and the editor are windows of their own: moved by their title, resized from their corner, as big as the
page with a double click on the title; several stay open while you use the list.

### The text editor

- **Encoding**: UTF-8, Latin-1 (Windows-1252) or UTF-16 LE, found from the file; change it if the accents look wrong.
- **Line endings**: LF (Linux, macOS), CRLF (Windows) or CR, kept as the file had them unless you choose others.
- **Wrap lines**; **Save** or **Ctrl+S**. A byte order mark that was there is kept. In a share you may only read,
  the editor only shows. Closing it with changes not saved asks first.

A file that does not look like text is not opened at once: a window offers **Read anyway**. Files above 8 MiB are not
opened in the editor; download them.

## Changing things

- **New** makes a folder or a text document at once, with a free name you type in place (as in Windows). **F2** or
  **Rename** renames in place: Enter keeps the name, Escape gives up.
- **Cut**, **Copy**, **Paste** (Ctrl+X, Ctrl+C, Ctrl+V), also between shares where you may write. A copy pasted in
  its own folder is named "… - Copy".
- **Drag** selected items onto a folder of the list or a part of the address bar to move them there; hold **Ctrl**
  when letting go to copy them. A label under the pointer says what will happen; Escape gives up.
- When a name is already taken where things go, a window asks: **Replace** (a folder: **Merge the folders**),
  **Skip** or **Keep both** (the new one takes a free name), for one conflict or all of them.
- **Delete** (the Delete key) puts things in the **recycle bin** of the share, when it has one (see
  [shares.md](shares.md)); **Shift+Delete** deletes for good, after asking. The **Recycle bin** button opens your bin:
  **Restore** puts things back where they were, **Delete for good**, **Empty the recycle bin**.
- **Properties**: type, place, size (folders counted with all they hold), date.
- **Copy the network path** (shares served by Samba): `\\NAS\Docs\Invoices\january.pdf`, to open the file from the
  applications of your computer through the network drive.
- What Feroxd makes belongs to you and to the group of the folder, and the group may write it, as with Samba.

## Searching

Typing in the search field filters the folder. **Enter** searches the folder and every folder under it: words
anywhere in the name, or `*` and `?` as wildcards (`*.pdf`). The results show where each one is; open them as usual.
Escape in the field goes back to the folder. A search stops after 2,000 results or twenty seconds, and says so.

## Uploading and downloading

- **Drop files or folders** from your computer onto the list (or use **Upload**). They are sent three at a time, in
  parts of 16 MiB: a connection that breaks goes on where it stopped, and a proxy that limits the size of a request
  (Cloudflare: 100 MB) is no obstacle. A file is only seen under its name once it is whole, with the date it had on
  your computer. The **Transfers and operations** window shows each file with its progress, speed and time left, and
  can cancel or retry; the browser asks before you leave the page while something is being sent.
- **Download** saves one file as it is. Several items, or a folder, come as one `.zip` (made while it is downloaded,
  nothing is stored on the NAS), or as a `.tar` when the archive tool is not installed.

## Archives

- **Compress to ›** in the right-click menu makes an archive of the selection beside it, as Windows 11 does:
  **ZIP file** (opened by every system), **7z file** (smaller, slower to make), **TAR file** or **TAR.GZ file**. It is
  named after the item clicked; once made, its name can be typed in place.
- **Extract…** (or a double click on an archive) takes out what a `.zip`, `.tar`, `.tar.gz`, `.tar.bz2`, `.tar.xz`,
  `.tar.zst`, `.7z` or `.rar` holds. The window proposes a folder named as the archive, beside it
  (`/Docs/Invoices/archive`): it is made if it does not exist, and if it does, the content goes inside it. **Browse…**
  opens a window to choose another folder, in any share you may write: it is the explorer itself, showing only
  folders, where folders can be made, renamed and deleted. Files already there are kept unless you tick **Replace**;
  the folder opens when it is done, unless you untick it.
- Both run on the NAS with your rights (an archive can do nothing you could not do), show their progress in the
  **Transfers and operations** window and can be cancelled. They stop by themselves if the disk is about to be full.
- They need the archive tool, **Archives (libarchive)** in Settings, Services (the Debian package
  `libarchive-tools`).

## Keys

| Keys | What they do |
|---|---|
| Enter | Open |
| F2 | Rename |
| Delete / Shift+Delete | To the recycle bin / for good |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut, paste |
| Ctrl+A, Escape | Select everything, nothing |
| Ctrl+Space | Select or unselect the focused item |
| Backspace, Alt+↑ | Up one folder |
| Alt+←, Alt+→ | Back, forward |
| Alt+P | Preview pane |
| Alt+Enter | Properties |
| Ctrl+Shift+N | New folder |
| F5 | Read the folder again |
