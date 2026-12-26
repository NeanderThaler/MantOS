# Shared MantOS library

`mantos-core` (`mantos_core`) is a dependency-free Rust 2021 `no_std` library for `x86_64` and `armv6-none-eabi`. Hardware drivers stay in each target. The library does not heap-allocate or start threads. See [src](src) and [the ARM guide](../arm/rust/README.md).

## Modules

| Module | One-line purpose |
| --- | --- |
| [audio.rs](src/audio.rs) | Process-owned PCM streams, bounded playback buffers, and syscall 136 |
| [audio_abi.rs](src/audio_abi.rs) | Versioned audio records, PCM conversion, volume scaling, mixing, and lifecycle rules |
| [block.rs](src/block.rs) | Checked 512-byte block-device operations |
| [blocks.rs](src/blocks.rs) | Physical block allocation and coalescing |
| [boot.rs](src/boot.rs) | Validated boot memory windows and initialization stages |
| [console.rs](src/console.rs) | Target-independent text console calls |
| [elf.rs](src/elf.rs) | Parsing and loading 32-bit and 64-bit ELF programs |
| [exfat.rs](src/exfat.rs) | Read-only exFAT |
| [extra_memory.rs](src/extra_memory.rs) | Page-table trait, extra memory, stack growth and their count |
| [fat16.rs](src/fat16.rs) | Read-only FAT16 |
| [file_calls.rs](src/file_calls.rs) | File system system calls |
| [files.rs](src/files.rs) | Read-only file systems and RAM files |
| [fat32.rs](src/fat32.rs) | FAT32 mounting, reading and appending over blocks |
| [filesystem.rs](src/filesystem.rs) | Writable file-system contract and file log writer |
| [font.rs](src/font.rs) | The 8×16 bitmap font |
| [graphics.rs](src/graphics.rs) | Canvases, rectangles, characters, images and dirty regions |
| [hid.rs](src/hid.rs) | USB HID descriptors, keyboards and mouse reports |
| [input.rs](src/input.rs) | Keyboard and mouse queues, AltGr and the bytes of a mouse event |
| [keyboard_layout.rs](src/keyboard_layout.rs) | English and German set-1 scancode translation |
| [lfn.rs](src/lfn.rs) | FAT directory entries and long file names |
| [log.rs](src/log.rs) | Bounded MLGR diagnostic records and streams |
| [log_file.rs](src/log_file.rs) | A text log in the sectors of one prepared file, and nothing else |
| [mounted.rs](src/mounted.rs) | Another file system in a folder such as `/sd` |
| [net](src/net) | Checksums, frames, IPv4, UDP, DHCP, sockets and diagnostics |
| [pages.rs](src/pages.rs) | Physical memory regions described by firmware |
| [partition.rs](src/partition.rs) | MBR and FAT32 partition geometry |
| [process.rs](src/process.rs) | Process records and lifecycle rules |
| [program_memory.rs](src/program_memory.rs) | Memory calls, guard and shared pages of a running program |
| [runtime.rs](src/runtime.rs) | Process operations through the target interface |
| [sched.rs](src/sched.rs) | Thread scheduling, sleeping, waking and events |
| [screen.rs](src/screen.rs) | Which program has the screen, and the graphics calls |
| [switching.rs](src/switching.rs) | Starting, switching and ending threads on a machine |
| [syscall.rs](src/syscall.rs) | System-call numbers and shared dispatch |
| [table.rs](src/table.rs) | Growing tables whose entries never move |
| [terminal.rs](src/terminal.rs) | Terminal ownership, input and output queues |
| [terminal_calls.rs](src/terminal_calls.rs) | Terminal system calls and shell lifecycle |
| [volume.rs](src/volume.rs) | A memory card's FAT32, FAT16 or exFAT behind MBR, GPT or no table, read-only |

The [network modules](src/net) are checksums, diagnostics, DHCP, frames, IPv4, system calls, the stack and UDP.

The library uses errors as values. Target implementations must still handle hardware safety, DMA, cache visibility, buffer capacity and real device behavior.

## How both kernels connect

[runtime::Target](src/runtime.rs) is the main target interface. It provides memory, files, terminals and access to the network stack, and includes [switching::Threads](src/switching.rs) for interrupts and threads. The shared process and system-call code calls it with interrupts disabled. The target performs the returned switch, wait, wake-up or memory operation.

- The PC implements `Target` for `Pc` in [kernel/x64/src/process/mod.rs](../x64/src/process/mod.rs). The Pi implements it for `Pi` in [kernel/arm/rust/src/process.rs](../arm/rust/src/process.rs).
- [sched::Scheduler](src/sched.rs) decides threads; [switching::Machine](src/switching.rs) is what each target adds to save registers and switch.
- [process::ProcessTable](src/process.rs) keeps records; each target loads programs and manages memory.
- [net::stack::Stack](src/net/stack.rs) owns ARP, ping, TCP and UDP. Target drivers supply frames and time.
- [audio](src/audio.rs) owns process-scoped PCM streams and bounded queues. Hardware playback remains the responsibility of target-specific drivers; without a target backend, audio operations return `DeviceUnavailable`.
- [graphics](src/graphics.rs) draws in memory; each target presents its own display.
- [files](src/files.rs) defines read-only access; the Pi uses embedded RAM files.
- [block](src/block.rs), [partition](src/partition.rs) and [fat32](src/fat32.rs) let a target provide block storage.

`Clock`, `Diagnostic` and `Ethernet` in [lib.rs](src/lib.rs) define wrapping time, bounded output and nonblocking frame I/O. `MemoryRange` and `BootInfo` use inclusive 64-bit physical addresses and validate overlaps and overflow.

## Tests

From the repository root:

```sh
cargo test --manifest-path kernel/shared/Cargo.toml --locked
cargo +nightly-2026-12-01 check --manifest-path kernel/shared/Cargo.toml --locked \
  --target armv6-none-eabi -Zbuild-std=core
```

The ARM command checks only the core-only target. It does not test a Pi runtime. Target tests cover scheduler, memory and drivers:

```sh
cargo +nightly-2026-12-01 test --manifest-path kernel/arm/rust/Cargo.toml --locked
cargo test --manifest-path kernel/x64/Cargo.toml --locked
```

The Pi system and self-test images also have QEMU checks. See [Raspberry Pi results](../../%23documentation/raspberry-pi.md#results-on-the-board) for what has and has not run on the board.
