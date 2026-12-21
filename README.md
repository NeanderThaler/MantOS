# MantOS

MantOS is a hobby operating system. Its current PC boot path uses a custom two-stage NASM bootloader and a 32-bit C++ loader to enter a 64-bit Rust kernel. The [shared platform roadmap](%23documentation/immediate-next-steps.md) targets one MantOS release for x86-64 and Raspberry Pi ARMv6. The Pi currently runs experimental probes, not the full OS.

## Features

- **Custom bootloader**
  - Stage 1 (MBR code) finds the active partition, parses the FAT32 BPB, and loads `BOOT2.SYS`.
  - Stage 2 reads the BIOS E820 memory map and loads `KERNEL.SYS` from the FAT32 root directory, following its FAT cluster chain.
  - A small stub at the start of `KERNEL.SYS` loads a GDT, switches to 32-bit protected mode, and jumps to the kernel.
  - The 32-bit loader reads a raw 64-bit Rust kernel from LBA 1, enables long mode, and jumps to it.
- **CPU setup**: GDT (kernel and user segments), 256-entry IDT, CPU exception handlers (0–31), IRQ handlers (32–47), and 8259 PIC remapping.
- **Drivers**
  - VGA text mode (80×25) with hardware cursor and scrolling
  - PS/2 keyboard (scancode set 1, selectable English/German QWERTZ layouts)
  - Serial port COM1 (38400 baud, 8N1) for debug output
  - PIT timer (about 10 kHz tick) with busy-wait `sleep`
  - ATA/IDE disk identification and PIO read/write support (hardware validation pending)
- **Memory**: simple bump allocator starting at `0x200000` (`free` is a no-op).
- **Mini libc**: memory and string helpers, plus `snprintf` / `vsnprintf` (`%d %u %x %X %c %s`, simple zero padding).
- **Kernel shell** with a `K>` prompt, eight concurrent user-process slots with private memory, user-mode `msh`, and dynamically loaded PIC kernel modules with a driver registry.
- **Network services**: an automatically started `webserver` for static HTTP content and `telnetd` for a basic remote shell, with concurrent QEMU host forwarding.
- **Self-hosted compiler**: `mrustc` compiles a small Rust subset inside MantOS into a runnable ELF64 program.
- **Separate desktop process**: the text shell starts at boot; `desktop` launches `/bin/desktop`, a user-mode 1920×1080 window manager using kernel framebuffer/input syscalls.

## Shell Commands

| Command   | Description                                  |
|-----------|----------------------------------------------|
| `cls`     | Clear the screen                             |
| `meminfo` | Show the BIOS E820 memory map                |
| `msh`     | Start the user-mode MantOS Shell             |
| `desktop` | Start `/bin/desktop` without blocking; reject duplicate instances |
| `spawn <path>` | Start a background process (eight slots) |
| `waitall` | Wait for and reap all background processes |
| `run <path>` | Run a process and wait for it             |
| `ps`      | List process IDs and states                  |

The 64-bit kernel shell also accepts `modload <path>`, `modunload <path>`, `modreload <path>`, and `modscan <directory>` for modules stored under `/modules`.

Any other input prints `Unknown Command: <command>`.

## MantOS Shell

The user-mode `msh` program provides a `msh>` prompt. It supports `help`, `exit`, `ls [path]`, `cat <path>`, `cd [path]`, `pwd`, `path`/`PATH`, `layout`, and `edit`/`nano`. With the default `PATH=/bin`, a bare command such as `HELLO` runs `/bin/HELLO`; names containing `/` are executed directly. Programs can receive whitespace-separated arguments, for example `mrustc /compiler/hello.rs /bin/hello`. Commands run in the foreground and wait for exit. `spawn <executable>` starts a background process and prints its PID; `wait <pid>` waits for it and prints the exit status. `PATH=/bin:/other` changes the colon-separated search path, and `PATH` displays it. Filesystem access supports case-sensitive FAT32 long filenames and writing existing files or new 8.3 files; `/hello.txt` is included as a small `cat` test file. The editor preserves existing LF and CRLF newline styles independently when saving.

## Boot Process

