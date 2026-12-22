# Notepad

`notepad` is a graphical desktop application, not a shell. The desktop menu or F7 opens `/bin/notepad` in its own window. It uses the shared `mantos-gui` toolkit and the existing terminal-channel GUI protocol.

## Editing and files

The **Plain** view edits UTF-8 text up to 64 KiB. Use the arrow keys, Home/End, PageUp/PageDown, Enter, Tab, Backspace, and Delete. Ctrl+Home and Ctrl+End move to the document boundaries. The mouse wheel scrolls; clicking in the text places the cursor.

- **New** clears the document and path.
- **Open** or Ctrl+O opens a path entered in the path dialog.
- **Save** or Ctrl+S saves to the current path, opening a path dialog for a new document.
- **Save As** saves to a newly entered path.
- **Preview** or F5 switches to a read-only formatted Markdown view. **Plain** or F5 returns to editing. Formatted view never changes the document.

Files must be valid UTF-8 and no larger than 64 KiB. Invalid UTF-8, oversized files, and failed reads or writes are reported in the status bar without replacing the current document on a failed load.

## Markdown preview

The preview supports ATX headings, paragraphs and wrapping, unordered and ordered lists, block quotes, fenced code blocks, horizontal rules, blank lines, bold/italic/code markers, and link labels. It is a formatted read-only view, not a Markdown editor. The kernel font still limits glyphs to Latin-1; other Unicode characters appear as `?`.

## Implementation

The desktop remains the exclusive framebuffer owner. The notepad renders into dynamically mapped storage, compresses adjacent glyphs into UTF-8 text runs, and sends frames in bounded terminal writes. Large frame storage is allocated by the desktop with the existing anonymous-memory syscall; no new syscall numbers or kernel graphics commands are required.

See the [GUI toolkit guide](gui.md) and [desktop guide](desktop.md) for the protocol and window integration.
