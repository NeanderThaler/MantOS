# Architecture

MantOS runs on three machines: the PC with an x86-64 Rust kernel, and the
Raspberry Pi 1 B+ (ARMv6) and the Galaxy Tab S (ARMv7-A), which share the ARM
Rust kernel. Hardware-independent rules are in
[kernel/shared](../kernel/shared/). The 32-bit C++ component in
[boot/kernelCpp](../boot/kernelCpp/) is a one-way [pre-kernel](pre-kernel.md),
not the runtime kernel.

## Overview

| Part | Responsibility |
| --- | --- |
| [boot/](../boot/) | BIOS stages and the 32-bit pre-kernel |
| [kernel/shared/](../kernel/shared/) | Scheduler, processes, files, network, drawing, and other shared rules |
| [kernel/x64/](../kernel/x64/) | PC entry, page tables, drivers, and runtime kernel |
| [kernel/arm/rust/](../kernel/arm/rust/) | The ARM kernel: memory, scheduler, Pi and tablet drivers, and images |
| [kernel/arm/tab/](../kernel/arm/tab/) | Entry code of the tablet, its images and the tools which run them |
| [programs/](../programs/) | User programs and their shared SDK |
| [tools/](../tools/) | Build, test, disk, and diagnostic utilities |

```mermaid
flowchart LR
    A[BIOS] --> B[Stage 1 at 0x7C00]
    B --> C[Stage 2 at 0xA000]
    C --> D[Protected-mode stub at 0xB000]
    D --> E[32-bit pre-kernel entry at 0xB200]
    E --> F[Read Rust image at 0x100000]
    F --> G[Paging and long mode]
    G --> H[Rust _start]
```

## PC boot and memory

The boot sequence is:

1. [stage1](../boot/stage1/) loads stage 2. [stage2](../boot/stage2/) collects
   the E820 memory map and loads the protected-mode kernel image at `0xB000`.
2. The protected-mode stub enters 32-bit protected mode and calls the
   pre-kernel entry at `0xB200`. Its growing text and BSS start at `0x10200`.
3. [kernel_entry.asm](../boot/kernelCpp/kernel_entry.asm) sets the pre-kernel
   stack top to `0x03000000` and calls `kernel_main()` in
   [Kernel.cpp](../boot/kernelCpp/Kernel.cpp).
4. The pre-kernel reads and validates a kernel set in `/MantOS/kernel` on the
   first FAT32 partition: the active one, which is `current` unless the record
   `boot.st8` names another, or a staged `next` once. If it fails, it takes the
   fallback set and then the legacy sectors. It loads the image at
   `0x100000` after the E820 check, probes graphics, calls `prepare_long_mode()`, and enters long
   mode. It does not call the legacy `Kernel::init()` object path.
5. [Loader64.cpp](../boot/kernelCpp/Loader64.cpp) builds the initial identity
   mappings. Its PML4, PDPT, and page directory are at `0x70000`, `0x71000`,
   and `0x72000`; 32 initial page tables start at `0x73000`. The mappings
   cover the first 64 MiB.
6. [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm) sets the Rust boot
   stack top to `0x300000`, clears BSS, and calls `kernel_main()` in
   [main.rs](../kernel/x64/src/main.rs).

The [PC linker script](../kernel/x64/linker.ld) places the Rust image at
`0x100000`. It requires BSS to end at or below `0x2E0000`, below the user image
at `0x400000`. The boot stack reservation is `0x2E0000`–`0x300000`; the old
fixed-slot limit no longer applies to file sets.

| Address | Current use |
| --- | --- |
| `0x7C00` | Stage 1 entry |
| `0x94000`, `0x94004` | E820 count and entries |
| `0xA000` | Stage 2 code |
| `0xB000` | Protected-mode stub |
| `0xB200` | 32-bit pre-kernel entry and BIOS protected-mode thunk |
| `0x10000` | BIOS real-mode stub, copied to `0x6000` |
| `0x10200`–`0x60000` | Growing pre-kernel text, data and BSS |
| `0x60000` | BIOS/VESA bounce buffer; pre-kernel must end before it |
| `0x70000`–`0x73000` | Initial PML4, PDPT, and page directory |
| `0x73000`–`0x93000` | 32 initial page tables |
| `0x100000` | Rust kernel image |
| `0x2E0000` | Maximum kernel/BSS end from the linker assertion |
| `0x02FE0000`–`0x03000000` | Pre-kernel boot stack reservation |
| `0x2E0000`–`0x300000` | Rust boot stack reservation |
| `0x800000`–`0x841000` | Rust direct-map page tables |
| `0x1000000`–`0x2000000` | Graphics back-buffer reservation |

