# Desktop

`desktop` is a separate user-mode graphical process. It uses the [MantOS SDK](sdk.md) to query the framebuffer, draw through kernel syscalls, and consume keyboard and mouse events. The kernel shell starts `/bin/desktop`; the process is not part of the text-mode `msh` shell.

It opens with a welcome screen. Choose a program from the **MantOS menu** at the left of the taskbar, or press F2 to open a terminal window with its own `msh`. The menu offers shells, the graphical **Calculator**, **Notepad**, **File Explorer**, **Task Manager**, **Control Panel** and **Wi-Fi**, and the text editor. Up to four windows can be open at once, because the kernel has four terminal IPC channels.

## Design

The look is called Nightfall ([theme.rs](../../programs/gui/src/theme.rs)): a dark green desktop, windows `#07110f`, taskbar `#07130f`, idle title bars `#0d251e`, the focused one `#174534`, dividers `#24493a`, the focus edge `#4b7f56`, text `#f1f7ee`, muted text `#a4b8af` and the lime accent `#bcfa73`. All windows float freely; there is no tiled mode.

| Part | Size in pixels of the screen size |
| --- | --- |
| Taskbar, flush with the bottom | 56 high |
| Menu button | 172 wide, 72 below a screen width of 1200 |
| Running windows, from the left | 44 high, up to 180 wide |
| System area at the right | 340 wide, 184 below 1200 |
| Icons in the taskbar and menu | 24 × 24, 16 × 16 below 1200 |
| Title bar | 38 high |
| Title bar buttons | 44 wide each |
| Corner that resizes | 32 × 32, not for a window filling the screen |
| Menu rows | 44 high, screen sizes 36 |

One rectangle per control is used both for painting and for clicks. A test builds a reference scene at 1280×800 with Notepad at 1/1/58/65 percent of the space above the taskbar, Calculator at 67/2/32/96 and a shell in front at 10/57/54/43, and checks that it fits and that small changes repaint only part of the screen.

Windows, the menu and the taskbar's buttons have smooth corners, and windows and the menu cast a soft shadow, deeper for the window in front. The kernel mixes both into the picture at full resolution (draw commands `ROUNDED` and `SHADOW` of [call 19](../syscalls.md)). A window filling the screen or a half of it has no shadow.

## Controls

| Key | Action |
| --- | --- |
| F1 | Open the graphical Task Manager |
| F2 | Open a shell |
| F3 | Go to the next window |
| F4 | Fill the screen with the active window, or put it back |
| F6 | Arrange the windows once: grid, one large window beside the rest, cascade |
| F7 | Open the graphical notepad |
| F8 | Open the graphical calculator |
| F9 | Close the active window |
| F10 | End all shells and return to the text console |
| Esc | Close the menu |
| Shift+PageUp, Shift+PageDown | Scroll through earlier output of the active window |
| Ctrl+C | Stop the program running in the active window |
| Ctrl+Shift+C | Copy the selected text |
| Ctrl+Shift+V | Paste into the active window |

The function keys, scrolling, copying and pasting never reach a shell. Ctrl+C does if no program is running. All other keys go to the active window and scroll it back to the end.

With the mouse:

- drag a title bar to move a window, or to the left, right or top edge of the screen to fill that half or the whole screen; other windows stay where they are;
- drag the bottom-right corner to resize a window;
- use the title-bar buttons to hide, fill the screen or put it back, or close;
- drag over text to select it, and click to remove the selection;
- right-click a window to copy its selection, or to paste if nothing is selected;
- turn the wheel to scroll through earlier output of the window under the pointer, active or not;
- click a window in the taskbar to show it, or the active one to hide it; a hidden one is only outlined there;
- click calculator, notepad, file explorer or Control Panel buttons with the mouse, or use their keyboard controls;
- use Notepad's **Plain** and **Preview** buttons or F5 to switch between editing and read-only Markdown view;
- click the process/memory area at the right of the taskbar to open Task Manager.

While selecting, turn the wheel or move the pointer above or below the window to reach more text. Copying joins lines that were only broken to fit the window, and leaves out empty space at line ends. The selection stays on its text while the window scrolls, and disappears when that text changes. Pasted line ends act like Enter, so **every complete pasted line runs as a command** in a shell.

To change the size of the screen, open the menu and choose **Screen size**. The desktop remembers it in `/MantOS/conf/desktop.yml`, see [Settings](../settings.md).

The system area of the taskbar shows the number of processes, on wide screens the used memory, and a Wi-Fi sign while the Wi-Fi is logged in; on the Galaxy Tab also the battery, with its percentage on wide screens and a bolt in it while a cable supplies power; nothing is shown that the system does not report. There is no clock, because the kernel only knows the time since the start. Clicking this area opens the separate [Task Manager](taskmanager.md) window, which shows real process names, states, CPU time and memory with scrolling and confirmed termination.

Programs started from a shell, such as `top` and `hello`, read and write in its window. Closing a window ends its shell and every program started there. A window also closes when its shell ends.

