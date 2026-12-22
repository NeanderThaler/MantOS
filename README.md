# MantOS

MantOS is a hobby operating system. Its current PC boot path uses a custom two-stage NASM bootloader and a 32-bit C++ [pre-kernel/intermediary](%23documentation/pre-kernel.md) to enter a 64-bit Rust kernel. The [shared platform roadmap](%23documentation/immediate-next-steps.md) targets one MantOS release for x86-64 and Raspberry Pi ARMv6. The Pi currently runs experimental probes, not the full OS.

## Features

- **Custom bootloader**
  - Stage 1 (MBR code) finds the active partition, parses the FAT32 BPB, and loads `BOOT2.SYS`.
  - Stage 2 reads the BIOS E820 memory map and loads `KERNEL.SYS` from the FAT32 root directory, following its FAT cluster chain.
  - A small stub at the start of `KERNEL.SYS` loads a GDT, switches to 32-bit protected mode, and jumps to the 32-bit C++ pre-kernel.
  - The [pre-kernel/intermediary](%23documentation/pre-kernel.md) reads a raw 64-bit Rust kernel from LBA 1, enables long mode, and jumps to it; it is not the runtime kernel.
- **CPU setup (64-bit Rust kernel)**: kernel/user GDT and TSS support, a 256-entry IDT, CPU exception handlers that end a faulting process without stopping the kernel, timer/keyboard/mouse/network IRQ handlers, and 8259 PIC remapping. The legacy 32-bit pre-kernel separately contains its GDT/IDT, CPU exception handlers (0–31), and IRQ handlers (32–47).
- **Drivers (64-bit Rust kernel)**
  - VGA text mode (80×25) with hardware cursor and scrolling
  - PS/2 keyboard (scancode set 1, selectable English/German QWERTZ layouts)
  - Serial port COM1 (38400 baud, 8N1) for debug output
  - PIT timer (100 Hz tick)
  - ATA/IDE disk identification and PIO read/write support (hardware validation pending)
  - Framebuffer and PS/2 mouse support for the desktop process
- **Legacy pre-kernel support**: C++ VGA/keyboard/serial/ATA drivers, a roughly 10 kHz busy-wait timer, and the [pre-kernel/intermediary](%23documentation/pre-kernel.md)'s legacy driver and CPU code.
- **Legacy pre-kernel memory**: simple bump allocator starting at `0x200000` (`free` is a no-op); the Rust kernel uses separate process allocators.
- **Legacy pre-kernel mini libc**: memory and string helpers, plus `snprintf` / `vsnprintf` (`%d %u %x %X %c %s`, simple zero padding).
- **Rust kernel shell** with a `K>` prompt, sixteen concurrent user-process slots with private memory, user-mode `msh`, and dynamically loaded PIC kernel modules with a driver registry.
- **Network services**: an automatically started `webserver` for static HTTP content and `telnetd` for a basic remote shell, with concurrent QEMU host forwarding.
- **Self-hosted compiler**: `mrustc` compiles a small Rust subset inside MantOS into a runnable ELF64 program.
- **Separate desktop process**: the text shell starts at boot; `desktop` launches `/bin/desktop`, a user-mode window manager for common screen sizes using Rust kernel framebuffer/input syscalls.

## Shell Commands

| Command   | Description                                  |
|-----------|----------------------------------------------|
| `cls`     | Clear the screen                             |
| `meminfo` | Show the BIOS E820 memory map                |
| `msh`     | Start the user-mode MantOS Shell             |
| `desktop` | Start `/bin/desktop` without blocking; reject duplicate instances |
| `spawn <path>` | Start a background process (sixteen slots) |
| `waitall` | Wait for and reap all background processes |
| `run <path>` | Run a process and wait for it             |
| `ps`      | List process IDs and states                  |

The 64-bit Rust kernel shell also accepts `modload <path>`, `modunload <path>`, `modreload <path>`, and `modscan <directory>` for modules stored under `/modules`.

Any other input prints `Unknown Command: <command>`.

## MantOS Shell

The user-mode `msh` program provides a `msh>` prompt. It supports `help`, `exit`, `ls [path]`, `cat <path>`, `cd [path]`, `pwd`, `path`/`PATH`, `layout`, and `edit`/`nano`. With the default `PATH=/bin`, a bare command such as `HELLO` runs `/bin/HELLO`; names containing `/` are executed directly. Programs can receive whitespace-separated arguments, for example `mrustc /compiler/hello.rs /bin/hello`. Commands run in the foreground and wait for exit. `spawn <executable>` starts a background process and prints its PID; `wait <pid>` waits for it and prints the exit status. `PATH=/bin:/other` changes the colon-separated search path, and `PATH` displays it. Filesystem access supports case-sensitive FAT32 long filenames and writing existing files or new 8.3 files; `/hello.txt` is included as a small `cat` test file. The editor preserves existing LF and CRLF newline styles independently when saving.

