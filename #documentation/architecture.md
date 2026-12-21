# Architecture

The [immediate next steps](immediate-next-steps.md) define the shared MantOS core and the required x86-64 and Raspberry Pi ARMv6 targets. The boot sequence below describes the existing PC implementation; see the [B+ hardware record](raspberry-pi-plan.md) for current board evidence.

## Design overview

MantOS currently boots through a 32-bit C++ loader into a 64-bit Rust kernel. The 32-bit stage reads a raw 64-bit image from LBA 1, prepares identity-mapped paging, and enters long mode. The 64-bit kernel provides serial, VGA, keyboard with selectable English/German QWERTZ layouts, timer, ATA/IDE driver foundations, kernel threads, eight concurrent user-process slots with private address spaces, FAT32 with case-sensitive long filenames, ASCII case-insensitive short-name lookup, and file writing, user-mode program execution, and dynamically loaded position-independent kernel modules with a reference-counted driver registry. It boots into the text `K>` shell; the shell's `desktop` command starts `/bin/desktop` as a separate user-mode window manager with checked framebuffer and mouse syscalls.

```mermaid
flowchart LR
    BIOS["BIOS"] --> S1["MBR stage 1<br/>0x7C00"]
    S1 -->|"Loads BOOT2.SYS"| S2["Stage 2<br/>0xA000"]
    S2 -->|"Loads KERNEL.SYS"| PM["Protected-mode stub<br/>0xB000"]
    PM -->|"Enters 32-bit mode"| KE["Kernel entry<br/>0xB200"]
    KE --> K["32-bit C++ loader"]
    K -->|"Reads 256 sectors from LBA 1"| L["64-bit kernel image<br/>0x100000"]
    L -->|"Paging + long mode"| R["Rust kernel entry<br/>_start"]
```

## Planned 64-bit repository layout

The current 32-bit loader is grouped under `boot/kernelCpp`. The [64-bit kernel plan](plan.md) proposes the following longer-term target organization.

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
| `boot/stage1/boot_stage1.asm` | MBR code, active-partition check, FAT32 BPB parsing, and `BOOT2.SYS` loading | Implemented with fixed-size/CHS limitations |
| `boot/stage2/boot_stage2.asm` | E820 memory map and `KERNEL.SYS` loading | Implemented experimentally |
| `boot/stage2/bootkernel.asm` | Protected-mode transition and transfer to the kernel | Implemented |
| `boot/kernelCpp/kernel_entry.asm` | Kernel stack setup and call to `kernel_main()` | Implemented |
| `boot/kernelCpp/long_mode.asm` | 64-bit GDT, paging enable, and long-mode transition | Implemented |
| `boot/kernelCpp/Loader64.cpp` | Identity page tables for the first 64 MiB | Implemented |
| `kernel64/src/main.rs` | Minimal 64-bit Rust kernel and serial output | Implemented |
| `kernel64/src/arch/x86_64/entry.asm` | 64-bit stack setup and kernel entry | Implemented |
| `kernel64/src/arch/x86_64/idt.rs` | 64-bit IDT, PIC remapping, and IRQ dispatch | Implemented |
| `kernel64/src/sched/mod.rs` | Unified kernel/user slots, ring-0 stacks, run queues, and context switching | Implemented for fixed capacities |
| `kernel64/src/fs/fat32.rs` | FAT32 mounting, file reads/writes, and directory listing | Implemented |
| `kernel64/src/fs/lfn.rs` | Case-sensitive long-filename decoding and ASCII case-insensitive short-name fallback | Implemented |
| `kernel64/src/program/elf.rs` | ELF64 executable parser | Implemented |
| `kernel64/src/program/loader.rs` | Legacy single-program ELF loader | Legacy path |
| `kernel64/src/process/memory.rs` | Private process image/stack pages and page tables | Eight-process implementation |
| `kernel64/src/process/mod.rs` | Process IDs, lifecycle, waiting, and process table | Eight-process implementation |
| `kernel64/src/arch/x86_64/user.rs` | TSS, user GDT, and user-mode entry/return | Implemented |
| `kernel64/src/arch/x86_64/syscall.rs` | Console, filesystem, process, graphics, and mouse syscalls | Implemented |
| `kernel64/src/drivers/framebuffer.rs` | Framebuffer/back-buffer mapping and presentation | Implemented for QEMU DISPI |
| `kernel64/src/shell.rs` | Kernel shell, `spawn`, `waitall`, `run`, `msh`, `desktop`, `ps`, and module commands | Implemented |
| `programs/desktop/src/main.rs` | Separate user-mode desktop/window-manager process | Implemented |
| `kernel64/src/modules/format.rs` | Module header validation and malformed-input tests | Implemented |
| `kernel64/src/modules/loader.rs` | FAT32 module loading, exports, and slot cleanup | Implemented |
| `kernel64/src/modules/registry.rs` | Module discovery, reference counts, and load/unload/reload | Implemented |
| `kernel64/src/drivers/registry.rs` | Driver operations, ownership, and interrupt-safe lifecycle | Implemented |
| `programs/msh/src/main.rs` | User-mode MantOS Shell and console editor commands | Implemented |
| `programs/msh/src/editor.rs` | Full-screen UTF-8 console text editor | Implemented |
| `kernel64/src/drivers/serial.rs` | COM1 serial driver | Implemented |
| `kernel64/src/drivers/vga.rs` | VGA text driver | Implemented |
| `kernel64/src/drivers/keyboard.rs` | PS/2 scancode queue and shared layout interface | Implemented |
| `kernel64/src/drivers/keyboard_layout.rs` | English/German QWERTZ translation and configuration parsing | Implemented |
| `kernel64/src/keyboard_config.rs` | `/keyboard.conf` loading and runtime layout reload | Implemented |
| `kernel64/src/drivers/timer.rs` | PIT tick driver | Implemented |
| `kernel64/src/drivers/ata.rs` | ATA/IDE PIO block driver | Implemented; hardware validation pending |
| `boot/kernelCpp/Kernel.cpp` | Kernel singleton and initialization sequence | Implemented |
| `boot/kernelCpp/KernelShell.cpp` | Interactive command line | Implemented |
| `boot/kernelCpp/MemoryManager.cpp` | Bump allocator and E820 display | Implemented, not a general-purpose allocator |
| `boot/kernelCpp/Timer.cpp` | PIT IRQ0 tick and sleep | Implemented |
| `boot/kernelCpp/cpu/DescriptorTable.cpp` | Kernel/user GDT entries and 256-entry IDT | Implemented; user mode is not used |
| `boot/kernelCpp/cpu/InterruptHandler.cpp` | Exception/IRQ dispatch and PIC acknowledgement | Implemented |
| `boot/kernelCpp/drivers/Screen.cpp` | VGA text buffer, cursor, clearing, and scrolling | Implemented |
| `boot/kernelCpp/drivers/Keyboard.cpp` | PS/2 scancode handling and QWERTZ mapping | Implemented |
| `boot/kernelCpp/drivers/Serialport.cpp` | COM1 initialization and output helpers | Implemented |
| `boot/kernelCpp/drivers/Disk.cpp` | ATA/IDE identification and PIO read/write path | Implemented; hardware validation pending |
| `boot/kernelCpp/libc/` | Freestanding memory, string, formatting, and C++ helpers | Implemented |

