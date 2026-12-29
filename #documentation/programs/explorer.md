# File Explorer

`explorer` is a graphical desktop application. The **File Explorer** menu item starts `/bin/explorer` in its own window through the same GUI protocol as Notepad and Calculator.

## Navigation and files

The window starts in `/tmp` when that folder exists, otherwise in `/`. **Up** opens the parent folder and **Root** opens `/`. Folders are listed first and both groups are sorted lexically. `.` and `..` are not shown; **Up** provides the parent navigation.

- Click or tap a folder to enter it, or a file to open its read-only preview.
- **Open** activates the selected entry; **Back** returns from a file preview to its folder.
- Up/Down, PageUp/PageDown, Home/End move the selection. Enter opens it. Backspace/Left goes to the parent folder; Escape reloads the current folder.
- In a file preview, the arrow keys, PageUp/PageDown, Home/End and the mouse wheel scroll. Backspace/Left, Escape or Enter returns to the folder.
- The mouse wheel scrolls the folder list.

The preview is limited to the first 8192 bytes and requires UTF-8 within that preview. Larger files are marked as truncated. The folder list holds at most 128 entries, with names up to 256 bytes; a full list is reported instead of being silently presented as complete. Invalid names and read/list errors are reported in the status bar.

## Shared implementation

The application uses `mantos-sdk` file calls and `mantos-gui`; it adds no syscalls or kernel hardware code. Path, dialog, sorted-list, text and frame helpers live in [`desktop-common`](../../programs/desktop-common/src/lib.rs), which Notepad also uses. See the [Notepad guide](notepad.md) and [desktop guide](desktop.md).

### Shared controls

`desktop-common::widgets` provides reusable Nightfall buttons, single-line UTF-8 text fields, radio buttons, combo boxes and on/off switches. They use fixed-capacity, no-allocation state; text fields do not implement selection, and combo popups show at most six rows.

## Build and test

Build with `make explorer_image`. The PC disk manifest installs the executable as `/bin/explorer`. Host tests cover sorted entries, invalid names, capacity limits, keyboard and mouse navigation, file preview and drawing. Runtime testing on the PC or a real board is separate from these host tests.
