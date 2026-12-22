# Graphics and window manager plan

## Status and scope

The current display support includes an 80×25 VGA text console and a QEMU DISPI 1920×1080 32-bit framebuffer path. MantOS boots into the text-mode `K>` shell without activating DISPI. Entering `desktop` starts `/bin/desktop` as a separate user process; the shell remains responsive and can inspect it with `ps`. The user-mode compositor provides up to four independent terminal windows with focus/z-order, title-bar dragging, bottom-right resizing, close buttons, a Shell/Hello taskbar, and a smooth kernel cursor overlay. Each window runs its own terminal-bound `msh` process with independent input, output, and working directory. The kernel owns the framebuffer/back-buffer mappings and exposes checked syscalls for graphics information, batched drawing, dirty-region presentation, mouse events, terminals, and cursor movement. Graphics ownership is exclusive to the desktop PID and released on process exit; repeated `desktop` commands are rejected while that process is running. Draw batches are validated in full before any command is applied, and mouse events are consumed only after the destination buffer is validated. The compositor uses four bounded window command buffers and falls back to direct rendering if a buffer overflows. VBE mode setup, generic GPU drivers, general per-window backing buffers, and production window IPC remain later work.

This is a proposed expansion for the 64-bit Rust kernel. The 32-bit C++ [pre-kernel/intermediary](pre-kernel.md) should remain the one-way boot loader and provide legacy text-mode support. The initial graphical target is a single 1920×1080 display with 32-bit pixels and a kernel-mode window manager. This document does not replace the [64-bit kernel plan](plan.md) or the [networking plan](network.md).

## Reference target and constraints

- Use a VESA BIOS Extensions (VBE) linear framebuffer when the firmware provides a suitable mode. This keeps the renderer independent of a specific GPU where VBE supports the requested resolution.
- For QEMU's standard VGA adapter, use the PCI DISPI interface for 1920×1080; SeaBIOS VBE does not expose that resolution. The current implementation targets this QEMU path, while VBE and other GPU drivers remain later work. PCI and DMA work can share the prerequisites described in the [networking plan](network.md), but graphics does not require a network card.
- Query and set the display mode while firmware services are available, in real mode or through the VBE protected-mode interface. Do not call legacy BIOS services after entering long mode. Pass the resulting mode information through the pre-kernel handoff to the 64-bit Rust kernel in a fixed-width boot-information structure.
- A 1920×1080 32-bit frame is about 8 MiB. Double buffering needs about 16 MiB before window buffers and page tables. Use the mode's pitch, not just its width, when calculating buffer sizes and row addresses.
- The current pre-kernel transition identity-maps the first 64 MiB. A linear framebuffer is often at a high physical address, so its mapping must be added explicitly; do not assume that the existing mapping covers it.
- The current Rust kernel image is padded to 128 KiB and the pre-kernel reads 256 sectors. If the graphics code grows the image, update the image padding/truncation and pre-kernel read length together and add a size check.
- Frame and window buffers need a Rust kernel allocator or fixed pools with checked sizes and explicit lifetimes. The legacy pre-kernel's non-reclaiming bump-allocation approach is not sufficient for a long-lived window manager.
- Keep VGA text output available for early diagnostics and fallback. Once graphical mode is active, use the framebuffer API rather than mixing text-memory writes with graphical output.

## Current implementation status

The current `master` implements the QEMU DISPI milestone:

- The 32-bit pre-kernel discovers the QEMU VGA PCI device, enables its memory BAR, and records a validated graphics-information structure at `0x8000`.
- The Rust kernel maps the linear framebuffer at virtual address `0x20000000` and activates DISPI.
- A full-size back buffer is selected from a usable E820 RAM range, explicitly mapped at virtual address `0x30000000`, and used by the clipped canvas renderer. The current fixed candidate is physical `0x1000000`; initialization fails safely if that range is not usable.
- The `/bin/desktop` process consumes PS/2 mouse events through `SYS_GFX_MOUSE`, moves a cursor with button colors, and redraws changed regions through checked syscalls. The kernel retains ownership of the framebuffer and back buffer. Relative QMP input events are used for testing; overflow packets are rejected. Use small relative QMP events for deterministic tests.
- Up to four terminal windows demonstrate overlapping z-order, focus highlighting, title-bar dragging with screen/taskbar clamping, bottom-right resizing with minimum dimensions, and close buttons. The user-mode manager uses fixed-capacity window records and sends batched draw commands to the kernel.
- Terminal output is rendered with an original 5×7 bitmap font into a fixed 40×15 screen model and clipped to the visible window body. Resizing changes the visible viewport without reallocating the screen model.
- The kernel cursor is an overlay rather than pixels baked into the clean back buffer. Cursor-only movement restores and presents only the old and new 16×16 regions. The kernel and compositor track clipped dirty regions; layout changes invalidate the full frame, while terminal changes redraw only the affected region.
- Four bounded per-window command buffers cache clipped drawing commands for compositor replay. If a command buffer overflows, that window is rendered directly instead of exceeding the fixed storage.

