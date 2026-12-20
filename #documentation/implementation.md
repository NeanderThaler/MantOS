# Implemented features and limitations

## Implemented features

| Feature | Implementation | Notes |
| --- | --- | --- |
| Protected mode | GDT, `CR0.PE`, far jump, 32-bit segments | No paging or user-mode transition |
| GDT | Five entries: null, kernel code/data, user code/data | Kernel descriptors are used in the current kernel |
| IDT | 256 entries with exception stubs 0–31 and IRQ stubs 32–47 | PIC remapped to `0x20`/`0x28` |
| Interrupt dispatch | Register save/restore, C++ handler table, PIC EOI | Drivers register callbacks |
| ATA/IDE PIO | 28/48-bit LBA reads, multi-sector reads, and whole-sector writes | Hardware validation pending |
| VGA text output | 80×25 buffer at `0xB8000` | Light-green on black, cursor control, scrolling |
| Keyboard | PS/2 port `0x60`, IRQ1, scancode set 1 | Selectable English/German QWERTZ layouts and Shift handling |
| Serial | COM1 at `0x3F8` | 38400 baud, 8N1; byte/word/dword output helpers |
| Timer | PIT IRQ0 | Approximately 10 kHz tick; busy-wait `sleep()` |
| Memory map | BIOS E820 collection | Displayed by `meminfo` |
| Allocation | Bump allocator starting counter at `0x200000` | 4 KiB granularity; no free list |
| Shell | Keyboard-driven command line | `cls`, `meminfo`, process and desktop commands |
| Graphics | QEMU DISPI framebuffer and separate user-mode desktop | 1920×1080 batched drawing, presentation, and mouse input |
| C++ support | `new`/`delete`, pure-virtual stub | Allocation uses the bump allocator |
| Formatting | Minimal `snprintf`/`vsnprintf` | `%d`, `%u`, `%x`, `%X`, `%c`, `%s`, simple zero padding |
| Rust-subset compiler | `mrustc` user process and x86-64 ELF64 generator | Default or explicit input/output paths; not full `rustc` |

## Kernel shell

The shell prompt is `K>`. It accepts printable characters, backspace, and Enter. Commands are case-sensitive.

| Command | Behavior |
| --- | --- |
| `cls` | Clears the VGA text buffer and resets the cursor |
| `meminfo` | Prints the E820 entries captured during boot |
| Anything else | Prints `Unknown Command: <command>` |

The shell has a 64-byte command buffer. It supports `spawn <path>` for background processes, `waitall` for blocking until all current processes exit and reaping them, `run <path>` for a waited process, `msh` as a compatibility launcher, `desktop` to start `/bin/desktop` without blocking the shell and reject duplicate instances, `ps` for PID/state reporting, and the existing module commands. Eight user-process slots are available; a ninth spawn while all are occupied returns an error.

## MantOS Shell

The 64-bit user-mode `msh` program supports filesystem navigation through `ls [path]`, `cat <path>`, `cd [path]`, and `pwd`, in addition to `help`, `exit`, and `layout`. Paths may be absolute or relative and `.` and `..` components are normalized by the shell. FAT32 long filenames are decoded with exact-case matching; entries without a valid long name use ASCII case-insensitive short-name matching. The disk image includes `/hello.txt` as a small file for testing `cat`.

`msh` executes programs through `SYS_RUN` and `SYS_WAIT`. Its default `PATH` is `/bin`; bare names are searched in colon-separated directories, while names containing `/` are resolved directly. `path` or `PATH` displays the search path, and `path <dirs>` or `PATH=<dirs>` changes it. Commands run in the foreground and wait for the child process to exit. `spawn <executable>` starts a background process and prints its PID; `wait <pid>` waits for that process and prints its exit status. The `/bin/top` monitor provides `refresh`, `kill <pid>`, and `quit` commands for process, memory, and CPU statistics.

The `edit [file]` and `nano [file]` commands open a full-screen UTF-8 console editor with a 64 KiB buffer. It supports cursor movement, Home/End, Page Up/Page Down, Backspace, Delete, Enter, and Tab. Existing LF and CRLF newline styles are preserved independently when saving. **Ctrl+O** saves (promoting an untitled buffer to a named file when needed), and **Ctrl+X** exits, with a second **Ctrl+X** confirming unsaved changes. Existing files can be overwritten; new files use 8.3 names in existing directories.

The `layout` command reloads `/keyboard.conf` and reports the active English or German QWERTZ layout. German is the built-in default; the file accepts `layout=de` or `layout=en`.

Both the kernel shell and `msh` keep the VGA hardware cursor synchronized with typed text. Backspace erases the previous character and repositions the cursor, including when a command wraps to another screen row.

## Diagnostics and debugging

At the start of `kernel_main()`, the kernel writes the word `0xDDD0` to the serial port. In the QEMU command used by `runMant`, COM1 is redirected to `serial.log`; the little-endian bytes are `d0 dd`.

The `runDebug` target builds `kernel.elf`, starts QEMU paused with a GDB server on `localhost:1234`, loads its symbols, and attaches GDB. The normal `runMant` target does not start a debugger.

## Known limitations

- **Storage:** ATA/IDE PIO reads and whole-sector writes are implemented, but still need QEMU and physical-hardware validation.
- **Filesystem:** FAT32 file writes support existing files and new 8.3 files in existing directories; shell file APIs use fixed buffers. Long names are limited to 20 LFN entries and 255 UTF-8 bytes, with exact short-name fallback when LFN validation fails. Disk writes still need QEMU and physical-hardware validation.
- **Memory:** `free()` is a no-op. The allocator ignores the E820 map and does not reclaim memory.
- **CPU state:** A20 is not explicitly enabled and paging is not used.
- **Compiler:** `mrustc` supports only `fn main()` and `print("...");` statements with basic string escapes. Full Rust, the standard library, and self-compiling the kernel remain future work.
- **Execution model:** the `process-manager` worktree has reusable kernel-thread slots and eight user processes with private image/stack mappings. `spawn`, `waitall`, `run`, `msh`, `ps`, and user-initiated `SYS_RUN`/`SYS_WAIT` are available. QEMU tests cover timer preemption, parent/child status propagation, invalid pointers, repeated lifecycle cleanup, and independent graphical shell windows. The desktop routes focused keyboard input through terminal queues; comprehensive console/driver locking and E820-aware allocation remain unimplemented.
- **Bootloader portability:** stage 1 uses CHS reads, limited partition-LBA bits, and a fixed 24-sector load. Stage 2's FAT32 cluster handling is experimental.
- **Input/output:** keyboard handling supports English and German QWERTZ through `/keyboard.conf`, but not every modifier or international key; serial output is primarily diagnostic rather than a complete console.
- **Legacy code:** several old source files are present but excluded from the current Makefile build, including `kernel/kernelold.c`, `drivers/hdd.c`, `cpu/interrupt.asm`, and the old `bootsect` variants.

## Current build artifacts

| Artifact | Purpose |
| --- | --- |
| `boot_stage1.bin` | Stage 1 bytes written to image sector 0 |
| `boot_stage2.sys` | Stage 2 copied as `BOOT2.SYS` |
| `kernel.bin` | Flat kernel binary linked at `0xB200` |
| `kernel.sys` | Protected-mode stub followed by `kernel.bin`; copied as `KERNEL.SYS` |
| `kernel.elf` | Symbolic kernel image for debugging |
| `mantoshdd.img` | Raw disk image containing the MBR and FAT32 partition |
