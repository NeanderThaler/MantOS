# Notepad

`notepad` is a graphical desktop application, not a shell. The desktop menu or F7 opens `/bin/notepad` in its own window. It uses the shared `mantos-gui` toolkit and the existing terminal-channel GUI protocol.

## Editing and files

The window shows the file actions **New**, **Open**, **Save** and **Save As** at the top, below them the path, which is shortened if needed, and whether the document has unsaved changes, and the **Plain** and **Preview** buttons. The status bar at the bottom shows the keys and the line and column.

The **Plain** view edits UTF-8 text up to 64 KiB. Use the arrow keys, Home/End, PageUp/PageDown, Enter, Tab, Backspace, and Delete. Ctrl+Home and Ctrl+End move to the document boundaries. The mouse wheel scrolls, away from you towards the start; clicking in the text places the cursor.

- **New** clears the document and path.
- **Open** or Ctrl+O shows the open dialog.
- **Save** or Ctrl+S saves to the current path, or shows the save dialog for a new document.
- **Save As** shows the save dialog.

Both dialogs list the folder of the current file, else `/tmp` if there is one. A click or tap on a folder enters it, **Up** leads out, and a file is opened or, when saving, its name is taken over. A typed name is in the shown folder unless it starts with `/`; a new file without an extension gets `.txt`. The wheel scrolls the list. The name field and the buttons are above the list, so that the tablet's on-screen keyboard does not cover them.

- **Preview** or F5 switches to a read-only formatted Markdown view. **Plain** or F5 returns to editing. Formatted view never changes the document.

Files must be valid UTF-8 and no larger than 64 KiB. Invalid UTF-8, oversized files, and failed reads or writes are reported in the status bar without replacing the current document on a failed load.

## Markdown preview

The preview supports ATX headings, paragraphs and wrapping, unordered and ordered lists, block quotes, fenced code blocks, horizontal rules, blank lines, bold/italic/code markers, and link labels. It is a formatted read-only view, not a Markdown editor. The kernel font still limits glyphs to Latin-1; other Unicode characters appear as `?`.

## Implementation

The desktop remains the exclusive framebuffer owner. Path, dialog, text and frame helpers are shared with the File Explorer in `mantos-desktop-common`; Notepad's editing behavior is unchanged. The notepad renders into dynamically mapped storage, compresses adjacent glyphs into UTF-8 text runs, and sends frames in bounded terminal writes. Large frame storage is allocated by the desktop with the existing anonymous-memory syscall; no new syscall numbers or kernel graphics commands are required.

See the [GUI toolkit guide](gui.md) and [desktop guide](desktop.md) for the protocol and window integration.
