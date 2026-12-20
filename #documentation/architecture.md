# Architecture

## Design overview

MantOS is a monolithic, 32-bit x86 kernel with a small assembly bootloader. There is no kernel module system, process isolation, or dynamic loader. The bootloader loads a flat kernel image into low memory; the kernel then installs its own descriptor tables and interrupt handlers.

```mermaid
flowchart LR
    BIOS["BIOS"] --> S1["MBR stage 1<br/>0x7C00"]
    S1 -->|"Loads BOOT2.SYS"| S2["Stage 2<br/>0xA000"]
    S2 -->|"Loads KERNEL.SYS"| PM["Protected-mode stub<br/>0xB000"]
    PM -->|"Enters 32-bit mode"| KE["Kernel entry<br/>0xB200"]
    KE --> K["C++ kernel and drivers"]
```

## Planned 64-bit repository layout

The current 32-bit layout is described below. The [64-bit kernel plan](plan.md) proposes the following target organization; no folders have been moved yet.

| Directory | Purpose |
| --- | --- |
| `boot/` | BIOS bootloader stages |
| `kernel32/` | Existing C++ kernel and future 32-bit loader |
| `kernel64/` | Rust 64-bit kernel |
| `modules/` | Loadable driver-module sources |
| `programs/` | Disk-based user programs such as `msh` |
| `build/` | Generated artifacts |
| `tools/` | Build and disk-image utilities |

## Component responsibilities

| Component | Responsibility | Current status |
| --- | --- | --- |
| `boot/boot_stage1.asm` | MBR code, active-partition check, FAT32 BPB parsing, and `BOOT2.SYS` loading | Implemented with fixed-size/CHS limitations |
| `boot/boot_stage2.asm` | E820 memory map and `KERNEL.SYS` loading | Implemented experimentally |
| `boot/bootkernel.asm` | Protected-mode transition and transfer to the kernel | Implemented |
| `boot/kernel_entry.asm` | Kernel stack setup and call to `kernel_main()` | Implemented |
| `kernel/Kernel.cpp` | Kernel singleton and initialization sequence | Implemented |
| `kernel/KernelShell.cpp` | Interactive command line | Implemented |
| `kernel/MemoryManager.cpp` | Bump allocator and E820 display | Implemented, not a general-purpose allocator |
| `kernel/Timer.cpp` | PIT IRQ0 tick and sleep | Implemented |
| `cpu/DescriptorTable.cpp` | Kernel/user GDT entries and 256-entry IDT | Implemented; user mode is not used |
| `cpu/InterruptHandler.cpp` | Exception/IRQ dispatch and PIC acknowledgement | Implemented |
| `drivers/Screen.cpp` | VGA text buffer, cursor, clearing, and scrolling | Implemented |
| `drivers/Keyboard.cpp` | PS/2 scancode handling and QWERTZ mapping | Implemented |
| `drivers/Serialport.cpp` | COM1 initialization and output helpers | Implemented |
| `drivers/Disk.cpp` | ATA/IDE identification and PIO read/write path | Implemented; hardware validation pending |
| `libc/` | Freestanding memory, string, formatting, and C++ helpers | Implemented |

Detailed component guides: [Kernel](kernel.md) and [Drivers](drivers.md).

## Memory map

The bootloader and kernel use fixed low-memory addresses. The kernel is linked at `0xB200`, immediately after its protected-mode stub.

| Address | Use |
| --- | --- |
| `0x7C00` | Stage 1 MBR bootloader entry |
| `0x9000` | Stage 2 stack area |
| `0x9002` | BIOS boot drive number saved by stage 1 |
| `0x9100` | E820 entry count |
| `0x9104` | E820 entries, 24 bytes each |
| `0xA000` | Stage 2 code and boot-time scratch buffer |
| `0xB000` | Protected-mode stub and boot-time scratch buffer |
| `0xB200` | Kernel code link address |
| `0xB8000` | VGA text memory |
| `0x200000` | Starting point of the kernel bump-allocator counter |
| `0x90000` | Temporary stack used during the protected-mode transition |
| `0xE00000` | Kernel stack top set by `kernel_entry.asm` |

