# Drivers



## Driver layers



MantOS has two distinct driver layers:



- The **64-bit Rust kernel** is the runtime kernel. Its Rust modules implement serial, VGA, keyboard, mouse, framebuffer, timer, ATA/IDE, network, interrupt, and block-device support.

- The **32-bit C++ pre-kernel** contains only the screen, serial, disk, graphics, and port-I/O code used by its one-way loader. These are not the Rust runtime drivers.



The pre-kernel uses x86 port I/O through `inb`, `inw`, `outb`, `outw`, and `outl` in [cpu/ports.cpp](../boot/kernelCpp/cpu/ports.cpp). Its disk driver is synchronous. The old keyboard, timer, interrupt-dispatch, shell, and allocator objects are not linked.



## 64-bit Rust kernel drivers



The runtime implementations are in [kernel/x64/src/drivers](../kernel/x64/src/drivers/) and [kernel/shared](../kernel/shared/). They include:



- `serial.rs`: COM1 output.

- `vga.rs`: 80×25 VGA text output and cursor handling.

- `keyboard.rs` and `keyboard_layout.rs`: PS/2 input and German/English layouts.

- `mouse.rs`: PS/2 mouse input.

- `framebuffer.rs`: QEMU DISPI framebuffer output.

- `timer.rs`: 100 Hz timer.

- `ata.rs` and `block.rs`: ATA/IDE sector I/O and the block-device interface.

- `e1000.rs`: network receive and transmit.

- `idt.rs`: 64-bit interrupt setup and dispatch.



These drivers are independent of the pre-kernel’s C++ implementations. ATA/IDE still needs physical-hardware validation.



## Legacy pre-kernel drivers



[drivers/Screen.cpp](../boot/kernelCpp/drivers/Screen.cpp) implements the 80×25 VGA text console used for boot messages.



[drivers/Serialport.cpp](../boot/kernelCpp/drivers/Serialport.cpp) implements COM1 at port `0x3F8`. It provides strings, bytes, words, and dwords for diagnostics.



[drivers/Disk.cpp](../boot/kernelCpp/drivers/Disk.cpp) implements ATA/IDE PIO reads, whole-sector writes, and cache flushing. It uses 64-bit LBAs and returns `bool`. It does not access USB storage.



[Graphics.cpp](../boot/kernelCpp/Graphics.cpp) probes the QEMU DISPI device and records graphics information for the handoff.



The old `hdd.c`, `hdd.h`, partition helpers, keyboard driver, and other unlinked legacy files have been removed. See the [pre-kernel guide](pre-kernel.md) for the exact linked source list.



## Hardware port summary



| Hardware | Ports |

| --- | --- |

| VGA cursor | `0x3D4`–`0x3D5` |

| COM1 serial | `0x3F8`–`0x3FF` |

| Primary ATA/IDE | Derived from `0x1F0` |

| QEMU DISPI | PCI configuration and `0x1CE`–`0x1CF` |



For Rust kernel initialization and interrupt registration, see [Kernel](kernel.md). For unimplemented functionality, see [Implemented features and limitations](implementation.md).
