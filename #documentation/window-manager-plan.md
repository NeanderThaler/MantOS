# Window manager and multiple-shell plan

## Goal

Turn the current demo desktop into a small graphical session manager with:

- Multiple independent shell windows, each running its own `msh` process.
- Window focus and z-order, title-bar movement, bottom-right resize handles, and close buttons.
- A taskbar with buttons for starting a shell and other installed programs.
- A software cursor that follows relative PS/2 mouse movement smoothly without redrawing the whole desktop for cursor-only motion.

The first implementation target is QEMU's existing 1920×1080 DISPI framebuffer. It is not a full GPU, multi-monitor, or production window-system design.

## Current constraints

- `desktop` is one user process with four demo windows and no shell association.
- Keyboard input and console output are global. A second `msh` cannot currently have independent input or output.
- The process table and scheduler currently have eight user slots; `webserver` and `telnetd` also remain running.
- Full-frame presentation copies the complete 1920×1080 back buffer. Cursor-only movement should not require that copy.
- Fixed low-RAM scheduler stacks and the process pool must be moved/expanded together; changing only process constants would overlap graphics structures.

## Architecture

```mermaid
flowchart LR
    K[PS/2 keyboard] --> D[desktop focus router]
    M[PS/2 mouse] --> D
    D --> T[per-terminal input queues]
    S[msh processes] -->|terminal output| T
    T --> W[desktop terminal screens]
    W --> C[framebuffer back buffer]
    C --> F[DISPI framebuffer]
    D -->|cursor overlay| F
```

### Process and terminal model

- Expand to eight user-process slots. The initial layout reserves four terminal sessions, leaving capacity for the desktop, HTTP server, telnet server, and taskbar-launched programs.
- Move scheduler stacks to `0x500000` and expand the fixed process pool to eight slots at `0x2000000`–`0x4000000`. Update the loader's identity-page-table count and all related layout tests/documentation together.
- Add four kernel terminal records. Each record owns a bounded scancode input queue, a bounded output byte ring, an owner PID, and an optional shell PID.
- `desktop` creates a terminal and launches `/bin/msh` with the terminal ID as its first argument. The shell binds itself to that terminal before producing output.
- A terminal-aware `msh` uses terminal input/output syscalls instead of the global keyboard/VGA console. Ordinary `msh` invocation without a terminal ID keeps the existing console behavior.
- When graphics ownership is active, the kernel shell does not consume keyboard scancodes; `desktop` drains them and sends them only to the focused terminal.

### Terminal syscall contract

New syscalls, leaving all existing numbers unchanged:

| Number | Operation | Purpose |
| --- | --- | --- |
| 35 | `terminal_create` | Allocate a terminal and return its ID. |
| 36 | `terminal_bind` | Bind the calling shell PID to a terminal. |
| 37 | `terminal_send` | Enqueue one scancode for a terminal. |
| 38 | `terminal_read` | Copy pending scancodes to a shell buffer. |
| 39 | `terminal_write` | Append shell output to the terminal ring. |
| 40 | `terminal_recv` | Drain terminal output for the desktop renderer. |
| 41 | `terminal_close` | Close a terminal and detach its shell. |
| 42 | `graphics_cursor` | Move/color the kernel cursor overlay. |
| 51 | `terminal_resize` | Report the visible columns and rows to programs. |

All pointers and lengths are checked against the calling process's mappings. Terminal queues use fixed capacities and explicit full/empty results; no IRQ handler allocates or copies user memory.

### Desktop and window state

Each window record contains geometry, visibility, z-order, focus, optional terminal ID, and shell PID. The manager supports:

- Topmost-first hit testing and focus/raise on click.
- Title-bar dragging with screen and taskbar clamping.
- Bottom-right resize dragging with minimum dimensions and the same clamping.
- Close handling that terminates the associated shell and releases the terminal; normal shell exit is reaped by the desktop as well.
- A bottom taskbar with a menu, a New shell button, one button per shell, and layout buttons. The menu also opens the text editor and the process list, each in a shell window.
- Hiding, edge snapping, and grid, large-window and cascade layouts.

The desktop keeps a character screen of up to 240×64 cells per terminal and uses the part its window shows. It drains output rings into that screen, handles newline/carriage-return/backspace, scrolls at the bottom, and renders the 8×16 Spleen bitmap font through a kernel draw command. Resizing changes the wrap width without reallocating memory.

### Smooth cursor

The cursor is a kernel overlay, not pixels baked into the desktop back buffer:

- The back buffer always contains the clean desktop/windows/taskbar.
- Full presentation copies the back buffer and then draws the current cursor overlay.
- Cursor movement copies only the old and new 16×16 regions from the clean back buffer, updates the overlay, and presents those regions.
- Window and output changes repaint and present one rectangle around everything that changed.

## Implementation phases

### 1. Process and terminal foundation

- Expand and relocate the fixed process/scheduler memory layout.
- Add terminal records, queues, binding, and checked syscalls.
- Add focused keyboard routing and terminal-aware `msh` I/O.

Exit criterion: two shell processes can be created with distinct terminal IDs and exchange input/output without sharing the global console.

### 2. Window manager and taskbar

- Replace demo-only windows with terminal-aware records.
- Add focus, move, resize, close, taskbar rendering, and program launch actions.
- Add the bitmap font and terminal screen renderer.

Exit criterion: the desktop can create multiple shell windows, focus them, move/resize them, close them, and launch taskbar programs.

### 3. Cursor and presentation optimization

- Add the kernel cursor overlay and region presentation.
- Separate cursor-only updates from layout/output redraws.

Exit criterion: rapid relative mouse movement updates the cursor without full-frame presentation or visible tearing.

### 4. Validation and documentation

- Host tests for geometry, resizing, queue bounds, terminal screen editing, font indexing, and cursor region clipping.
- QEMU tests for two independent shells, focus routing, moving/resizing, taskbar launch, close/reopen, and cursor movement.
- Recheck HTTP, telnet, compiler, and text-shell behavior.

## Acceptance criteria

1. Two shell windows accept different commands and retain independent output and working directories.
2. Clicking a window focuses its keyboard input; title dragging and bottom-right resizing keep windows on screen.
3. Taskbar buttons start a new shell and installed programs.
4. Closing a shell window releases its process/terminal and permits another shell to be created.
5. Cursor movement follows small relative QMP events smoothly and remains inside the display.
6. Existing networking and compiler workflows still build and run.

## Explicit non-goals

Full Rust compiler support, GPU acceleration, multiple monitors, transparent/animated windows, DPI scaling, hardware cursors, and production-grade window IPC are outside this milestone.