## Boot Process

```mermaid
flowchart LR
    A[BIOS] --> B["Stage 1 (MBR)<br/>0x7C00"]
    B -->|loads BOOT2.SYS| C["Stage 2<br/>0xA000"]
    C -->|E820 map, loads KERNEL.SYS| D["bootkernel stub<br/>0xB000"]
    D -->|GDT + protected mode| E["kernelCPP pre-kernel entry<br/>0xB200"]
    E --> F["C++ kernel_main()<br/>32-bit pre-kernel"]
    F -->|reads LBA 1; paging + long mode| G["64-bit Rust kernel _start<br/>0x100000"]
```

## Memory Map

| Address      | Usage                                      |
|--------------|--------------------------------------------|
| `0x7C00`     | Stage 1 bootloader                         |
| `0x9000`     | Stage 2 stack                              |
| `0x9002`     | BIOS boot drive number                     |
| `0x9100`     | E820 entry count                           |
| `0x9104`     | E820 entries (24 bytes each)               |
| `0xA000`     | Stage 2 bootloader                         |
| `0xB000`     | `KERNEL.SYS` (protected mode stub)         |
| `0xB200`     | 32-bit pre-kernel code (link address)      |
| `0xB8000`    | VGA text memory                            |
| `0x200000`   | Legacy pre-kernel bump-allocator counter   |
| `0xE00000`   | Pre-kernel stack top                       |
| `0x70000`–`0x72000` | 64-bit transition page tables       |
| `0x100000` | 64-bit Rust kernel load address            |
| `0x200000` | 64-bit Rust kernel stack top               |
| `0x500000`–`0x54C000` | Nineteen Rust kernel ring-0 scheduler stacks |
| `0x600000`–`0x640000` | Rust kernel-module slots         |
| `0x800000`–`0x1000000`, from `0x2000000` | Pages for programs, checked against the E820 map |

