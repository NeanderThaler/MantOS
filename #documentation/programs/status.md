# status

`status` shows the state of MantOS on a small display and updates it every second. It is made for the 240×240 ST7789 display of the Raspberry Pi. On the PC it runs as well, in the middle of the screen.

| Part | Meaning |
| --- | --- |
| Top right | Time since the start, in hours, minutes and seconds |
| `CPU` | Share of the last second in which the processor worked |
| `MEM` | Memory used by programs, and all that they can share |
| `NET` | Address of this machine and frames sent and received in the last second, or what is missing: `no cable` or `no adapter` |
| Graph | Processor use of the last 112 seconds |
| List | Number, name, state and processor use of the first seven programs, using a fixed 32-entry usage buffer |

Values are green up to 59%, yellow up to 84% and red above. A program that is starting or has just ended appears at once.

- **On the PC:** run `/bin/status` from the kernel shell and press Esc to end it. In the desktop it stops with a message, because the desktop uses the screen.
- **On the Raspberry Pi:** the [system image](../../kernel/arm/rust/README.md#mantos-with-the-status-display) starts it.

For a list that you can control, use [top](top.md).

## load

`load [percent] [seconds]` keeps the processor busy, so that there is something to see. Without arguments it takes everything for ten seconds. Example: `load 40 30`.

## Source and build

[usage.rs](../../programs/status/src/usage.rs) calculates the shares, [view.rs](../../programs/status/src/view.rs) draws, and [main.rs](../../programs/status/src/main.rs) decides when. The numbers come from system calls 60, 61, 62, 58 and 59, and the picture from calls 18 to 20; see [Syscalls](../syscalls.md). Build with `make status_image load_image`. `make copystuff` installs both programs.