The E820 count and entries are consumed by `MemoryManager::printMemoryInfo()`. The allocator advances in 4 KiB units; it does not use the E820 map to reserve or exclude memory regions.

## Kernel initialization sequence

`kernel_main()` performs the following high-level sequence:

1. Writes the serial diagnostic word `0xDDD0`.
2. Constructs and initializes `MemoryManager`.
3. Allocates a `Kernel` object with `operator new`.
4. Initializes the screen and serial port.
5. Installs the kernel GDT and IDT.
6. Initializes interrupt dispatch and enables interrupts.
7. Initializes the PIT timer and PS/2 keyboard.
8. Prints the MantOS logo and checks the saved boot device.
9. Creates the shell, connects it to the keyboard, and runs `meminfo`.
10. Enters the kernel's infinite idle loop.

The `Kernel` object owns the screen, keyboard, interrupt handler, descriptor table, serial port, timer, and disk objects. `Screen`, `Keyboard`, `Timer`, and other subsystems also expose static instance accessors for interrupt callbacks.

## Interrupt architecture

The IDT contains 256 entries. Entries 0–31 point to CPU exception stubs. The 8259 PIC is remapped so IRQs 0–15 appear as IDT entries 32–47. Assembly stubs save the register state, call the C++ dispatcher, restore state, and return with `iret`.

The dispatcher keeps a 256-entry handler array. Drivers register callbacks with `register_interrupt_handler()`. IRQ handlers send end-of-interrupt (EOI) commands to the PIC before dispatching the registered callback.

## Build and image pipeline

The Makefile discovers C++ sources in `kernel/`, `drivers/`, `cpu/`, and `libc/`. NASM assembles the boot stages and interrupt stubs. The linker produces a flat binary at `0xB200` and an ELF variant for debugging.

```text
NASM boot stages
  -> boot_stage1.bin
  -> boot_stage2.sys

C/C++ objects + assembly objects
  -> i386-elf-ld -Ttext 0xB200 --oformat binary
  -> kernel.bin

bootkernel.bin + kernel.bin
  -> kernel.sys

boot_stage2.sys + kernel.sys
  -> FAT32 files BOOT2.SYS and KERNEL.SYS

boot_stage1.bin
  -> first bytes of mantoshdd.img sector 0
```

`copystuff` uses a loop device with a 1,048,576-byte offset (sector 2048), mounts it at `/mnt/mantosHD`, copies the two files, unmounts it, and runs `copyboot.py`. `copyboot.py` writes the stage 1 bytes to the beginning of the image while preserving the partition table.

The expected cross-tools are `/usr/local/i386elfgcc/bin/i386-elf-g++`, `i386-elf-ld`, and `i386-elf-gdb`. Adjust `CC`, `LD`, and `GDB` in the [Makefile](../Makefile) if the toolchain is installed elsewhere. The current flags include `-ffreestanding`, `-m32`, `-fno-exceptions`, `-fno-rtti`, `-fno-pic`, and `-fno-pie`.

## Run targets

| Target | Action |
| --- | --- |
| `runMant` | Build, copy files into the image, and start QEMU |
| `runDebug` | Build an ELF image, start QEMU paused with a GDB server on port 1234, load `kernel.elf` symbols, and attach GDB to `localhost:1234` |
| `mountImage` / `umountImage` | Mount or unmount the image partition |
| `emptyDiskImage` | Create a raw `hd0.bin`; partitioning and FAT32 formatting are separate steps |
| `clean` | Remove generated objects and binaries |

The older `run` target refers to `os-image.bin` and `hdd0_fat32.img`; it is not the current `mantoshdd.img` workflow.
