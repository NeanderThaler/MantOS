# Desktop

`desktop` is a separate user-mode graphical process. It uses the [MantOS SDK](sdk.md) to query the framebuffer, draw through kernel syscalls, and consume mouse events. The kernel shell starts `/bin/desktop`; the process is not part of the text-mode `msh` shell.

## Startup and rendering

The entry point in [main.rs](../../programs/desktop/src/main.rs) calls `app_main()`, which requests a `GraphicsInfo` structure and returns status `1` if graphics information is unavailable. On success it enters [desktop.rs](../../programs/desktop/src/desktop.rs).

The desktop owns a canvas with room for 256 draw commands. Pixels and rectangles are queued and flushed through `graphics_draw`; `graphics_present` publishes the completed frame. A failed draw or presentation terminates the process with status `1`. The canvas uses the reported dimensions and color masks rather than assuming a pixel format.

The main loop drains relative mouse events, moves a 16×16 cursor within the framebuffer, updates the window manager, and redraws after changes. Mouse overflow events are ignored, and the loop yields when no redraw is needed. The cursor is a kernel overlay: cursor-only movement restores and presents just the old and new 16×16 regions, while window/layout changes perform a full back-buffer redraw.

## Terminal window manager

[session_manager.rs](../../programs/desktop/src/session_manager.rs) implements a fixed-capacity window manager with at most four terminal windows. The desktop creates a terminal and starts `/bin/msh` with its ID; each shell has independent input, output, and working-directory state. The current features are:

- focus and z-order changes when a window is clicked;
- title-bar dragging with screen and taskbar clamping;
- bottom-right resizing with minimum dimensions and screen clamping;
- close buttons that terminate the shell and release its terminal;
- automatic cleanup when a shell exits normally;
- Shell and Hello taskbar buttons for starting programs;
- terminal text rendering with wrapping, scrolling, backspace, and window-body clipping.

The desktop routes keyboard scancodes only to the focused terminal. While graphics are active, other processes cannot consume the global keyboard queue. See the [window manager plan](../window-manager-plan.md) and [graphics plan](../graphics.md) for the architecture and remaining work.

## Source map

| File | Responsibility |
| --- | --- |
| [main.rs](../../programs/desktop/src/main.rs) | Process entry, graphics query, and panic handling |
| [desktop.rs](../../programs/desktop/src/desktop.rs) | Canvas batching, terminal/process lifecycle, cursor, mouse loop, and presentation |
| [session_manager.rs](../../programs/desktop/src/session_manager.rs) | Terminal window state, focus, movement, resizing, taskbar, clipping, and tests |
| [terminal_screen.rs](../../programs/desktop/src/terminal_screen.rs) | Fixed terminal text model, wrapping, scrolling, and editing |
| [font.rs](../../programs/desktop/src/font.rs) | Original 5×7 bitmap font |

## Build and install

Run `make desktop_image` from the repository root to build the executable. The normal `copystuff` target installs it as `/bin/desktop` in `mantoshdd.img`. The [SDK](sdk.md) supplies the startup object, linker script, and graphics ABI.