Detailed component guides: [Kernel](kernel.md) and [Drivers](drivers.md).

## Memory map

The bootloader and kernel use fixed low-memory addresses. The kernel is linked at `0xB200`, immediately after its protected-mode stub.

| Address | Use |
| --- | --- |
| `0x7C00` | Stage 1 MBR bootloader entry |
| `0x9000` | Stage 2 stack area |
| `0x9002` | BIOS boot drive number saved by stage 1 |
| `0x9100` | 16-bit E820 entry count; following two bytes are padding |
| `0x9104` | E820 entries, 24 bytes each |
| `0xA000` | Stage 2 code and boot-time scratch buffer |
| `0xB000` | Protected-mode stub and boot-time scratch buffer |
| `0xB200` | Kernel code link address |
| `0xB8000` | VGA text memory |
| `0x200000` | Starting point of the kernel bump-allocator counter |
| `0x90000` | Temporary stack used during the protected-mode transition |
| `0xE00000` | Kernel stack top set by `kernel_entry.asm` |
| `0x70000` | PML4 page table for the 64-bit transition |
| `0x71000` | Page-directory-pointer table |
| `0x72000` | Page directory with 2 MiB mappings |
| `0x73000`–`0x93000` | Thirty-two identity-mapping page tables |
| `0x100000` | 64-bit Rust kernel load address |
| `0x200000` | 64-bit kernel stack top |
| `0x500000`–`0x52C000` | Eleven fixed 16 KiB ring-0 scheduler stacks |
| `0x320000`–`0x328000` | Graphics framebuffer/back-buffer page tables |
| `0x400000`–`0x500000` | Per-process virtual ELF image region |
| `0x600000`–`0x640000` | Four 64 KiB kernel-module slots |
| `0x700000`–`0x800000` | Per-process virtual user stack region |
| `0x400000`–`0x4000000` | E820-checked first-fit pool for eight reusable process slots; reserved ranges are excluded |
| `0x1000000` | Graphics back buffer (about 8 MiB) |

The E820 count and entries are consumed by `MemoryManager::printMemoryInfo()`. The legacy 32-bit bump allocator advances in 4 KiB units and does not use E820. The 64-bit process loader uses a separate E820-checked first-fit slot allocator, excluding boot, kernel, graphics, and other reserved ranges; reaped slots can be reused.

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

The Makefile discovers C++ sources in `boot/kernelCpp/` and its `drivers/`, `cpu/`, and `libc/` subfolders. NASM assembles the boot stages and interrupt stubs. The linker produces a flat binary at `0xB200` and an ELF variant for debugging.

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

The 64-bit kernel is built with Cargo for `x86_64-unknown-none` and linked at `0x100000`. Its raw image is padded to 128 KiB and written to LBA 1 of `mantoshdd.img`. The 32-bit loader reads that image with the ATA driver before entering long mode. The `msh`, `desktop`, process-test `worker` and `parent`, SDK `hello`, `webserver`, `telnetd`, and `mrustc` programs are built as ELF64 and copied into `/bin`. The self-hosted compiler sample is installed as `/compiler/hello.rs`. The Python tools in `tools/` generate position-independent test modules, which are copied to `/modules/example.mod` and `/modules/driver.mod`. QEMU is invoked as `qemu-system-x86_64`.

`copystuff` uses a loop device with a 1,048,576-byte offset (sector 2048), mounts it at `/mnt/mantosHD`, copies the boot files, programs, static content, and compiler sample, unmounts it, and runs `copyboot.py`. `copyboot.py` writes the stage 1 bytes to the beginning of the image while preserving the partition table.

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
