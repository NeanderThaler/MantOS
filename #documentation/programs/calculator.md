# Calculator

`calculator` is a graphical desktop application, not a shell. The desktop launches `/bin/calc` from its **Calculator** menu item and hosts it in an ordinary movable, resizable, hideable, and closable window. The application does not acquire the framebuffer; the desktop remains the compositor.

## Controls

- Press F8 in the desktop, or choose **Calculator** from its menu, to open the application.
- Click a button to press it. The display shows the last calculation above the number or result, and supports decimal values with up to three fractional digits.
- Use **C** to clear, **DEL** to erase a digit, **±** to change sign, and **%** to divide the displayed value by 100.
- The operator keys **+**, **−**, **×** and **÷** provide the four operations. **=** evaluates the pending operation.
- The keyboard supports digits, `.` or `,`, `+`, `-`, `*`, `/`, `%`, `=` or Enter for equals, Backspace, and Escape to clear.
- The window title bar provides the usual hide, fill, close, move, and resize controls.

Division by zero shows **Error**. **C** or Escape starts a new calculation.

## GUI toolkit and IPC

The reusable `mantos-gui` crate in [`programs/gui`](../../programs/gui/) provides the fixed-capacity RGB drawing canvas, shared geometry/theme types, buttons, labels, list rendering, UTF-8 text editing, keyboard decoding, input packets, and incremental frame decoders. It uses no allocation and works in `no_std` programs. The calculator uses the shared keyboard decoder; future file-browser and notepad applications can reuse the list and text-buffer controls.

The desktop and application exchange binary messages over the existing terminal byte channels. This keeps graphics ownership with the desktop and avoids adding a second framebuffer owner:

- Desktop to application: fixed eight-byte mouse, key, resize, focus, and wheel packets. Pointer coordinates are relative to the window's content area.
- Application to desktop: length-prefixed frames containing at most 128 24-byte draw commands. A frame replaces the previous frame, so the desktop can repaint after a move, resize, focus change, or uncovered window.
- Colors in frames are RGB888. The desktop converts them to the framebuffer format and clips drawing to the application's content rectangle and any `CLIP` commands in the frame.

The terminal service supplies bounded queues and wakes both sides when more work is available. Closing the window closes the terminal and ends the calculator process.

## Build and test

From the repository root in WSL:

```sh
make calculator_image
```

Run the host tests with:

```sh
cd programs/calculator
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
cargo test --target x86_64-unknown-linux-musl
```

The normal `copystuff` target installs the executable as `/bin/calc` in `mantoshdd.img`.
