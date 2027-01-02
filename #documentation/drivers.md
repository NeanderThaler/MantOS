# Drivers

## Driver layers

MantOS has two distinct driver layers:

- The **64-bit Rust kernel** is the runtime kernel. Its Rust driver modules use the port-I/O helpers in [port.rs](../kernel/x64/src/drivers/port.rs).
- The **32-bit C++ pre-kernel** contains only the screen, serial, disk, graphics and port code that its one-way loader needs. See the [pre-kernel guide](pre-kernel.md) for their role.

The pre-kernel uses x86 port I/O through the functions in [cpu/ports.cpp](../boot/kernelCpp/cpu/ports.cpp). It works without interrupts; its disk driver waits for every transfer.

## 64-bit Rust kernel drivers

The 64-bit Rust kernel has independent Rust driver modules:

- [serial.rs](../kernel/x64/src/drivers/serial.rs): COM1 initialization and output. It waits with a limit for line-status bit 5 before each byte and disables interrupts only for that write. Human-readable serial text is also retained in the shared 16 KiB ring in [text_log.rs](../kernel/shared/src/text_log.rs); the Pi console feeds the same ring. Timestamps are written at line starts, UTF-8 characters stay intact, and overwritten text is reported to log readers.
- [vga.rs](../kernel/x64/src/drivers/vga.rs): volatile 80×25 VGA text output, hardware cursor tracking, backspace erasure, and scrolling.
- [keyboard.rs](../kernel/x64/src/drivers/keyboard.rs): PS/2 controller and the producer of the [shared scancode queue](../kernel/shared/src/input.rs), with the keyboard-layout interface.
- [keyboard_layout.rs](../kernel/shared/src/keyboard_layout.rs): English/German QWERTZ translation, including umlauts, `ß`, and shifted punctuation.
- [mouse.rs](../kernel/x64/src/drivers/mouse.rs): PS/2 mouse packet decoding on IRQ12; the events go into the [shared queue](../kernel/shared/src/input.rs).
- [framebuffer.rs](../kernel/x64/src/drivers/framebuffer.rs): QEMU DISPI mode activation, explicit framebuffer/back-buffer mapping, clipped rectangles and characters, and dirty-region presentation.
- [font.rs](../kernel/shared/src/font.rs): 8×16 bitmap font for the graphical desktop.
- [text_mode.rs](../kernel/x64/src/drivers/text_mode.rs): saves and restores the VGA text console around graphics mode.
- [timer.rs](../kernel/x64/src/drivers/timer.rs): 100 Hz PIT tick counter.
- [ata.rs](../kernel/x64/src/drivers/ata.rs): primary-master ATA/IDE PIO sector reads, writes, and flushes. Every wait treats status `ERR` or device fault `DF` as an error.
- [ahci.rs](../kernel/x64/src/drivers/ahci.rs): explicit post-boot access only. AHCI does not select or write a boot volume. In `msh`, use `sata mount PORT [p1|p2|p3|p4]` to read at `/sata`, `sata mount PORT [PARTITION] --rw` to allow writes, and `sata unmount` to flush and detach. Only 512-byte logical sectors and primary MBR FAT32 partitions on the first AHCI controller are supported. Omit the partition only when the disk has one FAT32 partition. After a command failure the port is blocked until reboot; a failed write may already have reached the requested sector and is never retried by the driver. AHCI hot-plug, GPT, and physical-hardware operation are not validated.
- [drivers/e1000](../drivers/e1000/src/lib.rs): e1000 and e1000e receive/transmit rings. Software queues frames with `TDT`; it does not write the card-owned `TDH` while transmission is active.
- [drivers/rtl8168](../drivers/rtl8168/src/lib.rs): Realtek RTL8168/8111 and RTL8139C+. Polled at every timer tick; reports the cable state. Tested in QEMU with the 8139C+ only.
- Both network crates know nothing of a kernel. They reach the card only through their `Registers` trait and use the DMA memory their user supplies. [e1000.rs](../kernel/x64/src/drivers/e1000.rs) and [rtl8168.rs](../kernel/x64/src/drivers/rtl8168.rs) find the card on the PCI bus and do that for the PC kernel.
- [nic.rs](../kernel/x64/src/drivers/nic.rs): uses whichever of the two adapters is there.
- [drivers/qca9377](../drivers/qca9377/src/lib.rs): the driver of the [QCA9377 USB Wi-Fi stick](qca9377-firmware.md), a crate of its own without any part of a kernel, so that a program can use it as well. It reaches the stick only through its `Transport` trait; [xhci/device.rs](../kernel/x64/src/drivers/xhci/device.rs) implements that for the PC kernel, and the [module `wifi`](qca9377-firmware.md#the-driver-as-a-module-pc) through its [USB access](modules.md#a-usb-device-for-a-module-pc).
- [xhci.rs](../kernel/x64/src/drivers/xhci.rs): USB 3 host controller of the PC, see below. Tested in QEMU, and on an Intel 8 series board with a USB mouse.
- [block.rs](../kernel/shared/src/block.rs): block-device interface used by the filesystem.
- [idt.rs](../kernel/x64/src/arch/x86_64/idt.rs): 64-bit IDT, PIC remapping, and IRQ dispatch.

The separate user-mode desktop window manager is described in the [desktop guide](programs/desktop.md); it is a user process, not a kernel driver.

These Rust kernel drivers are implemented and exercised in QEMU. ATA and physical-hardware validation remain pending. New TCP connections on both machines take 32 random bits from the same hashed hardware source as syscall 69; a connection is refused if that source is unavailable. Existing connections keep their sequence numbers.

The 64-bit PS/2 mouse driver enables the second controller port, drains command responses before packet processing, decodes three-byte packets, or four-byte ones if the mouse has a wheel, and queues relative movement, wheel steps and button state for kernel consumers. IRQ12 uses the slave PIC and IDT vector 44. QEMU interrupt delivery and graphical cursor tests pass; physical mouse hardware still needs validation.

The Rust kernel shell and user-mode `msh` both update the VGA hardware cursor as characters are typed. Backspace erases the previous character cell and moves the cursor back, including at a wrapped line boundary. Shift press and release scancodes are tracked so uppercase path components can be entered.

## USB on the PC (xHCI)

Before the first `K>` prompt, the PC prints a warning if no USB boot keyboard was configured and no PS/2 keyboard answered the detection probe. The warning does not stop startup or remote access.

The driver lists what is plugged in, reads boot keyboards and mice, and reads one storage device. It runs when the system starts, or when `usb` is typed in the kernel shell, once per start. It takes the controller away from the BIOS: what the BIOS showed as PS/2 devices stops, and only what the driver set up works afterwards, so keyboards and mice behind a hub stop working. A PS/2 keyboard keeps working. `settings set usb.driver off` ([settings](settings.md)) leaves the controller to the BIOS.

It finds the controller by its PCI class, asks the BIOS to release it, moves the ports of Intel 7 and 8 series boards from the EHCI controllers to it, resets it, and prints vendor, product, class and speed of each device at a root port. Keyboards and mice are set to the boot protocol; their reports are read at every timer tick, decoded by the shared [hid.rs](../kernel/shared/src/hid.rs) and put into the same queues as PS/2 input. A fourth byte of a mouse report is taken as the wheel. Devices behind hubs and EHCI controllers are not read, keyboard LEDs stay off, and a device plugged in later is not seen. Everything is polled; its memory comes from the page allocator, and its registers are mapped uncached into the direct map.

Supported root-port storage devices (SCSI bulk-only, 512-byte sectors) are checked for primary FAT32 MBR partitions. The numbered layout uses `/usb/port<root-port>_<MBR-slot>`, for example `/usb/port11_1` and `/usb/port11_2`. Both numbers are one-based; gaps are retained and an invalid FAT32 boot sector does not hide a valid sibling. Structurally invalid MBRs, including overlapping entries, are refused. GPT and logical partitions are not mounted.

If the only successful mount comes from a disk with exactly one MBR entry, it keeps the flat `/usb` path. Supported FAT32 mounts are writable without configuration, including the flat mount. Each device must first accept SCSI SYNCHRONIZE CACHE; otherwise its mounts stay readable, a warning is logged, and write attempts fail. Subsequent cache-sync failures and write rejections (including write protection) are returned as errors. Writes cannot reach the MBR or other partitions. Renames cannot cross partitions; copying between them is a separate read and write.

A transfer is polled to its end while the other programs wait; input and network go on. The system still runs from its copy in memory, even if the boot stick is mounted; writing there does not change the running system. Ordinary file replacement is not a kernel-set update or a power-loss-safe installation: the loader also checks the kernel-set manifest and hash, and a shell copy can leave a partial file on failure. Removal is not noticed; reads then fail. A device that cannot be read during enumeration is tried three times, after the first one asked once before it gets its address; after the address the driver waits, which the card reader of the tested board needs.

One further device, which `/MantOS/conf/devices.yml` names, can belong to a [module](modules.md#a-usb-device-for-a-module-pc); without that file, the kernel's Wi-Fi driver takes the stick. Only that device is noticed when it is unplugged and looked for again when it is plugged in. No step keeps the controller while it waits for a transfer; while the device is set up or released, other threads pause and the keyboard and mouse are read by the waits.

In QEMU: `-device qemu-xhci,id=x -device usb-kbd,bus=x.0 -device usb-mouse,bus=x.0`. QEMU then sends its keystrokes to the USB keyboard.

The experimental QCA9377 USB driver also configures the stick's bulk endpoints. Its
firmware and board data are local build inputs, not repository files; see
[QCA9377 USB firmware](qca9377-firmware.md) for the pinned source, hashes, license
texts, and build commands. Firmware startup was verified on the physical stick;
clean scanning and the current driver changes still need validation.

## USB HID input foundation

[kernel/shared/src/hid.rs](../kernel/shared/src/hid.rs) contains hardware-independent boot HID descriptor parsing, keyboard report diffing, USB-to-PS/2 key translation, signed boot mouse reports, and typematic repeat. The PC keyboard hardware repeats held keys; the Pi generates the same press scancodes after 500 ms, then every 40 ms. The ARM [HID class](../kernel/arm/rust/src/hid.rs), [discovery layer](../kernel/arm/rust/src/discovery.rs), and [DWC transport](../kernel/arm/rust/src/dwc.rs) implement boot protocol setup, direct and hub-routed control/interrupt transfers, EP0 negotiation, and hub-port enumeration.

The `mantos-system` image has one USB thread (`usb_thread.rs`) owning the controller, optional LAN9514 network function, and up to four boot keyboards/mice. It starts the network first. Then it gives hub ports 2–5 power and looks at one of them every 10 ms for the first 300 scan steps after start, restart, or a port change; later idle scans use one port every 250 ms. Active discovery remains at 10 ms. A low-speed keyboard is asked at most every 20 ms; it keeps its report until then. For 5 ms after each frame it only lets the other threads run once between two rounds, because the answer usually comes within a millisecond; otherwise it sleeps until an event, at most one tick. NAK is an empty poll and resets the device error count. NAK and NYET counters are accumulated in the controller and added to the diagnostic record once per round. Failed enumeration or registration stops after three tries until a port connection change; a connection change also releases the old device before reconnecting it. A missing cable or a failed NIC does not stop HID; only controller/hub failure restarts the service. PHY negotiation is nonblocking, checked every 100 ms until complete and then once per second; a lost connection is set up again after two seconds. Disconnecting a keyboard releases its held keys. The `serial-network` QEMU image uses serial frames for networking and QEMU's USB keyboard for input; QEMU does not model the LAN9514 or board split transactions. At the end of a system run, the kernel UART prints the longest USB round in microseconds, separately for rounds with and without frames.

The [input queues](../kernel/shared/src/input.rs), shared by both kernels and filled on the Pi by [input.rs](../kernel/arm/rust/src/input.rs), feed syscall 2 for the process owning the display and syscall 21 for mouse events. `sched::notify` wakes waiters. Host tests cover repeat timing, NAK/disconnect handling, cable loss, hot-plug release/replug, and network progress with a stuck keyboard. A [model of the keyboard and hub of the board](../kernel/arm/rust/src/usb_service/keyboard_model.rs) runs through the real transfer code, because QEMU has no such hub. A low-speed Logitech keyboard works [on the board](raspberry-pi.md#results-on-the-board); unplugging it there and a mouse are not tested yet. `/tmp/usb.txt` tells what the thread found. Print Screen, Pause, report descriptors, and mouse wheel reports remain separate work.

## USB mass storage

The protocol is [usb_storage.rs](../kernel/shared/src/usb_storage.rs), shared by the Pi and the PC, with the controller behind two traits; the PC's use of it is described above. The rest of this section is about the Pi. Its USB thread can find one USB stick directly or on a hub port. It accepts only bulk-only transport devices with class 8, subclass 6, protocol 80 (hexadecimal `50`). High-speed devices use 512-byte bulk packets. Full-speed devices behind a hub use the same split-transaction code as keyboards, with packets of at most 64 bytes.

The driver supports inquiry, readiness, sense, capacity, read, write and cache synchronization. It accepts only 512-byte sectors and capacities up to 2 TiB, and uses only LUN 0. Command, data and status lengths, tags, residues and status bytes are checked. A stall causes endpoint-halt clearing and a bulk-only transport reset; a failed or disconnected device is removed. Every packet and request has a time limit.

On the PC, a connected direct-access LUN may try `SYNCHRONIZE CACHE(16)` after `SYNCHRONIZE CACHE(10)` reports current sense `05/20/00` (invalid opcode) without BOT recovery. Both commands cover the whole LUN and wait for completion. Only a successful cache command permits writes; after a valid CACHE(16) completion, later flushes use CACHE(16) on that attachment. A rejected command, missing sense or transport failure is not evidence of write-through.

Other kernel threads can request up to 16 sectors at a time through the USB thread. They are one SCSI command. A USB round goes on with it for up to 2 ms, so that busy programs do not slow it down much. A packet without an answer within 400 ms is sent again, until the command has taken 5 seconds. The controller's uncached bounce buffer is used for DMA. A removed stick finishes the waiting request with an error.

A stick with exactly one FAT32 partition in its MBR appears at `/usb`. Programs can list, read, write, append, create folders and delete files there. The first use mounts it; another layout is refused with a line in the log. A program on the stick must be copied to `/tmp` before it can start, because no other thread may run while a program is loaded.

The files of the kernel image and `/tmp` are used without a switch to another thread. That is impossible for the stick, because the USB thread has to move the data. So `/usb` is separate ([usb_files.rs](../kernel/arm/rust/src/usb_files.rs)): one program at a time uses it and sleeps meanwhile, others wait for their turn, and all other files and program starts go on. The USB thread itself never waits for the volume. A program that is killed during an operation is only marked as `ending`; it ends when the operation is finished, so the volume is not left halfway. Every request to the stick has a limit of seven seconds.

Writes go through FAT32 inside the checked partition; every other sector is refused. A successful write is on the stick when the call returns. Removal ends current and later operations with an error and hides `/usb`. A stick that is plugged in again is mounted afresh, without cached sectors.

Host tests cover the partition limits, removal, and killing busy programs. In QEMU, `msh` writes files, reads them after a restart with the same image, uses the stick with several programs at once, and loses and regains the stick; `fsck.fat` checks the image. `--usb-storage-write` tests raw sectors. A physical stick is not tested yet.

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

## Pre-kernel drivers

The one-way 32-bit loader has only what it needs. These files are independent of the Rust drivers above:

- [Screen.cpp](../boot/kernelCpp/drivers/Screen.cpp): 80×25 VGA text at `0xB8000`, for boot messages.
- [Serialport.cpp](../boot/kernelCpp/drivers/Serialport.cpp): COM1 at `0x3F8`, 38400 baud, 8N1. The `runMant` target writes it to `serial.log`.
- [Disk.cpp](../boot/kernelCpp/drivers/Disk.cpp): ATA/IDE PIO transfers with 28-bit and 48-bit sector numbers. All functions return `bool`; writes are whole sectors only. It does not reach USB or SATA (AHCI) disks and is not tested on a physical disk yet.
- [Graphics.cpp](../boot/kernelCpp/Graphics.cpp): looks for the QEMU DISPI device and hands its data to the kernel.

The [pre-kernel guide](pre-kernel.md) lists every linked source.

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
| [Serialport.cpp](../boot/kernelCpp/drivers/Serialport.cpp) | Legacy COM1 setup and diagnostic output |
| [Disk.cpp](../boot/kernelCpp/drivers/Disk.cpp) | Legacy ATA identification and PIO read/write support used by the handoff |

For Rust kernel initialization and interrupt registration, see [Kernel](kernel.md). For legacy pre-kernel details, see the [pre-kernel guide](pre-kernel.md). For unimplemented functionality, see [Implemented features and limitations](implementation.md).