The Rust physical allocator in [physical.rs](../kernel/x64/src/process/physical.rs)
uses a supervisor direct map at `0xffff800000000000` for usable memory below
64 GiB. Process image and stack virtual ranges are `0x400000`–`0x500000` and
`0x700000`–`0x800000`; see [process.md](process.md#memory-on-the-pc). The Rust
kernel names the addresses of its page tables in
[page_tables.rs](../kernel/x64/src/arch/x86_64/page_tables.rs).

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

The [ARM memory code](../kernel/arm/rust/src/memory.rs) reserves the first 8 MiB
for the kernel on the Pi. Programs use `0x400000`–`0x500000` for images and
`0x700000`–`0x800000` for stacks. Additional pages use 1 GiB to 2 GiB. The ARM
MMU and cache operations are target-specific. The current [system image](../kernel/arm/rust/src/system.rs)
has its own files in memory and one FAT32 USB stick at `/usb`; it does not use
the SD card. Board details are in [raspberry-pi.md](raspberry-pi.md).

## Galaxy Tab S layout

The tablet's bootloader loads the image at `0x20008000`. Its
[entry code](../kernel/arm/tab/entry.S) turns off the MMU and data cache, clears
BSS, and calls `mantos_arm_entry()`. The [build script](../kernel/arm/rust/build.rs)
links with [native-log.ld](../kernel/arm/native-log.ld), a 64 KiB boot stack and a
limit of 4 MiB. The first 24 MiB of RAM, from `0x20000000`, are never handed out
to programs. The feature `tab` selects the board; its memory is in
[platform](../kernel/arm/rust/src/platform/mod.rs) and in the
[ARM README](../kernel/arm/rust/README.md#galaxy-tab-s).

## Build and disk image

| Command | Action |
| --- | --- |
| `make kernel64_image` | Build the PC Rust kernel and produce the padded kernel image |
| `make pc-stack-report` | Report PC kernel static frames larger than 4 KiB without changing default builds |
| `make runMant` | Build the PC disk contents and start QEMU with an e1000 NIC |
| `make copystuff` | Copy boot files, programs, and static content into the image |
| `make arm-build` | Build the basic Pi firmware candidate |
| `make arm-system` | Build the Pi status, network, and RAM-program system image |
| `make arm-selftest` | Build the Pi scheduler and process self-test image |
| `make tab-selftest` | Build the self-test image of the tablet |
| `make tab-system` | Build the tablet image with the desktop |
| `make runDebug` | Start QEMU paused with a GDB server and load the pre-kernel symbols |
| `make qemu-regression` | Run the PC regression script with `QEMU_DISK` |

The PC build uses Cargo for `x86_64-unknown-none`, then `objcopy` and the
[Makefile](../Makefile). `copystuff` creates or updates the FAT32 image with
mtools, installs the Rust image as a kernel set, and writes stage 1 to the MBR
without mounting the partition. The remaining kernel/BSS limit is the window below `0x2E0000`. The Pi build uses the pinned nightly
toolchain and [build.py](../kernel/arm/rust/build.py), the tablet images
[tab/build.py](../kernel/arm/tab/build.py). Host tests are described
in [implementation.md](implementation.md#host-side-rust-tests).

## Known limits

- Stage 1 and stage 2 use extended BIOS disk reads and checked FAT32 chains.
- The ATA/IDE driver is only tested in QEMU, not on a real PC.
- The Pi system image has a watchdog time limit. Only `/tmp` in memory and a USB
  stick at `/usb` are writable.
- The tablet image restarts into LineageOS after a time limit, unless it was
  built without one.
- Results on real devices are recorded, not assumed from QEMU: the Pi in
  [raspberry-pi.md](raspberry-pi.md), the tablet in
  [galaxy-tab.md](galaxy-tab.md).
- For work after this state, see [roadmap.md](roadmap.md).