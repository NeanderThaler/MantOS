# console

`console` shows `/bin/msh` in a full-screen text terminal. It is designed for the Raspberry Pi's 240×240 ST7789 display and also works on larger PC displays. At 240×240 the 8×16 font gives 30 columns and 15 rows.

- Start it with `run /bin/console` in the kernel shell. It needs the screen for itself, so it does not start while the desktop runs.
- Type commands as usual. The raw keyboard scancodes are sent to the terminal in order.
- Page Up and Page Down scroll through 416 lines of history. Any other key returns to the end.
- Ctrl+C is sent to the program in the terminal; it does not end `console`.
- If `msh` ends, a short message is shown and a new shell is started.
- The program needs exclusive access to graphics. It prints an error and returns 1 if graphics are unavailable or smaller than 240×240.

## Drawing

The shared `terminal_screen.rs` model in the SDK handles cells, the cursor, wrapping, control characters, UTF-8 and scrollback without system calls. `view.rs` uses its damage ranges and keeps a snapshot of the visible cells. After each update it compares only the damaged rows, including the old and new cursor rows, and emits a rectangle and glyph only for cells that differ. Commands are sent in batches of at most 256. The first picture clears the whole display, including pixels outside the cell grid; later pictures draw only changed cells. The cursor is drawn as inverse video so it also works on the ARM display. Characters without a glyph are ignored, as on the desktop.

On the ARM kernel, `graphics_present` visits only dirty rows. For each row it compares the new pixels with `SCREEN_SHOWN`, finds the first and last differing columns, updates that range and sends one rectangle to the panel. Thus drawing only changed cells avoids sending a full 240×240 picture. The PC uses the same dirty-region canvas mechanism for its framebuffer presentation.

Output is drained in bounded batches before drawing. If the terminal input queue is full, the raw-byte queue keeps the oldest byte and retries it after the kernel reports space.

## Source and build

The shared [terminal_screen.rs](../../programs/sdk/src/terminal_screen.rs) implements the text model, [view.rs](../../programs/console/src/view.rs) implements damage-driven drawing, [keys.rs](../../programs/console/src/keys.rs) implements ordered input, and [main.rs](../../programs/console/src/main.rs) connects the terminal and event loop. Build with `make console_image`; `make copystuff` installs the executable as `/bin/console`. Host tests run with `cargo test --target x86_64-unknown-linux-gnu` in `programs/console`.

The shared ring holds 512 lines: up to 416 history lines plus the visible grid. The storage supports up to 320 columns and 96 rows; larger displays are rejected with a message rather than overflowing a buffer. USB keyboard support is a separate task; this program only consumes scancodes already delivered by `sdk::read_char`.
