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
  PNG, GIF, WebP, BMP), PDF files and office documents show a small picture of what they hold, made by the NAS the
  first time and kept (`/var/lib/feroxd/thumbs`, pictures not shown for 30 days are removed). A picture is decoded by
  a separate process with no rights (user `nobody`, no capabilities, no network, limited time and memory) that gets
  the file and nothing else: a damaged or hostile image cannot reach the service. Damaged files simply get no picture.
  - PDF files need the tool **PDF previews (poppler)** in Settings, Services (the Debian package `poppler-utils`).
  - Office documents show the picture of their first page they hold: LibreOffice (`.odt`, `.ods`, `.odp`…) always
    saves one; Word, Excel and PowerPoint (`.docx`, `.xlsx`, `.pptx`…) only when "Save preview picture" (or
    "Save thumbnail") was ticked. Without it, the icon stays.
- **Preview pane** (Alt+P): what the selected file holds (an image, the beginning of a text, a PDF, the picture of a
  document, a player).
- Hidden items (whose name starts with a dot), file name extensions, **compact view** (rows close together; without
  it, as in Windows 11, the rows have room between them and a larger icon). The compact view is the one by default.

### Each folder its view

As in Windows, a folder keeps its own view and order:

- the **View** and **Sort** menus of the command bar, and a click on a column title, change **this folder** only;
- the two buttons at the bottom right change the view **of every folder** that has none of its own;
- a folder without a view of its own that is mostly pictures (two out of three of what it holds, three at least)
  opens with large icons;
- **View › Use the usual view here** makes the folder forget its own view and order; **View › Apply to all folders**
  makes them the ones of every folder and forgets what each folder had.

The views of the folders (the last 500 changed), the columns and their widths and the other choices are kept for your
account: they follow you from one browser to another.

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
- anything else opens as text, in the editor. A file that is not text says so, and offers to download it.

Opening never downloads: **Download** is an action of its own (command bar, right-click menu).

The right-click menu also has **Open as text** (images, PDF, archives…) and **Open in the browser** (the file alone in
a new tab; text of every kind, web pages included, is shown as plain text there: nothing in a file of a share ever
runs in your session).

The viewers and the editor are windows of their own: moved by their title, resized from their corner, as big as the
page with a double click on the title; several stay open while you use the list.

### The text editor

- **Encoding**: UTF-8, Latin-1 (Windows-1252) or UTF-16 LE, found from the file; change it if the accents look wrong.
- **Line endings**: LF (Linux, macOS), CRLF (Windows) or CR, kept as the file had them unless you choose others.
- **Wrap lines**; **Save** or **Ctrl+S**. A byte order mark that was there is kept. In a share you may only read,
  the editor only shows. Closing it with changes not saved asks first.

A file that does not look like text is not opened at once: a window offers **Download** and **Read anyway**. Files
above 8 MiB are not opened in the editor; download them.

## Changing things

- **New** makes a folder or a text document at once, with a free name you type in place (as in Windows). **F2** or
  **Rename** renames in place: Enter keeps the name, Escape gives up.
- **Cut**, **Copy**, **Paste** (Ctrl+X, Ctrl+C, Ctrl+V), also between shares where you may write. A copy pasted in
  its own folder is named "… - Copy".
- **Drag** selected items onto a folder of the list or a part of the address bar to move them there; hold **Ctrl**
  when letting go to copy them. As in Windows, the pictures of the items follow the pointer, with their number, and
  a label says what will happen ("Move to Invoices"); Escape gives up.
- When a name is already taken where things go, a window asks: **Replace** (a folder: **Merge the folders**),
  **Skip** or **Keep both** (the new one takes a free name), for one conflict or all of them.
- **Delete** (the Delete key) puts things in the **recycle bin** of the share, when it has one (see
  [shares.md](shares.md)); **Shift+Delete** deletes for good, after asking. The **Recycle bin** button opens your bin:
  **Restore** puts things back where they were, **Delete for good**, **Empty the recycle bin**.
- **Ctrl+Z** undoes the last move, copy, rename, new folder, deletion to the recycle bin or restoration, and the one
  before, as long as the page stays open (whatever folder it happened in); **Ctrl+Y** (or Ctrl+Shift+Z) does it again.
  The right-click menu of the empty part of the list has them too ("Undo Move"). A copy undone goes to the recycle
  bin; a new folder is undone only while it is empty. When the things changed in the meantime (moved or deleted by
  someone else), nothing is done and a message says why. A deletion for good cannot be undone.
