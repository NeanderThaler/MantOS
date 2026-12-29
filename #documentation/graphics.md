# Graphics

The shared drawing code in [graphics.rs](../kernel/shared/src/graphics.rs)
works on a canvas in memory. The target owns the canvas and presents it to a
display. Programs use the graphics system calls listed in
[syscalls.md](syscalls.md#graphics-and-mouse).

[screen.rs](../kernel/shared/src/screen.rs) decides which program has the screen
and answers these calls. Each machine only provides the `Screen` trait: the
picture of a program, presenting it, and the mode and pointer where it has them.

## PC framebuffer

The 32-bit [pre-kernel graphics probe](../boot/kernelCpp/Graphics.cpp) records
the QEMU DISPI mode at `0x8000`. On other adapters it sets the largest mode up to
1920×1080 with 32-bit pixels through the VESA BIOS and records that instead. The
kernel cannot change such a mode: it stays in it, draws the 80×25 text console
itself, and maps the framebuffer write-combining. The Rust
[framebuffer driver](../kernel/x64/src/drivers/framebuffer.rs) validates that
record and maps the linear framebuffer at virtual address `0x20000000`.

The back buffer uses physical address `0x1000000` and virtual address
`0x22000000`, outside the addresses of processes. Each buffer mapping reserves 16 MiB. The actual frame size is
`pitch × height`; the initial mode is 1920×1080 with 32-bit pixels. Other modes
from 800×600 to 2560×1600 are accepted when the width is a multiple of eight
and the frame fits.

Graphics ownership belongs to one process. The desktop releases it when it
exits, and the [text-mode driver](../kernel/x64/src/drivers/text_mode.rs) restores
the VGA text display. A second desktop cannot take ownership while the first
is running.

## Drawing and the desktop

A draw call contains at most 256 commands: rectangle, pixel, glyph, or clip.
The kernel checks the complete batch before drawing and copies it in batches of
32. The canvas clips drawing and tracks a dirty region. Presentation copies only
that region to the framebuffer.

The [desktop program](../programs/desktop/) is a separate user process. It owns
the framebuffer and provides up to four windows. Windows can be terminal
shells, the calculator, or notepad. The desktop supports focus and z-order,
title-bar dragging, resizing, hiding, edge snapping, a one-time arrangement with F6, a taskbar,
wallpapers, and a 16×16 kernel cursor overlay. Each terminal has its own `msh`
process and input and output queues.

Terminal text uses the shared 8×16 font. A terminal can show up to 320 columns
and 96 rows and keeps 512 lines including scrollback. GUI applications use the
framed drawing protocol in [programs/gui](../programs/gui/) and can use
anonymous memory for large frames. Controls and file formats are in the
[desktop guide](programs/desktop.md).

```mermaid
flowchart LR
    A[Desktop program] --> B[Draw commands]
    B --> C[Shared canvas]
    C --> D[Dirty region]
    D --> E[Framebuffer driver]
    E --> F[QEMU DISPI display]
    A --> G[Terminal and GUI processes]
```

## Raspberry Pi display

The [Pi screen driver](../kernel/arm/rust/src/screen.rs) uses a 240×240 ST7789
panel over SPI0 at 4 MHz. Programs draw into a 32-bit RGB canvas. The driver
converts changed pixels to RGB565 and sends only changed rows and columns. It
allows interrupts between rows because a full transfer is slow.

The [system image](../kernel/arm/rust/src/system.rs) gives the screen to the
`status` program. The status program shows CPU, memory, network, and process
information. The last picture remains visible when the owner ends.

The panel wiring, orientation, and board checks are in
[st7789-display.md](st7789-display.md). The board validation history is in
[raspberry-pi.md](raspberry-pi.md).

## Known limits

- The PC framebuffer path is for QEMU's DISPI adapter. Generic GPU drivers, VBE
  mode setup, multiple monitors, and hardware acceleration are not present.
- The desktop has no transparency, animation, DPI scaling, or hardware cursor.
- The Pi panel uses SPI and sends changed regions only. GPIO18 is not used for
  backlight control.
- Physical display results are recorded in [st7789-display.md](st7789-display.md).
- For later work, see [roadmap.md](roadmap.md).