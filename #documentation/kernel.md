# Kernel

Here, `kernel` means the 64-bit Rust runtime kernel in
[kernel/x64](../kernel/x64/). The 32-bit C++ code in
[boot/kernelCpp](../boot/kernelCpp/) is the [pre-kernel](pre-kernel.md). The
[architecture guide](architecture.md) describes the complete boot chain.

## Entry and initialization

The pre-kernel reads the validated Rust image from the selected kernel set, builds paging, and enters
long mode. The Rust [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm) sets
`RSP` to `0x900000`, clears BSS, and calls `kernel_main()` in
[main.rs](../kernel/x64/src/main.rs). The pre-kernel does not return.

The Rust initialization performs these steps:

1. Initializes serial and VGA output and writes the `K6` boot marker.
2. Reads the E820 map, validates the network DMA window, and initializes the
   physical allocator and direct map.
3. Initializes the user TSS, IDT, timer, keyboard, mouse, and framebuffer.
4. Initializes the e1000 network adapter when it is available.
5. Checks ATA and FAT32, reloads the keyboard layout, and runs the module and
   driver-registry startup checks.
6. Starts the kernel shell thread and enters the shared scheduler.

See [Processes and threads](process.md) for scheduling and address spaces, and
[Drivers](drivers.md) for the hardware inventory.

## Source map

| File or folder | Responsibility |
| --- | --- |
| [main.rs](../kernel/x64/src/main.rs) | Runtime entry and high-level initialization |
| [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm) | Boot stack, BSS clearing, interrupts, and context assembly |
| [arch/x86_64/](../kernel/x64/src/arch/x86_64/) | IDT, exceptions, syscalls, and user-mode transitions |
| [fault.rs](../kernel/x64/src/fault.rs) | Panic reporting and fatal halt |
| [drivers/](../kernel/x64/src/drivers/) | PC hardware drivers and driver registry |
| [fs/](../kernel/x64/src/fs/) and [fat32.rs](../kernel/shared/src/fat32.rs) | FAT32 mounting, files, and directories |
| [process/](../kernel/x64/src/process/) | Process memory, allocation, and page mapping |
| [sched/mod.rs](../kernel/x64/src/sched/mod.rs) | PC context switches for the shared scheduler |
| [shared sched.rs](../kernel/shared/src/sched.rs) | Scheduler rules shared with the Pi |
| [modules/](../kernel/x64/src/modules/) | Module validation, loading, and lifecycle |
| [program/](../kernel/x64/src/program/) | Executable loading support |
| [net/](../kernel/x64/src/net/) | PC network adapter and shared-stack integration |
| [shell.rs](../kernel/x64/src/shell.rs) | Rust kernel shell and `K>` prompt |

## Faults and panics

Reports go to serial and VGA output. They include the exception name, vector,
error code, and instruction address. Page faults also include the accessed
address.

| Event | Result |
| --- | --- |
| CPU exception in user mode | The process ends with status 139 (`EXIT_FAULT`). Other processes continue. |
| CPU exception in kernel mode | The kernel reports it and halts. |
| Double fault, NMI, or machine check | The kernel reports it and halts. |
| Rust panic | The message and source location are printed, then the kernel halts. |

A user page fault can instead add a stack page when the fault is in the allowed
stack range. Exit, fault, and kill release graphics ownership, sockets, and
terminals immediately. Process memory is released after the thread stops.

RAM can survive a warm reset. The loader fills the raw image and the kernel clears BSS, so
`_start` clears BSS before Rust code runs. The [linker script](../kernel/x64/linker.ld)
requires BSS to end at or below `0x800000`, within the reserved kernel window;
the boot stack is separate at `0x900000`.

## Memory and allocation

The [PC physical allocator](../kernel/x64/src/process/physical.rs) consumes the
E820 map from stage 2. It reserves boot data, the kernel and its page tables,
module slots, the graphics back buffer, and memory outside the direct map. The
shared [block allocator](../kernel/shared/src/blocks.rs) allocates blocks of one,
two, or four 4 KiB pages and coalesces freed neighbors.

Programs, page tables, kernel stacks, and process-table chunks come from this
allocator. The legacy C++ `MemoryManager` in
[pre-kernel.md](pre-kernel.md#memory-and-allocator-role) is separate and is not
used by the Rust kernel.

## Shell and timer

The Rust [shell.rs](../kernel/x64/src/shell.rs) implements the `K>` prompt and
its process, desktop, layout, and module commands. The current command list is
in [implementation.md](implementation.md#kernel-shell). The
[timer driver](../kernel/x64/src/drivers/timer.rs) configures a 100 Hz PIT tick.
The older C++ shell and approximately 10 kHz busy-wait timer belong to the
[pre-kernel](pre-kernel.md).

## Files

Programs and the kernel use one file system: the FAT32 disk, and
[memory_files.rs](../kernel/shared/src/memory_files.rs) for `/tmp`. Files in
`/tmp` take single pages from the allocator, at most a quarter of all memory, and
are lost at a restart. A new version of a file is complete before it replaces the
old one. `/tmp` also works without a disk.

For the boot sequence and disk layout, see [Boot process and disk layout](boot.md).
For the whole system, see [Architecture](architecture.md).

## Known limits

- The ATA/IDE driver is only tested in QEMU, not on a real PC.
- x86-64 syscall pointer checks do not enforce ELF segment permissions. See
  [process.md](process.md#known-limits).
- Console and driver ownership is not a complete locking system. See
  [implementation.md](implementation.md#known-limits).