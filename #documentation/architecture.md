# Architecture

The [immediate next steps](immediate-next-steps.md) define the shared MantOS core and the required x86-64 and Raspberry Pi ARMv6 targets. The boot sequence below describes the existing PC implementation; see the [B+ hardware record](raspberry-pi-plan.md) for current board evidence.

## Design overview

MantOS currently boots through a 32-bit C++ [pre-kernel/intermediary](pre-kernel.md) (`boot/kernelCpp`) into a 64-bit Rust kernel. The pre-kernel reads a raw 64-bit image from LBA 1, prepares identity-mapped paging, and enters long mode; it is not the runtime kernel. The 64-bit Rust kernel provides serial, VGA, keyboard with selectable English/German QWERTZ layouts, timer, ATA/IDE driver foundations, kernel threads, sixteen concurrent user-process slots with private address spaces, FAT32 with case-sensitive long filenames, ASCII case-insensitive short-name lookup, and file writing, user-mode program execution, and dynamically loaded position-independent kernel modules with a reference-counted driver registry. It boots into the text `K>` shell; the shell's `desktop` command starts `/bin/desktop` as a separate user-mode window manager with checked framebuffer and mouse syscalls.

```mermaid
flowchart LR
    BIOS["BIOS"] --> S1["MBR stage 1<br/>0x7C00"]
    S1 -->|"Loads BOOT2.SYS"| S2["Stage 2<br/>0xA000"]
    S2 -->|"Loads KERNEL.SYS"| PM["Protected-mode stub<br/>0xB000"]
    PM -->|"Enters 32-bit mode"| KE["Pre-kernel entry<br/>0xB200"]
    KE --> K["kernelCPP pre-kernel<br/>32-bit C++"]
    K -->|"Reads 1,024 sectors from LBA 1"| L["64-bit Rust kernel image<br/>0x100000"]
    L -->|"Paging + long mode"| R["Rust kernel entry<br/>_start"]
```

## Planned 64-bit repository layout

The current 32-bit [pre-kernel/intermediary](pre-kernel.md) is grouped under `boot/kernelCpp`. The [64-bit kernel plan](plan.md) proposes the following longer-term target organization.

| Directory | Purpose |
| --- | --- |
| `boot/` | BIOS bootloader stages; current pre-kernel sources remain under `boot/kernelCpp` |
| `kernel32/` | Proposed location for the 32-bit pre-kernel/intermediary; current sources remain `boot/kernelCpp` |
| `kernel/shared/` | Rust code used by both kernels. New logic that does not touch hardware belongs here |
| `kernel/x64/` | PC-specific Rust kernel: 64-bit startup, page tables, context switching, and drivers |
| `kernel/arm/` | Raspberry Pi-specific Rust code: ARMv6 startup, drivers, and trial images |
| `modules/` | Loadable driver-module sources |
| `programs/` | Disk-based user programs such as `msh` |
| `build/` | Generated artifacts |
| `tools/` | Build and disk-image utilities |

## Component responsibilities

