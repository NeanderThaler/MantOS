# Desktop handoff

## Goal

Give MantOS a graphical desktop that continues the look of the [welcome prototype](./mantos-welcome-prototype.html), using only what MantOS can draw itself.

The chosen design is **Nightfall** with the **Clearing** layouts and the **Small** text style. It is implemented. The [desktop guide](./%23documentation/programs/desktop.md) describes the controls, the code and the artwork.

## Current state

- `desktop` opens on a welcome screen. **New shell** or F2 opens up to four terminal windows, each with its own `msh`.
- Windows can be moved, resized, hidden, closed, snapped to the left, right or top edge, and arranged as a grid, one large window beside the rest, or a cascade.
- The taskbar has a menu, a button per shell, layout buttons and the process count. The System panel lists processes and their CPU time.
- F10 ends the shells and returns to the text console. The desktop can then be started again.
- Programs started from a shell use its window for output and keys. `top`, `hello` and the `msh` editor work there. The menu opens the editor and `top` directly.
- Closing a window ends its shell and all programs started in it, so nothing keeps running unseen.
- Ctrl+C stops the program in the active window. Shift+PageUp, Shift+PageDown and the mouse wheel scroll through up to 416 earlier lines.
- Text can be selected with the mouse, copied with Ctrl+Shift+C or a right click, and pasted with Ctrl+Shift+V or a right click. Pasting works in the shell, the editor and every other program that reads keys.
- The menu changes the screen size, from 1024×768 to 2560×1440, while programs keep running. The choice is saved in `/DESKTOP.CFG`.
- The wallpaper is a BMP file on the disk, one for each size. See the [desktop guide](./%23documentation/programs/desktop.md#wallpapers) for using other pictures.
- The desktop, shells, servers and the kernel shell sleep until something happens.
- `SYS_GFX_DRAW` has two new commands, `GLYPH` and `CLIP`. Syscalls 51 and 52 report the size of a terminal, 53 waits for an event, 54 stops the foreground program, 55 reads a part of a file, 56 draws an image, and 57 sets the screen size. **The kernel and all programs must be updated together.**

Three things changed for users: the desktop no longer opens a shell by itself, the Hello button is gone, and the mouse is no longer upside down.

## Design history

| File | Content |
| --- | --- |
| [mantos-desktop-proposals.html](./mantos-desktop-proposals.html) | V1: Nightfall, Console and Cells |
| [mantos-desktop-proposals-v2.html](./mantos-desktop-proposals-v2.html) | V2: five Nightfall variants, including Clearing |
| [mantos-nightfall-1080p.html](./mantos-nightfall-1080p.html) | The Chunky, Fine and Small text styles at actual size |

The memory gauge in V1 is unrealistic. The kernel reports the same image size for every process, so the real desktop shows process slots and CPU time.

## How programs reach a window

Every process has a console: a terminal number, or 0 for the VGA screen. A new process inherits it, and `terminal_bind` sets it for a shell. [console_syscall.rs](./kernel64/src/arch/x86_64/console_syscall.rs) sends the ordinary console calls to the right place, so programs need no changes.

- A writer waits while its terminal is full. The desktop empties it in every round.
- Clearing the screen and moving the cursor travel through the terminal as ANSI sequences.
- Closing a terminal ends its programs. A program that ends the desktop from inside a window, such as `top` with `kill`, ends as well.

## How programs wait

`sdk::wait_event` sleeps until any event or a time limit. The kernel calls `sched::notify` for keys, mouse, terminals, network packets, and process starts and ends, which wakes every waiting thread. Each thread has a flag for an event since its last wait, so none is lost between looking for work and sleeping.

Two rules keep this correct. New kernel code that produces work for a program must call `sched::notify`. A program must look for all its work before it waits; the servers use a `busy` flag for that.

## How pasting works

Programs read key codes, not characters, so the desktop types the copied text. The [desktop guide](./%23documentation/programs/desktop.md#copying-and-pasting) describes it. Keep in mind when changing keyboard code:

- The codes `0x60` to `0x67` in [keyboard_layout.rs](./kernel64/src/drivers/keyboard_layout.rs) stand for the characters `@ [ \ ] { | } ~`. The [keyboard driver](./kernel64/src/drivers/keyboard.rs) creates them for AltGr keys, and the desktop pastes with them. Programs only call `translate` and need to know nothing about AltGr.
- The kernel wakes the desktop when a terminal that refused a key has been read empty.
- The editor now draws only after handling all waiting keys. Otherwise it would redraw its window for every pasted character.

## Validation

Recorded on 2026-12-22 with a clean build:

- 33 desktop tests and all kernel, SDK, `msh`, `top` and server host tests passed. One desktop test checks after each of many changes that repainting only the changed area equals a complete repaint.
- In QEMU, on a copy of the disk image: typing (including umlauts), moving, snapping, resizing, hiding, the three layouts, the menu, the System panel, `exit`, closing, leaving, and starting again.
- Also in QEMU: `hello` and `top` in a window, `cat` of a 45 KB file, editing and saving a file while the window changed size, closing windows with running programs, `top` ending the desktop, and ten restarts in a row. No process was left behind.
- Idle CPU use of QEMU fell from 100% to 2–5% of a host core. Keys and mouse became slightly faster, and web requests did not become slower.
- Ctrl+C stopped `top` and a program that never waits. Web and telnet clients were served in bursts and next to a busy program. The regression test passed three times in a row.
- The wheel scrolled active and covered windows in both directions in QEMU, while moving and dragging still worked.
- A 9,288-character file with umlauts and long lines was selected through the scrollback, pasted into the editor and saved; the result was identical. Six pasted commands ran in order in another shell. Pasting into a program that never reads keys used no extra CPU time, and Ctrl+C left a clean prompt.
- AltGr typed all eight characters in the text console, the shell and the editor, also when the host reports AltGr as Ctrl+Alt. A second `webserver` or `telnetd` ends with a message, and the first one keeps running.
- All eleven screen sizes were chosen one after another in QEMU. Each appeared within about a second, most within 0.1 seconds. The size survived leaving the desktop and a restart. The forest at 1920×1080 is exactly the one from before.
- Also tested: windows and arrangements across changes, an own uncompressed picture, a damaged one, one of the wrong size, no wallpaper folder, an impossible size in the settings, and a display with only 8 MB, which refuses 2560×1440.
- The text console still works as before, including the editor and serial output.
- `tools/qemu_regression.py` and `tools/check_syscall_abi.py` passed.
- Under QEMU without hardware acceleration, dragging kept up with the mouse. A full-screen redraw took about 0.4 seconds.

Not tested: real hardware, display adapters other than QEMU's, and `make runMant` with the user's `mantoshdd.img`.

## Build and test

In WSL, from the repository root:

```sh
make runMant                              # needs sudo to mount the image; then type: desktop

cd programs/desktop
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
cargo test --target x86_64-unknown-linux-musl
```

The musl target is used because this WSL has no `cc`. The same command works in `kernel64` and `programs/sdk`.

For automated checks, start QEMU with a monitor socket and use `sendkey`, `mouse_move`, `mouse_button` and `screendump`. The default keyboard layout is German, so `sendkey y` types a `z`.

## Known limits

- An interactive program started with `spawn` competes with the shell for keys, and Ctrl+C does not stop it.
- Ctrl+C does not stop programs in the text console.
- In the editor, the wheel shows the output from before it was started, not other parts of the file. The next key returns to the editor.
- More than about four web clients at once wait up to 6 seconds, because the server has four connections and refused ones retry slowly. This was so before.
- The editor redraws its whole window after every key.
- The clipboard exists only inside the desktop. Text on the welcome screen, title bars and the System panel cannot be selected.
- AltGr does not type `€`, `²`, `³` or `µ`.
- Resizing does not wrap old text again.
- `demo` still draws continuously and keeps the CPU busy.

## Next steps

1. Try the desktop on real hardware. Check a mouse with a wheel and one without: the driver detects the wheel by the standard sample-rate sequence, which has only been tested with QEMU's mouse.
2. Let the editor redraw only changed rows.

## Take care

- Assets end in `.dat` because `.gitignore` excludes `*.bin`. The `.gitattributes` files beside them keep Git from changing their bytes; without them, small tables can be treated as text.
- After changing the design, run `python3 tools/make_wallpapers.py` or `python3 tools/make_desktop_assets.py` and commit the output.
- The kernel maps 16 MiB for each of the two screen buffers at startup, whatever size is used. New processes copy that mapping, so it must not change later.
- The file system can only create short 8.3 names. Files with long names must come from the build.
- The Spleen font requires [its license text](./kernel64/assets/SPLEEN-LICENSE.txt) to be distributed with MantOS images.
- The saved text screen lies at the end of the memory for the graphics back buffer. Check [framebuffer.rs](./kernel64/src/drivers/framebuffer.rs) before moving either.

## Branch

The desktop is developed on `feature/nightfall-desktop`, in its own worktree at `C:\Projects\MantOS-desktop`. It branches from `feature/msh-mcp-server` at `cc35f1f`. The main folder holds unrelated, uncommitted Raspberry Pi work; leave it alone.

Git ignores disk images, so each worktree needs its own `mantoshdd.img`. This one has a copy made on 2026-12-22; `make runMant` updates the programs and kernel in it.