QEMU validation confirmed text-shell startup, `desktop` process creation, rejection of an immediate duplicate launch, a responsive `K>` prompt and `ps` while only one desktop runs, 1920×1080 back-buffer presentation, bounded relative cursor movement, and pixel changes after mouse input. The latest isolated tests also confirmed old/new cursor-region restoration, focused terminal redraws without changes to the other window, creation of a second shell window, and window cleanup. Physical GPU and VBE behavior remain untested.

## Proposed architecture

```mermaid
flowchart LR
    A[VBE or PCI display driver] --> B[Framebuffer driver]
    C[Keyboard and mouse drivers] --> D[Input event queue]
    B --> E[Software renderer]
    D --> F[Window manager]
    E --> F
    F --> G[Double-buffer compositor]
    G --> B
```

The framebuffer driver owns the mode description and device memory mapping. The renderer draws primitives into a canvas. The window manager owns window state, focus, and z-order. The compositor renders visible windows and the cursor into a back buffer, then presents that buffer to the framebuffer.

### Proposed source layout

The exact filenames can change, but the responsibilities should remain separate:

```text
boot/                         # firmware mode query/set, if done before long mode
boot/kernelCpp/               # 32-bit pre-kernel/intermediary and legacy support
kernel/x64/src/
├── drivers/
│   ├── framebuffer.rs        # mapped framebuffer and pixel operations
│   ├── mouse.rs              # PS/2 mouse input and event production
│   └── gpu.rs                # optional PCI GPU driver fallback
└── gfx/
    ├── mod.rs                # graphics initialization and public interface
    ├── mode.rs               # mode and pixel-format description
    ├── canvas.rs             # clipped drawing and blitting
    ├── font.rs               # bitmap font rendering
    ├── window.rs             # window state and lifetime
    ├── window_manager.rs     # z-order, focus, movement, and events
    └── compositor.rs         # back buffering, dirty regions, and presentation
```

Add new source directories to the build discovery in [Makefile](../Makefile) when implementing them. Do not assume that a new directory is included automatically.

## Display and framebuffer work

| Area | Required work |
| --- | --- |
| Mode setup | Enumerate modes, select 1920×1080 with a linear framebuffer and a known pixel format, set the mode, and record width, height, pitch, bits per pixel, physical framebuffer address, and color masks. |
| Firmware handoff | Pass a validated graphics-information structure to the Rust kernel. Include enough information to map and use the framebuffer without calling firmware again. |
| PCI fallback | Enumerate display-class PCI devices, decode and map BARs, enable the required device functions, and program the mode through the device registers. |
| Memory mapping | Map the physical framebuffer and back-buffer memory with explicit page tables and appropriate cache attributes. Handle any required memory barriers or volatile accesses. |
| Buffer allocation | Add checked frame and window-buffer allocation with stable lifetimes, or fixed pools sized for the supported windows. Account for pitch padding and double buffering. |
| Framebuffer API | Provide dimensions, pitch, pixel format, clipped pixel writes, rectangle fills, blits, and presentation. Reject out-of-bounds coordinates and unsupported formats. |

Do not use a fixed framebuffer address such as `0xA0000` for a high-resolution linear mode. Use the address returned by mode setup or the GPU driver. Also do not assume a particular byte order for 32-bit pixels; use the reported red, green, and blue masks.

## Software rendering

Start with a software renderer rather than GPU acceleration:

- Fill rectangles, draw pixels, blit canvases, and clip drawing to the destination bounds.
- Render a small bitmap font for window titles, labels, and diagnostics.
- Keep a canvas abstraction so a window can render into its own buffer before compositing.
- Use dirty rectangles for the first compositor optimization. A full-screen redraw is acceptable as an initial correctness milestone.
- Define pixel-format conversion and clipping tests before adding fonts or more complex drawing.

## Window manager

The first window manager is the separate `/bin/desktop` user process. It is single-display and software-composited through checked kernel syscalls. It supports overlapping terminal windows, z-order, movement, resizing, closing, a taskbar, focused keyboard routing, and a mouse cursor. The taskbar Shell button creates another shell window; Hello launches the installed example program.

### Window state

Each window needs an identifier, bounds, visibility, z-order, focus state, optional backing canvas, and drawing or event callbacks. Window creation must validate dimensions and allocate buffers with checked sizes. Window destruction must not leave the compositor or input queue holding a dangling pointer.

### Input and focus

- Use the existing PS/2 mouse event queue and keyboard input path. The mouse driver supplies IRQ12 handling and bounded packet events; the window manager should consume them outside interrupt context.
- Put interrupt handlers on bounded event queues; perform hit testing, focus changes, and window drawing outside interrupt context.
- Route pointer events to the topmost visible window containing the point, accounting for clipping and window borders.
- Route keyboard events to the focused window and define what happens when no window is focused.