## How it works

[desktop.rs](../../programs/desktop/src/desktop.rs) runs the main loop. Each round reads terminal output and input events, changes the [scene](../../programs/desktop/src/scene.rs), and paints what changed. It then [sleeps](../syscalls.md#waiting-for-work) until the next event, or for half a second to keep the taskbar's system area current:

1. A summary of the scene is compared with the one painted last. The difference and the changed text rows give one rectangle to repaint.
2. The scene is painted from back to front, limited to that rectangle. If one window covers all of it, everything below is skipped.
3. The [canvas](../../programs/desktop/src/canvas.rs) drops commands outside the rectangle and sends the rest in batches of at most 256. Each batch starts with a clip command, so that text cannot spill over other windows.

A host test paints many changes this way and compares each result with a complete repaint.

Apart from the wallpaper, everything is made of filled rectangles and 8×16 bitmap characters. There is no transparency or smoothing. The kernel draws the characters, so one costs a single command. The [draw commands](../syscalls.md#graphics-and-mouse) are part of the syscall reference.

The [terminal model](../../programs/sdk/src/terminal_screen.rs) wraps text at the width of its window, up to 320 columns and 96 rows. It decodes UTF-8 and shows Latin-1 characters, including umlauts; others are skipped. Of the ANSI escape sequences, it follows cursor movement (`ESC[row;columnH`), clearing the screen (`ESC[2J`) and clearing the rest of a line (`ESC[K`), and ignores the others. Resizing does not wrap old text again.

Each terminal keeps 512 lines, of which up to 416 are scrollback. While you are scrolled back, a small bar at the right shows the position, and new output does not move the text.

## Copying and pasting

The [clipboard](../../programs/desktop/src/clipboard.rs) belongs to the desktop and holds as much as one terminal keeps. It is lost when the desktop ends.

Programs only read keys, so pasting types the text: the desktop asks the kernel which key gives which character in the current layout and sends those keys, with shift where needed. For `[ ] { } \ | @ ~` it uses the same [private codes](../drivers.md#keyboard-layouts) as the keyboard driver does for AltGr. Characters the layout cannot produce, such as `é`, are pasted as `?`.

A terminal holds 128 keys. When it is full, the desktop continues once the program has read them all. Until then, other keys for that window are ignored. Ctrl+C cancels the paste, and the kernel drops the keys that the stopped program has not read, so that they do not end up in the shell.

## Window sizes

The desktop reports each terminal window's columns and rows to the kernel, so that programs such as the editor can use the whole window. Graphical windows instead receive their content dimensions through the GUI protocol.

## Graphical applications

The **Calculator** menu starts `/bin/calc` directly, without a shell. **Notepad** starts `/bin/notepad`, **File Explorer** starts `/bin/explorer`, **Task Manager** starts `/bin/taskmanager`, and **Control Panel** starts `/bin/control-panel` the same way. On the Galaxy Tab, **Wi-Fi** starts `/bin/wifi`, where nearby networks, signal strength, a password and connection status can be used. The desktop paints their frames and routes mouse and keyboard events through the existing terminal byte channels. The shared `mantos-gui` toolkit defines the drawing and framing format; see the [calculator guide](calculator.md#gui-toolkit-and-ipc) and [notepad guide](notepad.md). The desktop remains the exclusive framebuffer owner, and closing the window ends the application.

Calculator-sized frames use the original 128-command payload. Applications can opt into larger frames with dynamically mapped desktop storage and GUI text-run commands. The desktop expands UTF-8 text runs into clipped glyph commands, so the notepad can render a full text window without a second framebuffer owner or a new kernel ABI.

## Screen sizes

The menu offers those of 1024×768, 1280×720, 1280×800, 1280×1024, 1360×768, 1440×900, 1600×900, 1680×1050, 1920×1080, 1920×1200, 2560×1440 and 2560×1600 that the display supports. The [Galaxy Tab S](../galaxy-tab.md) offers none: there the desktop works with 1280×800 and the screen draws it with 2560×1600 pixels, so the menu has no **Screen size**. Without a saved choice, the desktop keeps the size the system starts with, 1920×1080 on the PC. If the display does not support a size, nothing changes. 1366×768 is missing because QEMU's display only accepts widths that are a multiple of 8.

`/MantOS/conf/desktop.yml` contains the size of the screen:

```yaml
screen:
  width: 1280
  height: 720
```

You can edit it, also with other sizes from 800×600 to 2560×1600. Those have no wallpaper unless you add one.

When the size changes, windows that fill the screen or half of it do so again, an arrangement made with F6 is repeated, and all other windows are moved so that they stay visible. Below a width of 1200, the taskbar is more compact.

## Wallpapers

At startup and after each change, the desktop loads the picture for the current size from the disk, for example `/wallpapers/1280x720.bmp`. If it is missing, damaged or has another size, the desktop paints a plain sky.

**To use your own picture,** save it as a BMP file with 256 colors (8 bits per pixel) in exactly the size of the screen, and replace the file in [programs/desktop/wallpapers](../../programs/desktop/wallpapers/) before building the disk image. Run-length compression is optional. The welcome text is drawn on top of it, so keep the left side calm and dark.

[make_wallpapers.py](../../tools/misc/make_wallpapers.py) draws the original pictures. It renders the forest and the stars for each size instead of stretching one image. The mantis is plain text in [mantis.txt](../../programs/desktop/assets/mantis.txt). The script takes about ten seconds and overwrites the files, including your own.

To offer another size, add it to `SIZES` in that script and in [scene.rs](../../programs/desktop/src/scene.rs), and run the script. A test checks that every size in the menu has a valid picture and that nothing in the taskbar overlaps.

## Logo and font

The logo and the taskbar icon are tables of rectangles in [assets](../../programs/desktop/assets/), generated by [make_desktop_assets.py](../../tools/misc/make_desktop_assets.py). The logo is scaled to the screen. On a screen with two pixels per program pixel, such as the Galaxy Tab, the icons, the crosses of the windows, the taskbar mark and the battery are smooth shapes drawn at full resolution ([icons.rs](../../programs/desktop/src/icons.rs), `icons.dat` from the same script). Run the script again after changing a design value and commit its output.

The font is [Spleen](https://github.com/fcambus/spleen) 8×16 by Frederic Cambus, converted with [make_font.py](../../tools/misc/make_font.py). The line below the logo uses its 12×24 size. Spleen has a BSD 2-Clause license: distribute [SPLEEN-LICENSE.txt](../../kernel/shared/assets/SPLEEN-LICENSE.txt) with MantOS images.

## Source map

| File | Responsibility |
| --- | --- |
| [main.rs](../../programs/desktop/src/main.rs) | Process entry, graphics query, and panic handling |
| [desktop.rs](../../programs/desktop/src/desktop.rs) | Main loop, keys, mouse, and shell processes |
| [scene.rs](../../programs/desktop/src/scene.rs) | Appearance, clickable areas, and repaint areas |
| [session_manager.rs](../../programs/desktop/src/session_manager.rs) | Terminal and GUI window order, movement, resizing, snapping, hiding, and layouts |
| [gui_screen.rs](../../programs/desktop/src/gui_screen.rs) | Incremental GUI frame decoding and latest-frame storage |
| [wallpaper.rs](../../programs/desktop/src/wallpaper.rs), [bmp.rs](../../programs/desktop/src/bmp.rs) | Loading and painting the wallpaper |
| [logo.rs](../../programs/desktop/src/logo.rs) | Logo and the arrangement of the welcome screen |
| [settings.rs](../../programs/desktop/src/settings.rs) | The saved screen size |
| [canvas.rs](../../programs/desktop/src/canvas.rs) | Colors, text, and draw-command batches |
| [terminal_screen.rs](../../programs/sdk/src/terminal_screen.rs) | Shared terminal text, wrapping, scrolling, editing, and selecting |
| [clipboard.rs](../../programs/desktop/src/clipboard.rs) | Copied text and pasting it as keys |
| [geometry.rs](../../programs/desktop/src/geometry.rs) | Re-export of the shared GUI rectangle type |

See [Graphics](../graphics.md) for the way from here to the screen.

## When changing something

- Kernel code that produces work for a program must wake the waiting programs (`sched::notify`). A program must look for all its work before it waits.
- The codes `0x60` to `0x67` stand for characters that need AltGr. The keyboard driver creates them, and the desktop pastes with them.
- Assets end in `.dat`, because `.gitignore` excludes `*.bin`. The `.gitattributes` files beside them keep Git from changing their bytes.
- After changing the design, run `python3 tools/misc/make_wallpapers.py` or `python3 tools/misc/make_desktop_assets.py` and commit the output.
- The Spleen font requires [its license text](../../kernel/shared/assets/SPLEEN-LICENSE.txt) to be distributed with MantOS images.

## Known limits

- Ctrl+C does not stop programs that were started with `spawn`, nor programs in the text console. Such a program also competes with the shell for keys.
- The editor redraws its whole window after every key, and the mouse wheel does not scroll its file.
- AltGr does not type `€`, `²`, `³` or `µ`.
- Resizing does not wrap old text again.
- Only tested with the display adapter and mouse of QEMU, not on a real PC.

## Build, test and install

Run `make desktop_image`, `make calculator_image`, `make notepad_image`, `make explorer_image`, `make taskmanager_image`, and `make control-panel_image` from the repository root to build the executables. The normal `copystuff` target installs them as `/bin/desktop`, `/bin/calc`, `/bin/notepad`, `/bin/explorer`, `/bin/taskmanager`, and `/bin/control-panel` in `mantoshdd.img`, and the wallpapers in `/wallpapers`. The desktop and the kernel must be updated together, because older kernels refuse the character and clip commands.

Run the tests on the host in `programs/desktop`. This target needs no C compiler:

```sh
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
cargo test --target x86_64-unknown-linux-musl
```