- **Previous versions…** (files and folders that a [backup](backups.md) copies): what they were in each snapshot, to
  open, download or restore. See [backups.md](backups.md#previous-versions).
- **Properties**: type, place, size (folders counted with all they hold), date.
- **Copy the network path** (shares served by Samba): `\\NAS\Docs\Invoices\january.pdf`, to open the file from the
  applications of your computer through the network drive.
- What Feroxd makes belongs to you and to the group of the folder, and the group may write it, as with Samba.

## Searching

Typing in the search field filters the folder. **Enter** searches the folder and every folder under it: words
anywhere in the name, or `*` and `?` as wildcards (`*.pdf`). The results show where each one is; open them as usual.
Escape in the field goes back to the folder. A search stops after 2,000 results or twenty seconds, and says so.

## Uploading and downloading

- A **copy or a move** that takes more than a moment goes on in the **Transfers and operations** window, with its
  progress and a button to stop it. It goes on if the page is closed. A file appears at its destination once whole.
- **Drop files or folders** from your computer onto the list (or use **Upload**). They are sent three at a time, cut
  into blocks (25 MiB by default, `transfer_block_mib` in [configuration.md](configuration.md)): a proxy that limits the size or the duration of a request (Cloudflare: 100 MB) is no
  obstacle. Each block is checked on arrival against its SHA-256 fingerprint; a damaged block is sent again. A
  connection that breaks, or a page that is closed, goes on at the first block missing when you send the same file
  again to the same place. Once all blocks are in, the NAS reads the file again and checks it against its fingerprint
  (`verify_uploads = false` skips the reading), then gives
  it its name and the date it had on your computer. Until then the blocks wait in a hidden file beside the
  destination, which is not seen by the shares' other services.
  The **Transfers and operations** window shows what is under way: the total progress, speed and time left, the
  number of blocks, the progress of the current block and how many blocks are done, and the checking at the end. It
  can cancel a transfer. What ends well leaves the window at once; what failed stays, to retry or dismiss; the window
  closes itself when nothing is left. A folder that is sent is one line, with its progress and a button to stop it; its arrow shows the files it holds. **Cancel all** at the top stops everything. Closing it stops nothing: the button with the number of transfers, in the header
  bar, opens it again. The browser asks before you leave the page while something is being sent.
- **Download** saves one file as it is. A file bigger than 25 MiB comes in blocks too, each one checked, with the same
  window; if the file changes on the NAS during the download, it stops and starts again. Several items, or a folder, come as one `.zip` (made while it is downloaded,
  nothing is stored on the NAS), or as a `.tar` when the archive tool is not installed.

## Archives

- **Compress to ›** in the right-click menu makes an archive of the selection beside it, as Windows 11 does:
  **ZIP file** (opened by every system), **7z file** (smaller, slower to make), **TAR file** or **TAR.GZ file**. It is
  named after the item clicked; once made, its name can be typed in place.
- **Compress to › More options…** opens a window with every setting:
  - **Archive**: the whole path of the file made (`/Docs/Invoices/2025.zip`), in any folder of any share you may
    write (it is made if missing); **Browse…** chooses the folder. A name already taken gets a free one ("2025 (2)").
  - **Format**: ZIP, 7z, TAR, TAR.GZ, TAR.XZ (smallest of the tar, slowest), TAR.ZST (fast, small) or TAR.BZ2.
  - **Compression**: None (store, ZIP and 7z), Fastest, Fast, Normal, Maximum. The highest levels of 7z and TAR.XZ
    stay within what a NAS with little memory can do.
  - **Method** (7z): LZMA2, LZMA, PPMd (good on text), BZip2, Deflate.
  - **Protect with a password**:
    - ZIP: **AES-256** (strong; opened by 7-Zip, WinRAR, macOS and Linux, **not by the explorer of Windows**, which
      shows the files but fails to take them out) or **ZipCrypto** (weak, but the explorer of Windows opens it and asks
      for the password). The names of the files stay readable without the password, as in every ZIP.
    - 7z: AES-256, and **Encrypt the file names too** (nothing of the archive can be seen without the password). It
      needs the tool **7-Zip** in Settings, Services (the Debian package `7zip`); without it the box is greyed.
- **Extract…** (or a double click on an archive) takes out what a `.zip`, `.tar`, `.tar.gz`, `.tar.bz2`, `.tar.xz`,
  `.tar.zst`, `.7z` or `.rar` holds. The window proposes a folder named as the archive, beside it
  (`/Docs/Invoices/archive`): it is made if it does not exist, and if it does, the content goes inside it. **Browse…**
  opens a window to choose another folder, in any share you may write: it is the explorer itself, showing only
  folders, where folders can be made, renamed and deleted. Files already there are kept unless you tick **Replace**;
  the folder opens when it is done, unless you untick it.
- An archive protected by a password brings the window back with a **Password** field ("This archive is protected
  by a password", then "Wrong password" if it is not the right one). The password of a ZIP is tried before anything
  is written: a wrong one leaves nothing behind. A 7z protected by a password needs the tool **7-Zip**.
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
| Ctrl+Z, Ctrl+Y | Undo, redo |
| Ctrl+A, Escape | Select everything, nothing |
| Ctrl+Space | Select or unselect the focused item |
| Backspace, Alt+↑ | Up one folder |
| Alt+←, Alt+→ | Back, forward |
| Alt+P | Preview pane |
| Alt+Enter | Properties |
| Ctrl+Shift+N | New folder |
| F5 | Read the folder again |