| Component | Responsibility | Current status |
| --- | --- | --- |
| `boot/stage1/boot_stage1.asm` | MBR code, active-partition check, FAT32 BPB parsing, and `BOOT2.SYS` loading | Implemented with fixed-size/CHS limitations |
| `boot/stage2/boot_stage2.asm` | E820 memory map and `KERNEL.SYS` loading | Implemented experimentally |
| `boot/stage2/bootkernel.asm` | Protected-mode transition and transfer to the pre-kernel | Implemented |
| `boot/kernelCpp/kernel_entry.asm` | Pre-kernel stack setup and call to C++ `kernel_main()` | Implemented |
| `boot/kernelCpp/long_mode.asm` | 64-bit GDT, paging enable, and long-mode transition | Implemented |
| `boot/kernelCpp/Loader64.cpp` | Pre-kernel identity page tables for the first 64 MiB | Implemented |
| `kernel/x64/src/main.rs` | 64-bit Rust runtime kernel entry and initialization | Implemented |
| `kernel/x64/src/arch/x86_64/entry.asm` | Rust kernel `_start`, 64-bit stack setup, and entry | Implemented |
| `kernel/x64/src/arch/x86_64/exception.rs` | CPU exception reporting; ends a faulting user process | Implemented |
| `kernel/x64/src/arch/x86_64/idt.rs` | 64-bit IDT, PIC remapping, and IRQ dispatch | Implemented |
| `kernel/shared/src/sched.rs` | Thread states, turns, waiting, events, time limits and tick counts | Shared; runs on the PC, compiles for ARMv6 |
| `kernel/shared/src/process.rs` | Process table: IDs, waiting, ending, orphans, arguments and foreground programs | Shared; runs on the PC, compiles for ARMv6 |
| `kernel/shared/src/terminal.rs`, `terminal_calls.rs` | Terminals between the desktop or `telnetd`, a shell and its programs | Shared; runs on the PC and the Pi |
| `kernel/shared/src/console.rs`, `file_calls.rs` | Text output, keys and files of programs, and the keyboard layout from `/keyboard.conf` | Shared; runs on the PC and the Pi |
| `kernel/shared/src/pages.rs`, `extra_memory.rs` | Hands out pages of physical memory, and extra memory to programs | Shared; runs on the PC and the Pi |
| `kernel/x64/src/sched/mod.rs` | Kernel stacks, page-table activation, interrupt blocking and context switching for the shared scheduler | Implemented for fixed capacities |
| `kernel/shared/src/fat32.rs` | FAT32 mounting, file reads/writes/deletion, and directory listing | Implemented |
| `kernel/shared/src/memory_files.rs` | `/tmp` memory files and the wrapper shared by both kernels | Implemented; contents vanish at restart |
| `kernel/shared/src/lfn.rs` | Case-sensitive long-filename decoding and ASCII case-insensitive short-name fallback | Implemented |
| `kernel/shared/src/elf.rs` | Checks ELF32 and ELF64 programs and loads ELF32 ones | Shared; runs on the PC and the Pi |
| `kernel/x64/src/program/loader.rs` | Legacy single-program ELF loader | Legacy path |
| `kernel/x64/src/process/memory.rs` | Private process image/stack pages and page tables | As many processes as memory allows |
| `kernel/x64/src/process/mod.rs` | Loads programs, frees their memory and blocks threads for the shared process table | As many processes as memory allows |
| `kernel/x64/src/arch/x86_64/user.rs` | TSS, user GDT, and user-mode entry/return | Implemented |
| `kernel/x64/src/arch/x86_64/syscall.rs` | Graphics, mouse and memory syscalls; all others are in `kernel/shared/src/syscall.rs` | Implemented |
| `kernel/x64/src/drivers/framebuffer.rs` | Framebuffer/back-buffer mapping and presentation | Implemented for QEMU DISPI |
| `kernel/x64/src/shell.rs` | Rust kernel shell, `spawn`, `waitall`, `run`, `msh`, `desktop`, `ps`, and module commands | Implemented |
| `programs/desktop/src/main.rs` | Separate user-mode desktop/window-manager process | Implemented |
| `kernel/x64/src/modules/format.rs` | Module header validation and malformed-input tests | Implemented |
| `kernel/x64/src/modules/loader.rs` | FAT32 module loading, exports, and slot cleanup | Implemented |
| `kernel/x64/src/modules/registry.rs` | Module discovery, reference counts, and load/unload/reload | Implemented |
| `kernel/x64/src/drivers/registry.rs` | Driver operations, ownership, and interrupt-safe lifecycle | Implemented |
| `programs/msh/src/main.rs` | User-mode MantOS Shell and console editor commands | Implemented |
| `programs/msh/src/editor.rs` | Full-screen UTF-8 console text editor | Implemented |
| `kernel/x64/src/drivers/serial.rs` | COM1 serial driver | Implemented |
| `kernel/x64/src/drivers/vga.rs` | VGA text driver | Implemented |
| `kernel/x64/src/drivers/keyboard.rs` | PS/2 scancode queue and shared layout interface | Implemented |
| `kernel/shared/src/keyboard_layout.rs` | English/German QWERTZ translation and configuration parsing | Implemented |
| `kernel/x64/src/drivers/timer.rs` | PIT tick driver | Implemented |
| `kernel/x64/src/drivers/ata.rs` | ATA/IDE PIO block driver | Implemented; hardware validation pending |
| `boot/kernelCpp/Kernel.cpp` | Legacy pre-kernel `Kernel` object; not the runtime kernel | Legacy support code |
| `boot/kernelCpp/KernelShell.cpp` | Legacy pre-kernel interactive command line | Legacy support code |
| `boot/kernelCpp/MemoryManager.cpp` | Legacy pre-kernel bump allocator and E820 display | Implemented, not a general-purpose allocator |
| `boot/kernelCpp/Timer.cpp` | Legacy pre-kernel PIT IRQ0 tick and sleep | Legacy support code |
| `boot/kernelCpp/cpu/DescriptorTable.cpp` | Legacy pre-kernel GDT/IDT entries | Legacy support code |
| `boot/kernelCpp/cpu/InterruptHandler.cpp` | Legacy pre-kernel exception/IRQ dispatch | Legacy support code |
| `boot/kernelCpp/drivers/Screen.cpp` | Legacy pre-kernel VGA text buffer, cursor, clearing, and scrolling | Legacy support code |
| `boot/kernelCpp/drivers/Keyboard.cpp` | Legacy pre-kernel PS/2 scancode handling and QWERTZ mapping | Legacy support code |
| `boot/kernelCpp/drivers/Serialport.cpp` | Legacy pre-kernel COM1 initialization and output helpers | Implemented |
| `boot/kernelCpp/drivers/Disk.cpp` | Legacy pre-kernel ATA/IDE identification and PIO read/write path | Implemented; hardware validation pending |
| `boot/kernelCpp/libc/` | Legacy pre-kernel freestanding memory, string, formatting, and C++ helpers | Implemented |

