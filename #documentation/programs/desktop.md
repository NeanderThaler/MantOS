# Desktop

`desktop` is a separate user-mode graphical process. It uses the [MantOS SDK](sdk.md) to query the framebuffer, draw through kernel syscalls, and consume keyboard and mouse events. The kernel shell starts `/bin/desktop`; the process is not part of the text-mode `msh` shell.

It opens with a welcome screen. Click **New shell** or press F2 to open a terminal window with its own `msh`. The menu can also open one that starts the text editor or the process list. Up to four windows can be open at once, because the kernel has four terminals.

## Controls

| Key | Action |
| --- | --- |
| F1 | Show or hide the System panel |
| F2 | Open a shell |
| F3 | Go to the next window |
| F4 | Fill the screen with the active window, or put it back |
| F6 | Change the layout: grid, one large window beside the rest, cascade |
| F9 | Close the active window |
| F10 | End all shells and return to the text console |
| Esc | Close the menu |
| Shift+PageUp, Shift+PageDown | Scroll through earlier output of the active window |
| Ctrl+C | Stop the program running in the active window |
| Ctrl+Shift+C | Copy the selected text |
| Ctrl+Shift+V | Paste into the active window |

The function keys, scrolling, copying and pasting never reach a shell. Ctrl+C does if no program is running. All other keys go to the active window and scroll it back to the end.

With the mouse:

- drag a title bar to move a window, or to the left, right or top edge of the screen to fill that half or the whole screen;
- drag the bottom-right corner to resize a window;
- use the title-bar buttons to hide, fill the screen, or close;
- drag over text to select it, and click to remove the selection;
- right-click a window to copy its selection, or to paste if nothing is selected;
- turn the wheel to scroll through earlier output of the window under the pointer, active or not;
- click a shell in the taskbar to show it, or the active one to hide it;
- use the three taskbar icons to arrange all visible windows;
- click the process count to open the System panel.

While selecting, turn the wheel or move the pointer above or below the window to reach more text. Copying joins lines that were only broken to fit the window, and leaves out empty space at line ends. The selection stays on its text while the window scrolls, and disappears when that text changes. Pasted line ends act like Enter, so **every complete pasted line runs as a command** in a shell.

The System panel lists processes with their CPU time and updates once a second. The kernel does not report program names, so only the desktop and its own shells have one.

Programs started from a shell, such as `top` and `hello`, read and write in its window. Closing a window ends its shell and every program started there. A window also closes when its shell ends.

## How it works

[desktop.rs](../../programs/desktop/src/desktop.rs) runs the main loop. Each round reads terminal output and input events, changes the [scene](../../programs/desktop/src/scene.rs), and paints what changed. It then [sleeps](../syscalls.md#waiting-for-work) until the next event, or for half a second to keep the System panel current:

1. A summary of the scene is compared with the one painted last. The difference and the changed text rows give one rectangle to repaint.
2. The scene is painted from back to front, limited to that rectangle. If one window covers all of it, everything below is skipped.
3. The [canvas](../../programs/desktop/src/canvas.rs) drops commands outside the rectangle and sends the rest in batches of at most 256. Each batch starts with a clip command, so that text cannot spill over other windows.

A host test paints many changes this way and compares each result with a complete repaint.

Everything is made of filled rectangles and 8×16 bitmap characters. There is no transparency, smoothing or image loading. The kernel draws the characters, so one costs a single command. The [draw commands](../syscalls.md#graphics-and-mouse) are part of the syscall reference.

The [terminal model](../../programs/desktop/src/terminal_screen.rs) wraps text at the width of its window, up to 240 columns and 64 rows. It decodes UTF-8 and shows Latin-1 characters, including umlauts; others are skipped. Of the ANSI escape sequences, it follows cursor movement (`ESC[row;columnH`), clearing the screen (`ESC[2J`) and clearing the rest of a line (`ESC[K`), and ignores the others. Resizing does not wrap old text again.

Each terminal keeps 512 lines, of which up to 448 are scrollback. While you are scrolled back, a small bar at the right shows the position, and new output does not move the text.

## Copying and pasting

The [clipboard](../../programs/desktop/src/clipboard.rs) belongs to the desktop and holds as much as one terminal keeps. It is lost when the desktop ends.

Programs only read keys, so pasting types the text: the desktop asks the kernel which key gives which character in the current layout and sends those keys, with shift where needed. For `[ ] { } \ | @ ~` it uses the same [private codes](../drivers.md#keyboard-layouts) as the keyboard driver does for AltGr. Characters the layout cannot produce, such as `é`, are pasted as `?`.

A terminal holds 128 keys. When it is full, the desktop continues once the program has read them all. Until then, other keys for that window are ignored. Ctrl+C cancels the paste, and the kernel drops the keys that the stopped program has not read, so that they do not end up in the shell.

## Window sizes

The desktop reports each window's columns and rows to the kernel, so that programs such as the editor can use the whole window.

## Artwork and font

The wallpaper and logo are small tables in [assets](../../programs/desktop/assets/), generated by [make_desktop_assets.py](../../tools/make_desktop_assets.py). The mantis is plain text in [mantis.txt](../../programs/desktop/assets/mantis.txt). Run the script again after changing a design value and commit its output.

The font is [Spleen](https://github.com/fcambus/spleen) 8×16 by Frederic Cambus, converted with [make_font.py](../../tools/make_font.py). The line below the logo uses its 12×24 size. Spleen has a BSD 2-Clause license: distribute [SPLEEN-LICENSE.txt](../../kernel64/assets/SPLEEN-LICENSE.txt) with MantOS images.

## Source map

| File | Responsibility |
| --- | --- |
| [main.rs](../../programs/desktop/src/main.rs) | Process entry, graphics query, and panic handling |
| [desktop.rs](../../programs/desktop/src/desktop.rs) | Main loop, keys, mouse, and shell processes |
| [scene.rs](../../programs/desktop/src/scene.rs) | Appearance, clickable areas, and repaint areas |
| [session_manager.rs](../../programs/desktop/src/session_manager.rs) | Window order, movement, resizing, snapping, hiding, and layouts |
| [wallpaper.rs](../../programs/desktop/src/wallpaper.rs) | Sky, stars, mantis, forest, and logo |
| [canvas.rs](../../programs/desktop/src/canvas.rs) | Colors, text, and draw-command batches |
| [terminal_screen.rs](../../programs/desktop/src/terminal_screen.rs) | Terminal text, wrapping, scrolling, editing, and selecting |
| [clipboard.rs](../../programs/desktop/src/clipboard.rs) | Copied text and pasting it as keys |
| [geometry.rs](../../programs/desktop/src/geometry.rs) | Rectangles |

See the [window manager plan](../window-manager-plan.md) and [graphics plan](../graphics.md) for the architecture and remaining work.

## Build, test and install

Run `make desktop_image` from the repository root to build the executable. The normal `copystuff` target installs it as `/bin/desktop` in `mantoshdd.img`. The desktop and the kernel must be updated together, because older kernels refuse the character and clip commands.

Run the tests on the host in `programs/desktop`. This target needs no C compiler:

```sh
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
cargo test --target x86_64-unknown-linux-musl
```