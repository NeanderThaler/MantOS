# Drivers

## Driver layers

MantOS has two distinct driver layers:

- The **64-bit Rust kernel** is the runtime kernel. Its Rust driver modules use the port-I/O helpers in [port.rs](../kernel/x64/src/drivers/port.rs).
- The **32-bit C++ pre-kernel/intermediary** contains legacy drivers used during boot and the one-way handoff. These are not the runtime kernel's drivers. See the [pre-kernel guide](pre-kernel.md) for their role.

The legacy C++ pre-kernel code directly constructs driver objects and uses x86 port I/O through `inb`, `inw`, `outb`, and `outw` in [cpu/ports.cpp](../boot/kernelCpp/cpu/ports.cpp). Its interrupt-driven drivers register callbacks with `InterruptHandler::register_interrupt_handler()`; its disk driver is synchronous and incomplete.

## 64-bit Rust kernel drivers

The 64-bit Rust kernel has independent Rust driver modules:

- [serial.rs](../kernel/x64/src/drivers/serial.rs): COM1 initialization and output. It waits with a limit for line-status bit 5 before each byte and disables interrupts only for that write. Human-readable serial text is also retained in the shared 16 KiB ring in [text_log.rs](../kernel/shared/src/text_log.rs); the Pi console feeds the same ring. Timestamps are written at line starts, UTF-8 characters stay intact, and overwritten text is reported to log readers.
- [vga.rs](../kernel/x64/src/drivers/vga.rs): volatile 80×25 VGA text output, hardware cursor tracking, backspace erasure, and scrolling.
- [keyboard.rs](../kernel/x64/src/drivers/keyboard.rs): PS/2 set-1 scancode queue and shared keyboard-layout interface.
- [keyboard_layout.rs](../kernel/shared/src/keyboard_layout.rs): English/German QWERTZ translation, including umlauts, `ß`, and shifted punctuation.
- [mouse.rs](../kernel/x64/src/drivers/mouse.rs): PS/2 mouse packet decoding and a bounded event queue on IRQ12.
- [framebuffer.rs](../kernel/x64/src/drivers/framebuffer.rs): QEMU DISPI mode activation, explicit framebuffer/back-buffer mapping, clipped rectangles and characters, and dirty-region presentation.
- [font.rs](../kernel/shared/src/font.rs): 8×16 bitmap font for the graphical desktop.
- [text_mode.rs](../kernel/x64/src/drivers/text_mode.rs): saves and restores the VGA text console around graphics mode.
- [timer.rs](../kernel/x64/src/drivers/timer.rs): 100 Hz PIT tick counter.
- [ata.rs](../kernel/x64/src/drivers/ata.rs): primary-master ATA/IDE PIO sector reads, writes, and flushes. Every wait treats status `ERR` or device fault `DF` as an error.
- [e1000.rs](../kernel/x64/src/drivers/e1000.rs): e1000 receive/transmit rings. Software queues frames with `TDT`; it does not write the card-owned `TDH` while transmission is active.
- [block.rs](../kernel/shared/src/block.rs): block-device interface used by the filesystem.
- [idt.rs](../kernel/x64/src/arch/x86_64/idt.rs): 64-bit IDT, PIC remapping, and IRQ dispatch.

The separate user-mode desktop window manager is described in the [desktop guide](programs/desktop.md); it is a user process, not a kernel driver.

These Rust kernel drivers are implemented and exercised in QEMU. ATA and physical-hardware validation remain pending. New TCP connections on both machines take 32 random bits from the same hashed hardware source as syscall 69; a connection is refused if that source is unavailable. Existing connections keep their sequence numbers.

The 64-bit PS/2 mouse driver enables the second controller port, drains command responses before packet processing, decodes three-byte packets, or four-byte ones if the mouse has a wheel, and queues relative movement, wheel steps and button state for kernel consumers. IRQ12 uses the slave PIC and IDT vector 44. QEMU interrupt delivery and graphical cursor tests pass; physical mouse hardware still needs validation.