Detailed component guides: [Pre-kernel](pre-kernel.md), [Rust kernel](kernel.md), and [Drivers](drivers.md).

## Memory map

The bootloader and 32-bit pre-kernel use fixed low-memory addresses. The pre-kernel is linked at `0xB200`, immediately after its protected-mode stub; the 64-bit Rust kernel is linked separately at `0x100000`.

| Address | Use |
| --- | --- |
| `0x7C00` | Stage 1 MBR bootloader entry |
| `0x9000` | Stage 2 stack area |
| `0x9002` | BIOS boot drive number saved by stage 1 |
| `0x9100` | 16-bit E820 entry count; following two bytes are padding |
| `0x9104` | E820 entries, 24 bytes each |
| `0xA000` | Stage 2 code and boot-time scratch buffer |
| `0xB000` | Protected-mode stub and boot-time scratch buffer |
| `0xB200` | 32-bit pre-kernel code link address |
| `0xB8000` | VGA text memory |
| `0x200000` | Starting point of the legacy pre-kernel bump-allocator counter |
| `0x90000` | Temporary stack used during the protected-mode transition |
| `0xE00000` | Pre-kernel stack top set by `kernel_entry.asm` |
| `0x70000` | PML4 page table for the 64-bit transition |
| `0x71000` | Page-directory-pointer table |
| `0x72000` | Page directory with 2 MiB mappings |
| `0x73000`–`0x93000` | Thirty-two identity-mapping page tables |
| `0x100000` | 64-bit Rust kernel load address |
| `0x200000` | 64-bit Rust kernel stack top |
| `0x500000`–`0x600000` | Unused; kernel stacks come from the [block allocator](../kernel/shared/src/blocks.rs) |
| `0x320000`–`0x328000` | Graphics framebuffer/back-buffer page tables |
| `0x400000`–`0x500000` | Per-process virtual ELF image region |
| `0x600000`–`0x640000` | Four 64 KiB Rust kernel-module slots |
| `0x700000`–`0x800000` | Per-process virtual user stack region |
| `0x800000`–`0x1000000`, from `0x2000000` | Pages for programs, checked against the E820 map |
| `0x1000000` | Graphics back buffer (about 8 MiB) |

The legacy pre-kernel `MemoryManager::printMemoryInfo()` can read and display the E820 count and entries. Its bump allocator advances in 4 KiB units and does not use E820, and the current loader does not initialize it. The 64-bit Rust kernel hands out single pages of the memory that the E820 map declares usable, except boot, kernel and graphics ranges, and takes them back when a program ends.

