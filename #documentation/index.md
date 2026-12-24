# MantOS documentation

MantOS is a hobby operating system for the PC (x86-64) and the Raspberry Pi 1 Model B+ (ARMv6). Both machines run the same kernel logic and the same programs. A port to the Galaxy Tab S uses the same kernel. The [roadmap](roadmap.md) shows what comes next.

## System

- [Architecture](architecture.md): the parts of the system, memory layout and build.
- [Processes and threads](process.md): programs in private memory, the scheduler, waiting and ending.
- [Executables](executables.md): the format of programs and how they start.
- [Network](network.md): from the network card to the calls of programs.
- [Graphics](graphics.md): how pictures get on the screen, and the window system.
- [System calls](syscalls.md): every call with its arguments and results.
- [Named services and shared memory](messages.md): requests, replies, timeouts and shared pages.
- [Program modules and fallback](modules.md): supervised services, recovery and replacement.
- [Settings](settings.md): keyboard, desktop, network and startup files in `/MantOS/conf`.
- [Features and limitations](implementation.md): what works, the commands of the shells, debugging and tests.

## PC

- [Boot process and disk layout](boot.md): from the BIOS to the kernel.
- [Pre-kernel](pre-kernel.md): the 32-bit C++ part that loads the 64-bit kernel.
- [64-bit kernel](kernel.md): startup, memory, faults and the kernel shell.
- [Drivers](drivers.md): hardware of the PC.

## Raspberry Pi

- [Raspberry Pi](raspberry-pi.md): the hardware, the rules that protect the board, and all runs on it.
- [Small display](st7789-display.md): wiring and findings.
- [Images and tests](../kernel/arm/rust/README.md): how to build and check them.

## Galaxy Tab S

- [Galaxy Tab S](galaxy-tab.md): the port, the rules that protect the tablet and all runs on it.

## Programs

The [program guides](programs/index.md) cover all programs and the [SDK](programs/sdk.md).

## Plans

- [Roadmap](roadmap.md): milestones and rules.
- [Kernel modules](runtime-module-updates.md): drivers and services as programs that can crash and be replaced.
- [msh over MCP](msh-mcp-plan.md): a shell for AI clients; a proposal.
- [Rust on MantOS](rust-plan.md): from `alloc` over the standard library to `rustc`.

## Quick start

The normal build and run path is WSL with QEMU. The disk image must already contain an active FAT32 partition starting at sector 2048.

```sh
cd /mnt/c/Projects/MantOS
bash run.sh
```

[run.sh](../run.sh) checks for `mantoshdd.img` and executes `make runMant`. The Makefile creates or updates the image with mtools, without mounting it or requiring root. See [the repository README](../README.md) for toolchain details.

## Source map

| Path | Purpose |
| --- | --- |
| [boot/](../boot/) | BIOS bootloader stages and the 32-bit C++ kernelCPP pre-kernel/intermediary |
| [boot/stage1/](../boot/stage1/) | MBR loader and real-mode helpers |
| [boot/stage2/](../boot/stage2/) | FAT32 loader, GDT, and protected-mode switch |
| [boot/kernelCpp/](../boot/kernelCpp/) | 32-bit C++ pre-kernel/intermediary and one-way loader, with legacy CPU, drivers, libc, and entry assembly; not the runtime kernel |
| [boot/kernelCpp/cpu/](../boot/kernelCpp/cpu/) | Legacy pre-kernel GDT/IDT, interrupt stubs and dispatch, and port I/O |
| [boot/kernelCpp/drivers/](../boot/kernelCpp/drivers/) | Legacy pre-kernel VGA screen, PS/2 keyboard, serial port, and ATA/IDE disk support |
| [boot/kernelCpp/libc/](../boot/kernelCpp/libc/) | Legacy pre-kernel freestanding memory, string, formatting, and C++ helpers |
| [programs/](../programs/) | User-mode desktop, shell, examples, process tests, `top` monitor, and SDK; see [program guides](programs/index.md) |

Files such as `boot/stage1/bootsect.asm`, `boot/stage1/bootsect_hello.asm`, `boot/kernelCpp/cpu/interrupt.asm`, `boot/kernelCpp/kernelold.c`, and `boot/kernelCpp/drivers/hdd.c` are legacy or unused by the current Makefile build.

## Documentation viewer

From the repository root, start the [Python service](viewer/docs_service.py) with `py ".\#documentation\viewer\docs_service.py" --port 8766` on Windows or `python3 ./#documentation/viewer/docs_service.py --port 8766` in WSL. Open `http://127.0.0.1:8766/`. The viewer runs only over HTTP; no HTML generation or internet connection is needed.

Open folders in the library, or press `/` or `Ctrl+K` to search by title, path or content. Search results jump to the first matching section. Use **On this page** for section links, and the browser's Back and Forward buttons to retrace your steps. Mermaid diagrams support zoom, reset and enlargement.

Add Markdown files anywhere under the documentation folder, outside the viewer and hidden directories. Nested folders appear automatically. The viewer checks for edits every two seconds while visible; **Refresh** checks immediately. The service's `SECTIONS` map sets the reading order and short titles for the main guides.
