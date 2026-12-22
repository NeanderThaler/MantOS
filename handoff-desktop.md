# Desktop handoff

## Goal

Give MantOS a graphical desktop that continues the look of the [welcome prototype](./mantos-welcome-prototype.html), using only what MantOS can draw itself.

The chosen design is **Nightfall** with the **Clearing** layouts and the **Small** text style. It is implemented. The [desktop guide](./%23documentation/programs/desktop.md) describes the controls, the code and the artwork.

## Current state

- `desktop` opens on a welcome screen. **New shell** or F2 opens up to four terminal windows, each with its own `msh`.
- Windows can be moved, resized, hidden, closed, snapped to the left, right or top edge, and arranged as a grid, one large window beside the rest, or a cascade.
- The taskbar has a menu, a button per shell, layout buttons and the process count. The System panel lists processes and their CPU time.
- F10 ends the shells and returns to the text console. The desktop can then be started again.
- The kernel has two new draw commands, `GLYPH` and `CLIP`. They extend `SYS_GFX_DRAW`; no syscall was added. **Kernel and desktop must be updated together.**

Three things changed for users: the desktop no longer opens a shell by itself, the Hello button is gone, and the mouse is no longer upside down.

## Design history

| File | Content |
| --- | --- |
| [mantos-desktop-proposals.html](./mantos-desktop-proposals.html) | V1: Nightfall, Console and Cells |
| [mantos-desktop-proposals-v2.html](./mantos-desktop-proposals-v2.html) | V2: five Nightfall variants, including Clearing |
| [mantos-nightfall-1080p.html](./mantos-nightfall-1080p.html) | The Chunky, Fine and Small text styles at actual size |

The memory gauge in V1 is unrealistic. The kernel reports the same image size for every process, so the real desktop shows process slots and CPU time.

## Validation

Recorded on 2026-12-22 with a clean build:

- 15 desktop tests and all kernel and SDK host tests passed. One desktop test checks after each of many changes that repainting only the changed area equals a complete repaint.
- In QEMU, on a copy of the disk image: typing (including umlauts), moving, snapping, resizing, hiding, the three layouts, the menu, the System panel, `exit`, closing, leaving, and starting again.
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

- Programs started from a desktop shell, such as `top` and `hello`, print to the hidden text console. Only output from `msh` itself reaches the window.
- `terminal_write` refuses more than 2,048 bytes at once and `msh` ignores the error, so `cat` of a larger file shows nothing in a window.
- The `msh` editor does not work in a window, because terminals have no clear-screen or cursor control.
- There is no scrollback, and resizing does not wrap old text again.
- The desktop still busy-waits with `yield`.

## Next steps

1. **Send program output to the shell window.** Let a process started from a terminal inherit it, and route its console writes, and later its input, there. `top` is a good test. Decide what happens when the shell exits first.
2. Split large `msh` writes into chunks of at most 2,048 bytes.
3. Add clear-screen and cursor control to terminals, so the editor works.
4. Then add programs to the menu again.

## Take care

- Assets end in `.dat` because `.gitignore` excludes `*.bin`. The `.gitattributes` files beside them keep Git from changing their bytes; without them, `ridges.dat` is treated as text.
- After changing a design value, run `python3 tools/make_desktop_assets.py` and commit its output. It takes under a minute.
- The Spleen font requires [its license text](./kernel64/assets/SPLEEN-LICENSE.txt) to be distributed with MantOS images.
- The saved text screen lies directly behind the graphics back buffer. Check [framebuffer.rs](./kernel64/src/drivers/framebuffer.rs) before moving either.

This work was committed on `feature/msh-mcp-server`. The same folder held unrelated, uncommitted Raspberry Pi work at that time, described in `HANDOFF.md`. Stage files by name and review the diff before committing.
