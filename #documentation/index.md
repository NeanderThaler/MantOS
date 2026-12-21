# MantOS documentation

MantOS is a hobby operating system. The current PC boot path uses a 32-bit C++ loader to enter a 64-bit Rust kernel. The [immediate next steps](immediate-next-steps.md) bring x86-64 and Raspberry Pi ARMv6 into one shared kernel and release process. The Pi currently runs experimental probes, not the full OS.

## System

- [Architecture](architecture.md): component responsibilities, memory layout, initialization order, and the build pipeline.
- [Boot process and disk layout](boot.md): the MBR, FAT32 loading stages, protected-mode transition, and kernel entry.
- [Kernel](kernel.md): kernel entry, initialization, object model, memory manager, shell, and timer.
- [Syscalls](syscalls.md): the x86-64 calling convention, syscall numbers, arguments, return values, and limits.
- [Drivers](drivers.md): VGA screen, PS/2 keyboard, serial port, ATA/IDE disk support, and hardware ports.
- [Implemented features and limitations](implementation.md): a feature inventory, shell commands, debugging information, and known gaps.

## Programs

The [program guides](programs/index.md) cover the applications installed in `/bin` and the shared SDK.

- **Desktop and shell:** [Desktop](programs/desktop.md), [MantOS Shell](programs/msh.md), [Process monitor](programs/top.md).
- **Examples and process tests:** [Hello](programs/hello.md), [Parent](programs/parent.md), [Worker](programs/worker.md).
- **Network services:** [Webserver](programs/webserver.md), [Telnetd](programs/telnetd.md).
- **Development tools:** [mrustc](programs/mrustc.md), [User-program SDK](programs/sdk.md).

## Development plans

Start with [Immediate next steps](immediate-next-steps.md) for the overall work packages, dependencies, parallel assignments and release criteria. The plans below cover individual subsystems and distinguish implemented milestones from proposed work.

- [64-bit kernel plan](plan.md): the planned boot, kernel, driver, filesystem, multithreading, module, and program-execution architecture and repository layout.
- [Processes and multithreading plan](process.md): the process model, private address spaces, unified scheduler, syscall ABI, validated eight-process milestone, and implementation phases.
- [Executables and user-program ABI plan](executables.md): the proposed static ELF64 profile, memory layout, startup and syscall contracts, SDK, and implementation phases.
- [Networking plan](network.md): the QEMU e1000, Ethernet, IPv4, ARP, TCP, socket syscall, HTTP-server, and telnet-shell implementation and remaining phases.
- [Graphics and window manager plan](graphics.md): the proposed 1920×1080 framebuffer, software renderer, input, compositor, and window-manager architecture.
- [Multiple-shell window manager plan](window-manager-plan.md): the implemented terminal windows, taskbar, keyboard routing, resizing, cleanup, and cursor-overlay design.
- [msh MCP wrapper plan](msh-mcp-plan.md): a proposed MCP-only `msh` wrapper for shell commands, application keyboard input, and captured output.
- [Raspberry Pi plan](raspberry-pi-plan.md): tested Linux-first boot and watchdog recovery, ARMv6 work packages and the path to UDP diagnostics.
- [Runtime module updates and rollback](runtime-module-updates.md): proposed user-space module lifecycle, AI-requested rollback, automatic crash recovery, and restart-gated fallback replacement.
- [Native compiler and linker toolchain](toolchain-plan.md): deferred PCC and linker porting, plus the separate long-term evaluation of a native Rust toolchain.

## At a glance

| Area | Current implementation |
| --- | --- |
| CPU | 32-bit protected mode, GDT, IDT, exceptions 0–31, IRQs 32–47 |
| Storage | BIOS CHS bootloader reads, ATA/IDE PIO support, case-sensitive FAT32 long filenames with case-insensitive short-name fallback, and file writing |
| Display | 80×25 VGA text mode; double-buffered QEMU DISPI 1920×1080 framebuffer with a separate desktop process |
| Input | PS/2 keyboard with selectable English/German QWERTZ layouts and a mouse event queue |
| Memory | BIOS E820 map and a simple bump allocator |
| Time | PIT timer at approximately 10 kHz with busy-wait sleep |
| Diagnostics | COM1 serial port at 38400 baud, 8N1 |
| Shell | `K>` kernel shell and `msh>` user shell with filesystem, editor, process, layout, and desktop commands |

## Quick start

The normal build and run path is WSL with QEMU. The disk image must already contain an active FAT32 partition starting at sector 2048.

```sh
cd /mnt/c/Projects/MantOS
bash run.sh
```

[run.sh](../run.sh) checks for `mantoshdd.img` and executes `make runMant`. The Makefile mounts the partition to copy the boot files, so WSL root access or an interactive `sudo` password may be required. See [the repository README](../README.md) for toolchain details.

## Source map

| Path | Purpose |
| --- | --- |
| [boot/](../boot/) | BIOS bootloader stages and the 32-bit C++ loader |
| [boot/stage1/](../boot/stage1/) | MBR loader and real-mode helpers |
| [boot/stage2/](../boot/stage2/) | FAT32 loader, GDT, and protected-mode switch |
| [boot/kernelCpp/](../boot/kernelCpp/) | Self-contained C++ loader, kernel, CPU, drivers, libc, and entry assembly |
| [boot/kernelCpp/cpu/](../boot/kernelCpp/cpu/) | GDT/IDT, interrupt stubs and dispatch, and port I/O |
| [boot/kernelCpp/drivers/](../boot/kernelCpp/drivers/) | VGA screen, PS/2 keyboard, serial port, and ATA/IDE disk support |
| [boot/kernelCpp/libc/](../boot/kernelCpp/libc/) | Freestanding memory, string, formatting, and C++ runtime helpers |
| [programs/](../programs/) | User-mode desktop, shell, examples, process tests, `top` monitor, and SDK; see [program guides](programs/index.md) |

Files such as `boot/stage1/bootsect.asm`, `boot/stage1/bootsect_hello.asm`, `boot/kernelCpp/cpu/interrupt.asm`, `boot/kernelCpp/kernelold.c`, and `boot/kernelCpp/drivers/hdd.c` are legacy or unused by the current Makefile build.

## Documentation viewer

From the repository root, start the [Python service](viewer/docs_service.py) with `py ".\#documentation\viewer\docs_service.py" --port 8766` on Windows or `python3 ./#documentation/viewer/docs_service.py --port 8766` in WSL. Open `http://127.0.0.1:8766/`. The viewer runs only over HTTP; no HTML generation or internet connection is needed.

Open folders in the library, or press `/` or `Ctrl+K` to search by title, path or content. Search results jump to the first matching section. Use **On this page** for section links, and the browser's Back and Forward buttons to retrace your steps. Mermaid diagrams support zoom, reset and enlargement.

Add Markdown files anywhere under the documentation folder, outside the viewer and hidden directories. Nested folders appear automatically. The viewer checks for edits every two seconds while visible; **Refresh** checks immediately. The service's `SECTIONS` map sets the reading order and short titles for the main guides.