The legacy pre-kernel layout retains its low-memory `0xFFFF` limit; see [#documentation/memorymap.txt](%23documentation/memorymap.txt). The 64-bit Rust kernel image is separately padded to 128 KiB and loaded at `0x100000`.

## Project Structure

```
boot/      BIOS stages and the 32-bit C++ pre-kernel/intermediary
  stage1/  MBR loader and real-mode helpers
  stage2/  FAT32 loader and protected-mode stub
  kernelCpp/  Pre-kernel entry, long-mode transition, legacy CPU, drivers, and libc
kernel/    One MantOS kernel for two machines
  shared/  Code both use: startup checks, file interfaces, network formats, log records
  x64/     PC: 64-bit Rust kernel, module manager, and driver registry
  arm/     Raspberry Pi 1 B+: ARMv6 startup, drivers, and trial images
modules/   Loadable module sources and generated test images
programs/  Disk-based user programs such as `msh` and the `top` process monitor
tools/     Module generators and disk-image utilities
```

The current PC boot files are grouped under `boot/stage1`, `boot/stage2`, and `boot/kernelCpp`; see the [32-bit pre-kernel/intermediary](%23documentation/pre-kernel.md). The [64-bit kernel plan](%23documentation/plan.md) describes the longer-term separation of boot stages, the proposed `kernel32/` pre-kernel location, `kernel/x64/` Rust kernel, loadable modules, and user programs. Individual [program guides](%23documentation/programs/index.md) document the desktop, shell, examples, process tests, and SDK.

Files that are not part of the current build: `boot/stage1/bootsect.asm`, `boot/stage1/bootsect_hello.asm`, `boot/kernelCpp/cpu/interrupt.asm`, `boot/kernelCpp/kernelold.c`, and `boot/kernelCpp/drivers/hdd.c`.

## Requirements

- Linux (or WSL) with `make`, `sudo`, `losetup`, and `mount`
- `i386-elf` cross-compiler toolchain (`g++`, `ld`, `gdb`), by default in `/usr/local/i386elfgcc/bin`
- `nasm`
- `qemu-system-x86_64`
- Python 3
- A FAT32-formatted disk image `mantoshdd.img` with the partition starting at sector 2048, and a mount point at `/mnt/mantosHD`

Change `CC`, `LD`, and `GDB` in the [Makefile](Makefile) if your toolchain is installed elsewhere.

## Building and Running

```sh
make runMant
```

This assembles both bootloader stages, builds the 32-bit pre-kernel, 64-bit Rust kernel, `msh`, `desktop`, `top`, the process-test `worker` and `parent`, the SDK `hello` example, `webserver`, `telnetd`, and the self-hosted `mrustc` compiler, generates the test modules, copies the FAT32 files and compiler sample into the image, writes the 64-bit image to LBA 1, writes stage 1 to the first sector with [copyboot.py](copyboot.py), and starts QEMU. Serial output is written to `serial.log`.

From WSL, the same build-and-run flow can also be started with:

```sh
bash run.sh
```

Other targets:

| Target           | Description                                         |
|------------------|-----------------------------------------------------|
| `runDebug`       | Build pre-kernel `kernel.elf` and attach GDB to QEMU |
| `arm-build`      | Build the [ARMv6 Rust smoke object and separate firmware candidate](kernel/arm/rust/README.md) locally |
| `arm-check`      | Check the reference probe, raw Rust entry, ABI and Raspberry Pi tools locally; no board access |
| `arm-ethernet-check` | Test the B+ USB/Ethernet stack and diagnostic beacon locally using simulated peripherals and loopback |
| `arm-ethernet` | Build a separate [configured Ethernet image](kernel/arm/rust/README.md) without staging or booting it |
| `qemu-regression` | Boot a copy of the disk image in headless QEMU; check recovery from a faulting program, idle network clients, a killed service, and a warm reset |
| `mountImage`     | Mount the image partition at `/mnt/mantosHD`        |
| `umountImage`    | Unmount the image                                   |
| `emptyDiskImage` | Create an empty 135 MB raw disk image               |
| `clean`          | Remove build artifacts                              |

### Host tests and CI

From the repository root, run `tools/run_tests.sh` for all host tests and build checks, or pass `unit`, `pc-build`, `pi-build`, and/or `docs` to select parts. The script needs stable Rust with the `x86_64-unknown-linux-gnu` and `x86_64-unknown-none` targets, `nightly-2026-12-01` with `rust-src`, a host C linker, and `make`, `nasm`, `binutils`, and `binutils-arm-linux-gnueabihf` for the respective builds. It continues after failures and does not run QEMU or require hardware.

The [GitHub tests workflow](.github/workflows/tests.yml) runs those same script parts in parallel unit, PC-build, Pi-build, and documentation jobs for every pull request and every change of `master`. It can also be started by hand.

To run with Bochs instead, use [bochs.cfg](bochs.cfg):

```sh
bochs -f bochs.cfg
```

## Documentation

- [Documentation overview](%23documentation/index.md)
- [Immediate next steps](%23documentation/immediate-next-steps.md) — work packages, dependencies and parallel assignments for one MantOS platform
- [Architecture](%23documentation/architecture.md)
- [64-bit Rust kernel](%23documentation/kernel.md)
- [Pre-kernel and 32-bit intermediary](%23documentation/pre-kernel.md) — C++ handoff, legacy drivers/libc, and allocator role
- [Syscalls](%23documentation/syscalls.md) — x86-64 calling convention and syscall reference
- [Drivers](%23documentation/drivers.md)
- [Boot process and disk layout](%23documentation/boot.md)
- [Raspberry Pi plan](%23documentation/raspberry-pi-plan.md) — Linux-first ARMv6 trials, watchdog recovery and network diagnostics
- [Implemented features and limitations](%23documentation/implementation.md)
- [64-bit kernel plan](%23documentation/plan.md) — planned architecture and repository layout
- [Runtime module updates and rollback](%23documentation/runtime-module-updates.md) — proposed user-space module updates, AI-requested rollback, automatic crash recovery, and restart-gated fallback changes
- [Native compiler and linker toolchain](%23documentation/toolchain-plan.md) — deferred PCC/linker porting and evaluation of a native Rust toolchain
- [Processes and multithreading plan](%23documentation/process.md) — proposed process model, private address spaces, unified scheduler, syscall ABI, and implementation phases
- [Executables and user-program ABI plan](%23documentation/executables.md) — proposed static ELF64 profile, memory layout, startup and syscall contracts, SDK, and implementation phases
- [Networking plan](%23documentation/network.md) — proposed NIC, IPv4, ARP, UDP, and TCP architecture and phases
- [Graphics and window manager plan](%23documentation/graphics.md) — proposed 1920×1080 framebuffer, renderer, compositor, and window manager
- [Documentation viewer](http://127.0.0.1:8766/) — live Markdown, nested folders, section search, and Mermaid diagrams.

Start the [dynamic viewer](%23documentation/viewer/docs_service.py) from the repository root with `py ".\#documentation\viewer\docs_service.py" --port 8766` on Windows or from WSL:

```sh
cd /mnt/c/Projects/MantOS
python3 ./#documentation/viewer/docs_service.py --port 8766
```

## Known Limitations

- Stage 1 uses CHS reads, only the low 16 bits of the partition LBA, and loads a fixed number of sectors for `BOOT2.SYS`.
- Stage 1 does not explicitly enable A20 or use paging; the pre-kernel later enables long-mode paging.
- ATA/IDE PIO support still needs QEMU and physical-hardware validation; writes are limited to whole sectors.
- The legacy 32-bit allocator never frees memory and ignores the E820 map.
- The 64-bit Rust process loader uses E820-checked reusable slot allocation; a general page allocator remains future work.
- Per-process keyboard routing and comprehensive console/driver locking are not implemented.