# GUI toolkit

`mantos-gui` is the small shared library used by graphical desktop applications. It is in [`programs/gui`](../../programs/gui/) and is a path dependency, not a separate executable.

## Drawing

`Canvas` collects up to 128 rectangle, pixel, glyph, and clip commands. Colors are RGB888; the desktop compositor performs the native framebuffer conversion and enforces both content and application clip rectangles. Drawing methods report capacity overflow instead of silently dropping commands. UTF-8 text, tabs, and newlines are supported; glyphs outside the kernel's Latin-1 repertoire are shown as `?`.

The toolkit also provides allocation-free building blocks for other desktop applications:

- `Rect` shares intersection, containment, union, and inset operations with the desktop.
- `Theme::NIGHTFALL` supplies the shared color palette.
- `Button` and `Label` provide hit testing, drawing, and bounded text layout.
- `ListView` provides selection, keyboard/wheel scrolling, and row rendering for file browsers and similar lists.
- `TextBuffer` is a const-generic UTF-8 editing buffer with cursor-boundary-safe insertion and deletion. The default is 256 bytes; the notepad uses a 64 KiB dynamically backed instance.
- `Canvas` and `TextBuffer` have default small capacities and explicit larger const-generic capacities for applications that allocate their storage dynamically.
- `KeyDecoder` turns PC set-1 scancodes into characters, navigation keys, function keys, and modifier state.

These types use fixed capacity and no allocation. Applications remain responsible for their own state and actions; the protocol does not need to change when they add controls.

## Protocol

The `protocol` module defines the desktop/application byte stream:

- Eight-byte input packets carry content-relative mouse positions, raw scancodes, content dimensions, focus, and wheel steps.
- Frames contain an eight-byte header and a 16-bit payload length. Calculator-sized frames contain up to 128 little-endian 24-byte draw commands. `CLIP` limits subsequent commands in the frame; the desktop intersects it with the window content and damage rectangles. Frames are incremental and may be split across terminal reads or writes.
- Applications with dynamically mapped storage can send payloads up to 65,535 bytes. `FrameWriter` and the GUI-only `TEXT_COMMAND` encode UTF-8 text runs; the desktop expands them into ordinary clipped glyphs. Existing rectangle, pixel, glyph, and clip commands are unchanged.
- `InputDecoder` and `FrameDecoder` handle partial packets and frames. A completed application frame replaces the previous frame in the desktop's window model.

See the [calculator guide](calculator.md) for the launch and input flow, and the [syscall reference](../syscalls.md#terminals) for the bounded terminal channels used by this protocol. No new syscall numbers are required.