### Compositing

- Render the desktop background, visible windows in z-order, and the cursor into a back buffer.
- Present the back buffer to the linear framebuffer, initially with a full copy and later with dirty rectangles.
- Use double buffering or another explicit synchronization strategy to avoid exposing partially drawn frames.
- Define timer and vertical-synchronization behavior. Do not block or allocate in an interrupt handler while waiting for a frame.

The current Rust kernel interface provides `SYS_GFX_INFO`, `SYS_GFX_DRAW`, `SYS_GFX_PRESENT`, `SYS_GFX_MOUSE`, terminal syscalls 35–41, and `SYS_GFX_CURSOR` (42). Drawing is batched into at most 256 commands per call, and all user pointers are checked against the active process's mappings. Terminal records provide bounded input/output queues and owner/shell binding; the desktop reaps exited shells and releases their terminals. Additional general window applications require a later window-management IPC/shared-memory design.

## Implementation phases

### 0. Define the graphics contract

- Specify the graphics-information handoff, framebuffer API, canvas API, window records, and input events.
- Select and verify a QEMU display configuration that can expose the required VBE mode. Record its actual pitch, pixel format, and framebuffer address.
- Decide whether the first version uses VBE only or also includes the PCI GPU fallback.
- Add tests for invalid modes, unsupported pixel formats, buffer-size overflow, and clipping.

Exit criterion: the mode handoff and graphics interfaces are specified, and a test configuration for 1920×1080 is available.

### 1. Establish graphical mode and memory mapping

- Query and set the display mode before entering long mode, or implement the PCI fallback.
- Pass mode information to the 64-bit Rust kernel and map the framebuffer and back buffer explicitly.
- Implement bounded pixel writes and rectangle fills, with serial diagnostics for mode and mapping failures.

Exit criterion: the Rust kernel can draw test pixels at the corners and center of a 1920×1080 framebuffer without a page fault or out-of-bounds access.

### 2. Add the software renderer

- Implement clipping, blitting, rectangle drawing, bitmap fonts, and pixel-format handling.
- Render a simple desktop and diagnostic text through the framebuffer API.
- Keep the VGA text driver available as a fallback and for boot-time diagnostics.

Exit criterion: a test canvas can draw overlapping rectangles and text correctly at the target resolution.

### 3. Add input and the window manager

- Connect the PS/2 mouse event queue alongside the existing keyboard support.
- Implement window creation, movement, resizing, z-order, focus, clipping, and destruction.
- Route pointer and keyboard events to the appropriate window without doing complex work in IRQ handlers.

Exit criterion: a user can move and focus overlapping test windows with the mouse and keyboard, and closing a window does not corrupt the compositor.

### 4. Add compositing and presentation

- The fixed back buffer, cursor overlay, dirty-region presentation, and bounded compositor command buffers are implemented; general per-window pixel backing canvases remain later work.
- Define timer or vertical-synchronization behavior after the initial double-buffering milestone.
- Test overlapping windows, clipping, focus changes, and rapid input while frames are being presented.

Exit criterion: the window manager presents complete 1920×1080 frames without tearing, stale pointers, or kernel panics during the test scenarios.

### 5. Harden and extend

- Optimize dirty-region updates and frame scheduling after correctness is established.
- Add user-mode window applications through syscalls and a carefully designed shared-buffer interface.
- Add multiple monitors, DPI scaling, transparency, animations, and hardware acceleration only as separate milestones.
- Validate supported physical GPUs separately from QEMU.

## Validation plan

Use host-side tests for mode parsing, size calculations, clipping, and pixel-format conversion, plus QEMU integration tests for the complete display path. A possible QEMU starting point is:

```sh
qemu-system-x86_64 -hda mantoshdd.img -serial file:serial64.log -vga std
```

Use a graphical QEMU display or VNC on the host to inspect the result. Verify at least:

- Mode setup reports 1920×1080 and a usable pitch, pixel format, and framebuffer address.
- Framebuffer mapping works for the full frame, including rows affected by pitch padding.
- Rectangle, blit, clipping, and font rendering produce the expected pixels.
- Window move, resize, z-order, focus, and close operations remain correct with overlapping windows.
- Keyboard and mouse events reach the correct window, and interrupt handlers only enqueue events.
- Double buffering and presentation do not expose incomplete frames.
- Existing serial, keyboard, storage, module, and program-execution behavior remains intact.

Do not claim physical-GPU support until the selected hardware has been tested.

## Explicit non-goals for the first version

- 3D acceleration, GPU compositing, multiple monitors, and hardware cursors.
- Transparent or animated windows, DPI scaling, and a complete desktop environment.
- User-mode window applications or shared-memory rendering before the syscall and memory interfaces are designed.
- Hot-unloading a display driver or freeing window buffers while the compositor or device still uses them.
