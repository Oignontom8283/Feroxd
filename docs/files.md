# File explorer

The **Files** page of the web interface opens the shares from a browser, to put things in the NAS or take them out
from anywhere, without mounting a network drive. It needs the permission `files.browse`, which new users get by default.

## What you see

The page opens on **This NAS**: the shares open to you, each as a drive with a bar of how full its disk is (red past
90 %). A share you may only read is marked *reading only*. Double-click a share to open it.

Who may open which share, and with which right, is what [`shares.toml`](shares.md) says, the same as for Samba: a user
listed with `r` (directly, through a group, or through `*`) reads, a user listed with `rw` also writes. An account
holding every permission sees every share, with `rw`. Nobody can leave the folder of a share: `..` and symbolic links
that point outside are refused.

Inside a share:

- the **address bar** shows where you are; click a part of it to go back there. The arrows go back, forward, and up
  one folder. The search field filters the current folder by name.
- the **command bar**: *New* (folder, text document), *Upload*, *Download*, *Cut*, *Copy*, *Paste*, *Rename*,
  *Delete*, *Sort* and *View* (show hidden items, those whose name starts with a dot). In a share you may only read,
  the buttons that write are greyed.
- the **list**: Name, Date modified, Type, Size. Click a column title to sort by it, again to reverse the order.
- the **status bar**: how many items, how many selected, and the progress of an upload.

## Selecting and acting

- Click selects one item, **Ctrl+click** adds or removes one, **Shift+click** selects a range, **Ctrl+A** everything.
- **Right click** on an item opens what can be done to it; on the empty part of the list, what can be done in the
  folder. What cannot be done stays in the menu, greyed, with the reason.
- Keys: **Enter** opens, **F2** renames, **Delete** deletes, **Ctrl+C / Ctrl+X / Ctrl+V** copy, cut and paste,
  **Backspace** goes up one folder.
- Cut or copied items can be pasted into another folder, or into another share where you may write.
- Deleting is final: there is no recycle bin.

## Uploading and downloading

- **Drop files or folders** from your computer onto the list to upload them into the current folder; folders are
  created as they come. **Upload** in the command bar picks files instead. A file that already exists is not
  replaced: rename one of the two first.
- **Download** saves one file as it is. Several items, or a folder, are downloaded as one `.tar` archive, built while
  it is downloaded (nothing is stored on the NAS); every archive tool of Windows, macOS and Linux opens it, long and
  accented names included.
- Files written from the interface belong to you, as if written through Samba.

## Opening files

Double-click:

- a **folder** opens it;
- an **image** (PNG, JPEG, GIF, WebP, BMP, AVIF) opens in a viewer window;
- a **text file** (`.txt`, `.md`, `.csv`, `.json`, `.toml`, `.conf`, source code and the like) opens in the editor;
- anything else is downloaded.

*Open as text*, in the right-click menu, opens any file in the editor.

The viewer and the editor are windows of their own: they can be moved by their title, resized from their corner, and
several can stay open while you keep using the list.

### The text editor

- **Encoding**: UTF-8, Latin-1 (Windows-1252) or UTF-16 LE. It is chosen from the file: a byte order mark, else UTF-8
  when the bytes are valid UTF-8, else Latin-1. Change it if the accents look wrong.
- **Line endings**: LF (Linux, macOS), CRLF (Windows) or CR. The file keeps the ones it had unless you choose
  others; they are applied when saving.
- **Wrap lines** folds long lines to the width of the window.
- **Save** (or **Ctrl+S**) writes the file back. A byte order mark that was there is kept. In a share you may only
  read, the editor only shows.

A file that does not look like text (it holds NUL bytes or many control characters) is not opened at once: a window
says so and offers **Read anyway**, which shows it as UTF-8. Saving such a file from the editor would damage it.
Files above 8 MiB are not opened in the editor; download them.