The Rust kernel shell and user-mode `msh` both update the VGA hardware cursor as characters are typed. Backspace erases the previous character cell and moves the cursor back, including at a wrapped line boundary. Shift press and release scancodes are tracked so uppercase path components can be entered.

## USB HID input foundation

[kernel/shared/src/hid.rs](../kernel/shared/src/hid.rs) contains hardware-independent boot HID descriptor parsing, keyboard report diffing, USB-to-PS/2 key translation, signed boot mouse reports, and typematic repeat. The PC keyboard hardware repeats held keys; the Pi generates the same press scancodes after 500 ms, then every 40 ms. The ARM [HID class](../kernel/arm/rust/src/hid.rs), [discovery layer](../kernel/arm/rust/src/discovery.rs), and [DWC transport](../kernel/arm/rust/src/dwc.rs) implement boot protocol setup, direct and hub-routed control/interrupt transfers, EP0 negotiation, and hub-port enumeration.

The `mantos-system` image has one USB thread (`usb_thread.rs`) owning the controller, optional LAN9514 network function, and up to four boot keyboards/mice. It starts the network first. Then it gives hub ports 2–5 power and looks at one of them every 10 ms for the first 300 scan steps after start, restart, or a port change; later idle scans use one port every 250 ms. Active discovery remains at 10 ms. A low-speed keyboard is asked at most every 20 ms; it keeps its report until then. For 5 ms after each frame it only lets the other threads run once between two rounds, because the answer usually comes within a millisecond; otherwise it sleeps until an event, at most one tick. NAK is an empty poll and resets the device error count. NAK and NYET counters are accumulated in the controller and added to the diagnostic record once per round. Failed enumeration or registration stops after three tries until a port connection change; a connection change also releases the old device before reconnecting it. A missing cable or a failed NIC does not stop HID; only controller/hub failure restarts the service. PHY negotiation is nonblocking, checked every 100 ms until complete and then once per second; a lost connection is set up again after two seconds. Disconnecting a keyboard releases its held keys. The `serial-network` QEMU image uses serial frames for networking and QEMU's USB keyboard for input; QEMU does not model the LAN9514 or board split transactions. At the end of a system run, the kernel UART prints the longest USB round in microseconds, separately for rounds with and without frames.