```mermaid
flowchart LR
    A[BIOS] --> B["Stage 1 (MBR)<br/>0x7C00"]
    B -->|loads BOOT2.SYS| C["Stage 2<br/>0xA000"]
    C -->|E820 map, loads KERNEL.SYS| D["bootkernel stub<br/>0xB000"]
    D -->|GDT + protected mode| E["kernel_entry<br/>0xB200"]
    E --> F["kernel_main()<br/>32-bit loader"]
    F -->|reads LBA 1| G["64-bit Rust kernel<br/>0x100000"]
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
| `0xB200`     | Kernel code (link address)                 |
| `0xB8000`    | VGA text memory                            |
| `0x200000`   | Kernel heap (bump allocator)               |
| `0xE00000`   | Kernel stack top                           |
| `0x70000`–`0x72000` | 64-bit transition page tables       |
| `0x100000` | 64-bit Rust kernel load address            |
| `0x200000` | 64-bit kernel stack top                    |
| `0x500000`–`0x52C000` | Eleven ring-0 scheduler stacks            |
| `0x600000`–`0x640000` | Kernel-module slots              |
| `0x400000`–`0x4000000` | E820-checked reusable eight-process slot pool |

The kernel currently has to fit below `0xFFFF`. See [#documentation/memorymap.txt](%23documentation/memorymap.txt) for details.

## Project Structure

```
boot/      Bootloader stages and self-contained 32-bit C++ loader
  stage1/  MBR loader and real-mode helpers
  stage2/  FAT32 loader and protected-mode stub
  kernelCpp/  C++ loader, entry, long-mode transition, CPU, drivers, and libc
kernel64/  64-bit Rust kernel, module manager, and driver registry
modules/   Loadable module sources and generated test images
programs/  Disk-based user programs such as `msh` and the `top` process monitor
tools/     Module generators and disk-image utilities
```

The current PC boot files are grouped under `boot/stage1`, `boot/stage2`, and `boot/kernelCpp`. The [64-bit kernel plan](%23documentation/plan.md) describes the longer-term separation of boot stages, `kernel32/`, `kernel64/`, loadable modules, and user programs. Individual [program guides](%23documentation/programs/index.md) document the desktop, shell, examples, process tests, and SDK.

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

This assembles both bootloader stages, builds the 32-bit loader, 64-bit Rust kernel, `msh`, `desktop`, `top`, the process-test `worker` and `parent`, the SDK `hello` example, `webserver`, `telnetd`, and the self-hosted `mrustc` compiler, generates the test modules, copies the FAT32 files and compiler sample into the image, writes the 64-bit image to LBA 1, writes stage 1 to the first sector with [copyboot.py](copyboot.py), and starts QEMU. Serial output is written to `serial.log`.

From WSL, the same build-and-run flow can also be started with:

```sh
bash run.sh
```

Other targets:

| Target           | Description                                         |
|------------------|-----------------------------------------------------|
| `runDebug`       | Build `kernel.elf` and attach GDB to QEMU           |
| `arm-build`      | Build the [ARMv6 Rust smoke object and separate firmware candidate](kernelarm/rust/README.md) locally |
| `arm-check`      | Check the reference probe, raw Rust entry, ABI and Raspberry Pi tools locally; no board access |
| `arm-ethernet-check` | Test the B+ USB/Ethernet stack and diagnostic beacon locally using simulated peripherals and loopback |
| `arm-ethernet` | Build a separate [configured Ethernet image](kernelarm/rust/README.md) without staging or booting it |
| `mountImage`     | Mount the image partition at `/mnt/mantosHD`        |
| `umountImage`    | Unmount the image                                   |
| `emptyDiskImage` | Create an empty 135 MB raw disk image               |
| `clean`          | Remove build artifacts                              |

To run with Bochs instead, use [bochs.cfg](bochs.cfg):

```sh
bochs -f bochs.cfg
```

## Documentation

- [Documentation overview](%23documentation/index.md)
- [Immediate next steps](%23documentation/immediate-next-steps.md) — work packages, dependencies and parallel assignments for one MantOS platform
- [Architecture](%23documentation/architecture.md)
- [Kernel](%23documentation/kernel.md)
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
- A20 is not explicitly enabled; no paging.
- ATA/IDE PIO support still needs QEMU and physical-hardware validation; writes are limited to whole sectors.
- The legacy 32-bit allocator never frees memory and ignores the E820 map.
- The 64-bit process loader uses E820-checked reusable slot allocation; a general page allocator remains future work.
- Per-process keyboard routing and comprehensive console/driver locking are not implemented.