# Architecture

MantOS has two targets: the PC with an x86-64 Rust kernel and the Raspberry Pi
1 B+ with an ARMv6 Rust kernel. Hardware-independent rules are in
[kernel/shared](../kernel/shared/). The 32-bit C++ component in
[boot/kernelCpp](../boot/kernelCpp/) is a one-way [pre-kernel](pre-kernel.md),
not the runtime kernel.

## Overview

| Part | Responsibility |
| --- | --- |
| [boot/](../boot/) | BIOS stages and the 32-bit pre-kernel |
| [kernel/shared/](../kernel/shared/) | Scheduler, processes, files, network, drawing, and other shared rules |
| [kernel/x64/](../kernel/x64/) | PC entry, page tables, drivers, modules, and runtime kernel |
| [kernel/arm/rust/](../kernel/arm/rust/) | Pi entry, memory, scheduler, drivers, and firmware images |
| [programs/](../programs/) | User programs and their shared SDK |
| [modules/](../modules/) | Example loadable PC kernel module |
| [tools/](../tools/) | Build, test, disk, and diagnostic utilities |

```mermaid
flowchart LR
    A[BIOS] --> B[Stage 1 at 0x7C00]
    B --> C[Stage 2 at 0xA000]
    C --> D[Protected-mode stub at 0xB000]
    D --> E[32-bit pre-kernel at 0xB200]
    E --> F[Read Rust image at 0x100000]
    F --> G[Paging and long mode]
    G --> H[Rust _start]
```

## PC boot and memory

The boot sequence is:

1. [stage1](../boot/stage1/) loads stage 2. [stage2](../boot/stage2/) collects
   the E820 memory map and loads the protected-mode kernel image at `0xB000`.
2. The protected-mode stub enters 32-bit protected mode and calls the
   pre-kernel at `0xB200`.
3. [kernel_entry.asm](../boot/kernelCpp/kernel_entry.asm) sets the pre-kernel
   stack top to `0xE00000` and calls `kernel_main()` in
   [Kernel.cpp](../boot/kernelCpp/Kernel.cpp).
4. The pre-kernel reads and validates `/MantOS/kernel/current/kernel.sys` from the first FAT32 partition, falling back to `fallback` and then the legacy slot. It stages the image, loads it at
   `0x100000` after the E820 check, probes graphics, calls `prepare_long_mode()`, and enters long
   mode. It does not call the legacy `Kernel::init()` object path.
5. [Loader64.cpp](../boot/kernelCpp/Loader64.cpp) builds the initial identity
   mappings. Its PML4, PDPT, and page directory are at `0x70000`, `0x71000`,
   and `0x72000`; 32 initial page tables start at `0x73000`. The mappings
   cover the first 64 MiB.
6. [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm) sets the Rust boot
   stack top to `0x900000`, clears BSS, and calls `kernel_main()` in
   [main.rs](../kernel/x64/src/main.rs).

The [PC linker script](../kernel/x64/linker.ld) places the Rust image at
`0x100000`. It requires BSS to end at or below `0x800000`, within the reserved
7 MiB kernel window. The boot stack is at `0x900000`; the old fixed-slot limit
no longer applies to file sets.

| Address | Current use |
| --- | --- |
| `0x7C00` | Stage 1 entry |
| `0x9100`, `0x9104` | E820 count and entries |
| `0xA000` | Stage 2 code |
| `0xB000` | Protected-mode stub |
| `0xB200` | 32-bit pre-kernel link address |
| `0x70000`–`0x73000` | Initial PML4, PDPT, and page directory |
| `0x100000` | Rust kernel image |
| `0x800000` | Maximum kernel/BSS end from the linker assertion |
| `0x900000` | Rust boot stack top |
| `0x800000`–`0x841000` | Rust direct-map page tables |
| `0x900000`–`0x910000` | Rust boot stack |
| `0x1000000`–`0x2000000` | Graphics back-buffer reservation |

The Rust physical allocator in [physical.rs](../kernel/x64/src/process/physical.rs)
uses a supervisor direct map at `0xffff800000000000` for usable memory below
64 GiB. Process image and stack virtual ranges are `0x400000`–`0x500000` and
`0x700000`–`0x800000`; see [process.md](process.md#memory-on-the-pc).

## Raspberry Pi layout

The Pi firmware starts at `0x8000`. [start.S](../kernel/arm/start.S) sets the
stack from `__stack_top`, clears BSS, and calls `mantos_arm_entry()` with the
firmware device-tree pointer. The [Pi kernel linker script](../kernel/arm/kernel.ld)
places a 16 KiB stack after BSS and checks the early image limit at `0x18000`.

The [system and self-test images](../kernel/arm/rust/build.rs) use
[native-log.ld](../kernel/arm/native-log.ld). It has the same entry and stack,
but [build.rs](../kernel/arm/rust/build.rs) gives these images a larger
`IMAGE_LIMIT`. The build script
[build.py](../kernel/arm/rust/build.py) selects the target `armv6-none-eabi`
and CPU `arm1176jzf-s`.

The [Pi memory code](../kernel/arm/rust/src/memory.rs) reserves the first 8 MiB
for the kernel. Programs use `0x400000`–`0x500000` for images and
`0x700000`–`0x800000` for stacks. Additional pages use 1 GiB to 2 GiB. The ARM
MMU and cache operations are target-specific. The current [system image](../kernel/arm/rust/src/system.rs)
has its files in memory and uses no storage device; board details are in
[raspberry-pi.md](raspberry-pi.md).

## Build and disk image

| Command | Action |
| --- | --- |
| `make kernel64_image` | Build the PC Rust kernel and produce the padded kernel image |
| `make runMant` | Build the PC disk contents and start QEMU with an e1000 NIC |
| `make copystuff` | Copy boot files, programs, static content, and modules into the image |
| `make arm-build` | Build the basic Pi firmware candidate |
| `make arm-system` | Build the Pi status, network, and RAM-program system image |
| `make arm-selftest` | Build the Pi scheduler and process self-test image |
| `make runDebug` | Start QEMU paused with a GDB server and load the pre-kernel symbols |
| `make qemu-regression` | Run the PC regression script with `QEMU_DISK` |

The PC build uses Cargo for `x86_64-unknown-none`, then `objcopy` and the
[Makefile](../Makefile). `copystuff` mounts the partition at offset 1,048,576
bytes, copies the files, installs the Rust image as a kernel set, and runs
[copyboot.py](../copyboot.py) for the MBR. The remaining kernel/BSS limit is the reserved 7 MiB window. The Pi build uses the pinned nightly
toolchain and [build.py](../kernel/arm/rust/build.py). Host tests are described
in [implementation.md](implementation.md#host-side-rust-tests).

## Known limits

- Stage 1 uses CHS reads and a fixed load size. Stage 2 FAT32 cluster handling
  is experimental.
- The ATA/IDE driver is only tested in QEMU, not on a real PC.
- The Pi system image has a watchdog time limit. Only `/tmp` in memory is writable.
- Physical PC and Pi results are separate records in
  [raspberry-pi.md](raspberry-pi.md), not assumptions from QEMU.
- For work after this state, see [roadmap.md](roadmap.md).