The [input queues](../kernel/arm/rust/src/input.rs) feed syscall 2 for the process owning the display and syscall 21 for mouse events. `sched::notify` wakes waiters. The standalone `mantos-hid` diagnostic remains available, but the normal system image no longer depends on it. Host tests cover repeat timing, NAK/disconnect handling, cable loss, hot-plug release/replug, and network progress with a stuck keyboard. A [model of the keyboard and hub of the board](../kernel/arm/rust/src/usb_service/keyboard_model.rs) runs through the real transfer code, because QEMU has no such hub. A low-speed Logitech keyboard works [on the board](raspberry-pi.md#results-on-the-board); unplugging it there and a mouse are not tested yet. `/tmp/usb.txt` tells what the thread found. Print Screen, Pause, report descriptors, and mouse wheel reports remain separate work.

## USB mass storage

The ARM USB thread can find one USB stick directly or on a hub port. It accepts only bulk-only transport devices with class 8, subclass 6, protocol 80 (hexadecimal `50`). High-speed devices use 512-byte bulk packets. Full-speed devices behind a hub use the same split-transaction code as keyboards, with packets of at most 64 bytes.

The driver supports inquiry, readiness, sense, capacity, read, write and cache synchronization. It accepts only 512-byte sectors and capacities up to 2 TiB, and uses only LUN 0. Command, data and status lengths, tags, residues and status bytes are checked. A stall causes endpoint-halt clearing and a bulk-only transport reset; a failed or disconnected device is removed. Every packet and request has a time limit.

Other kernel threads can request up to 16 sectors at a time through the USB thread. Each SCSI command handles one sector, and each USB round submits at most one packet with a 2 ms storage-packet limit. The controller's uncached bounce buffer is used for DMA. A removed stick finishes the waiting request with an error.

A stick with exactly one FAT32 partition in its MBR appears at `/usb`. The normal system image can list, read, write, create a folder and delete files there. Other layouts are refused with a log line. The first access mounts the stick; a separate kernel thread tries the mount without waiting for the USB thread.

The shared file object has one owner at a time. A `/usb` owner may sleep while the USB thread serves its requests; other USB users get an error instead of spinning. A memory-file owner keeps the old no-switch section. If USB owns the lock, a memory caller sleeps before taking it, or returns an error when it is already in a no-switch section. Loading a program from `/usb` in such a held section is refused. The USB thread never takes the volume lock.

Writes go through FAT32 inside the checked partition; the wrapper rejects every other LBA. A successful write synchronizes the stick before it returns. Removal ends current and later operations with an error and hides `/usb`. Replugging gets a new generation and a fresh mount, never cached sectors from the old stick.

A program ended while it waits is cancelled without freeing its stack or buffers early. Its request finishes, its lock is released, and then it exits. Host tests cover partition bounds, removal, generations, locking and deferred cleanup. QEMU tests write a file, restart with the same raw image, read it again, and check the image with `fsck.fat` and mtools. The `--usb-storage-write` diagnostic still tests raw sectors; the `--usb-files-test` diagnostic tests the filesystem.

## Keyboard layouts

The 64-bit Rust kernel and `msh` share the same layout translator. The built-in default is German QWERTZ. `/MantOS/conf/keyboard.yml` overrides it with either:

```yaml
layout: de
```

or:

```yaml
layout: en
```

See [Settings](settings.md) for all files. German covers the Y/Z swap, umlauts, `ß`, and the German shifted punctuation. Input is stored as UTF-8; the VGA text console renders the available CP437 glyphs and uses an ASCII fallback for accents without a CP437 glyph.

With the German layout, AltGr types `{`, `[`, `]`, `}`, `\`, `@`, `~`, and `|` with `7`, `8`, `9`, `0`, `ß`, `Q`, `+`, and `<`. The driver converts these keys to private codes `0x60`–`0x67`, so programs do not need AltGr handling. The characters `€`, `²`, `³`, and `µ` are not supported.

The `layout` command in the Rust kernel shell or `msh` reloads `/MantOS/conf/keyboard.yml` and prints the active layout. After changing the file externally, run `layout` or reboot to apply it. A missing or invalid file leaves the current layout unchanged.

## Legacy pre-kernel Screen driver

[drivers/Screen.cpp](../boot/kernelCpp/drivers/Screen.cpp) implements an 80×25 VGA text console.

- Video memory is at `0xB8000`.
- The internal buffer contains 2,000 character bytes.
- The default colors are black background and light-green foreground.
- `printNewLine()` appends text and advances to another line.
- `replaceCurrentLine()` redraws the current line, used by the shell prompt.
- `ShiftLinesUp()` scrolls the buffer when the bottom is reached.
- `clear()` fills the buffer with spaces and resets the cursor.
- The hardware cursor is controlled through ports `0x3D4` and `0x3D5`.

`Screen::init()` registers the static instance used by other subsystems. The driver renders text memory; it is not a graphical framebuffer driver.

## Legacy pre-kernel Keyboard driver

[Keyboard.cpp](../boot/kernelCpp/drivers/Keyboard.cpp) handles PS/2 keyboard IRQ1.

- The callback reads the scancode from port `0x60`.
- Scancodes with the high bit set are treated as key releases.
- Enter is `0x1C`; backspace is `0x0E`.
- Scancode values above `SC_MAX` are ignored.
- Lowercase and uppercase German QWERTZ mapping tables provide characters.
- Left Shift (`0x2A`) selects the uppercase table.
- Characters are forwarded to an `IKeyHandler`, which is the legacy C++ shell; the runtime shell is implemented in Rust.

The driver tracks key state in `key_pressed`. It does not implement a complete modifier-state model, all keyboard layouts, or a general input event system.

## Legacy pre-kernel Serial port driver

[Serialport.cpp](../boot/kernelCpp/drivers/Serialport.cpp) implements COM1 at port `0x3F8`.

Initialization configures:

- Baud-rate divisor 3, approximately 38400 baud.
- 8 data bits, no parity, one stop bit (8N1).
- FIFO enable and clear.
- RTS/DSR-related modem control bits.

The class provides `write()` for strings, `write_byte()`, `write_word()`, and `write_dword()`. Output waits for the transmitter-empty status before writing. The pre-kernel uses this interface for its boot marker and other diagnostics.

QEMU's `runMant` target redirects COM1 to `serial.log`, making the serial output available as a boot log.

## Legacy pre-kernel ATA/IDE disk driver

[Disk.cpp](../boot/kernelCpp/drivers/Disk.cpp) implements ATA/IDE PIO transfers.

- `DeviceInfo` stores drive type, channel, capabilities, 64-bit size, and model information.
- `devno` selects drive and channel: drive is `devno % 2`, channel is `devno >> 1`.
- The primary command port is derived from `0x1F0`.
- Device identification uses the ATA IDENTIFY command `0xEC`.
- `read()` supports 28-bit and 48-bit LBA transfers, multiple sectors, and partial buffers.
- `write()` supports whole-sector writes and cache flushing.
- Transfers poll for BSY/DRQ and report errors through `bool` return values.

Reads copy all 256 words from each sector into the caller's buffer. The driver still requires QEMU and physical-hardware validation; it does not provide the Rust kernel's filesystem. The Rust kernel uses its separate `ata.rs` and `block.rs` drivers.

The older `boot/kernelCpp/drivers/hdd.c`, `boot/kernelCpp/drivers/hdd.h`, and partition-related files are not part of the current Makefile source list.

## Hardware port summary

| Hardware | Ports |
| --- | --- |
| VGA cursor | `0x3D4`, `0x3D5` |
| PS/2 keyboard data | `0x60` |
| COM1 serial | `0x3F8`–`0x3FF` |
| PIC master/slave | `0x20`–`0x21`, `0xA0`–`0xA1` |
| PIT | `0x40`, command `0x43` |
| Primary ATA/IDE | Derived from `0x1F0` |

## Driver source map

### 64-bit Rust kernel

| File | Responsibility |
| --- | --- |
| [serial.rs](../kernel/x64/src/drivers/serial.rs) | COM1 setup and output |
| [vga.rs](../kernel/x64/src/drivers/vga.rs) | VGA text output, cursor, clearing, and scrolling |
| [keyboard.rs](../kernel/x64/src/drivers/keyboard.rs) | PS/2 scancode input and layout interface |
| [timer.rs](../kernel/x64/src/drivers/timer.rs) | 100 Hz PIT tick counter |
| [ata.rs](../kernel/x64/src/drivers/ata.rs) and [block.rs](../kernel/shared/src/block.rs) | ATA/IDE PIO transfers and block-device interface |

### Legacy pre-kernel (32-bit C++)

| File | Responsibility |
| --- | --- |
| [Screen.cpp](../boot/kernelCpp/drivers/Screen.cpp) | Legacy VGA text output, cursor, clearing, and scrolling |
| [Keyboard.cpp](../boot/kernelCpp/drivers/Keyboard.cpp) | Legacy PS/2 scancode input and QWERTZ mapping |
| [Serialport.cpp](../boot/kernelCpp/drivers/Serialport.cpp) | Legacy COM1 setup and diagnostic output |
| [Disk.cpp](../boot/kernelCpp/drivers/Disk.cpp) | Legacy ATA identification and PIO read/write support used by the handoff |

For Rust kernel initialization and interrupt registration, see [Kernel](kernel.md). For legacy pre-kernel details, see the [pre-kernel guide](pre-kernel.md). For unimplemented functionality, see [Implemented features and limitations](implementation.md).