## Rust kernel initialization sequence

After the pre-kernel's one-way handoff, the Rust `_start` entry sets the stack and calls `kernel_main()` in [main.rs](../kernel/x64/src/main.rs). The Rust kernel initializes serial/VGA output, ATA and FAT32 checks, keyboard configuration, process memory, network and module services, the 64-bit IDT, timer, keyboard, mouse, framebuffer, and user-mode support. It then starts the shell thread and unified scheduler. See [Rust kernel](kernel.md) for the source map.

The older C++ `Kernel::init()` sequence is legacy pre-kernel support code, not the runtime kernel's initialization path; see the [pre-kernel guide](pre-kernel.md).

## Interrupt architecture

The 64-bit Rust kernel implements its IDT, PIC remapping, and IRQ dispatch in [idt.rs](../kernel/x64/src/arch/x86_64/idt.rs) and [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm). The 32-bit pre-kernel also contains a legacy 256-entry C++ IDT and dispatcher; those are separate pre-kernel support code, not the runtime kernel's interrupt architecture. See [Drivers](drivers.md) and the [pre-kernel guide](pre-kernel.md).

## Build and image pipeline

The Makefile discovers 32-bit C++ pre-kernel sources in `boot/kernelCpp/` and its `drivers/`, `cpu/`, and `libc/` subfolders. NASM assembles the boot stages and interrupt stubs. The linker produces a flat pre-kernel binary at `0xB200` and an ELF variant for debugging.

```text
NASM boot stages
  -> boot_stage1.bin
  -> boot_stage2.sys

32-bit pre-kernel C/C++ objects + assembly objects
  -> i386-elf-ld -Ttext 0xB200 --oformat binary
  -> kernel.bin (pre-kernel payload)

bootkernel.bin + kernel.bin (pre-kernel payload)
  -> kernel.sys

boot_stage2.sys + kernel.sys
  -> FAT32 files BOOT2.SYS and KERNEL.SYS

boot_stage1.bin
  -> first bytes of mantoshdd.img sector 0
```

The 64-bit Rust kernel is built with Cargo for `x86_64-unknown-none` and linked at `0x100000`. Its raw image is padded to 512 KiB and written to LBA 1 of `mantoshdd.img`. The 32-bit pre-kernel reads that image with its legacy ATA driver before entering long mode. The `msh`, `desktop`, process-test `worker` and `parent`, SDK `hello`, `webserver`, `telnetd`, and `mrustc` programs are built as ELF64 and copied into `/bin`. The self-hosted compiler sample is installed as `/compiler/hello.rs`. The Python tools in `tools/` generate position-independent test modules, which are copied to `/modules/example.mod` and `/modules/driver.mod`. QEMU is invoked as `qemu-system-x86_64`.

`copystuff` uses a loop device with a 1,048,576-byte offset (sector 2048), mounts it at `/mnt/mantosHD`, copies the boot files, programs, static content, and compiler sample, unmounts it, and runs `copyboot.py`. `copyboot.py` writes the stage 1 bytes to the beginning of the image while preserving the partition table.

The expected cross-tools are `/usr/local/i386elfgcc/bin/i386-elf-g++`, `i386-elf-ld`, and `i386-elf-gdb`. Adjust `CC`, `LD`, and `GDB` in the [Makefile](../Makefile) if the toolchain is installed elsewhere. The current flags include `-ffreestanding`, `-m32`, `-fno-exceptions`, `-fno-rtti`, `-fno-pic`, and `-fno-pie`.

## Run targets

| Target | Action |
| --- | --- |
| `runMant` | Build, copy files into the image, and start QEMU |
| `runDebug` | Build the pre-kernel ELF image, start QEMU paused with a GDB server on port 1234, load `kernel.elf` pre-kernel symbols, and attach GDB to `localhost:1234` |
| `mountImage` / `umountImage` | Mount or unmount the image partition |
| `emptyDiskImage` | Create a raw `hd0.bin`; partitioning and FAT32 formatting are separate steps |
| `clean` | Remove generated objects and binaries |

The older `run` target refers to `os-image.bin` and `hdd0_fat32.img`; it is not the current `mantoshdd.img` workflow.
