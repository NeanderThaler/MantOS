# Shared MantOS library

`mantos-core` (`mantos_core`) is a dependency-free Rust 2021 `no_std` library for `x86_64` and `armv6-none-eabi`. Hardware drivers stay in each target. The library does not heap-allocate or start threads. See [src](src) and [the ARM guide](../arm/rust/README.md).

## Modules

| Module | One-line purpose |
| --- | --- |
| [audio.rs](src/audio.rs) | Process-owned PCM streams, bounded playback buffers, syscall 136; no device answers yet |
| [audio_abi.rs](src/audio_abi.rs) | Versioned audio records, PCM conversion, mixing, and lifecycle rules shared by the kernels and the SDK |
| [block.rs](src/block.rs) | Checked 512-byte block-device operations |
| [blocks.rs](src/blocks.rs) | Physical block allocation and coalescing |
| [boot.rs](src/boot.rs) | Validated boot memory windows and initialization stages |
| [console.rs](src/console.rs) | The text console of programs: their terminal, or the screen and keyboard |
| [elf.rs](src/elf.rs) | Checking and reading 32-bit and 64-bit ELF programs |
| [exfat.rs](src/exfat.rs) | Read-only exFAT |
| [extra_memory.rs](src/extra_memory.rs) | Page-table trait, extra memory, stack growth and their count |
| [fat16.rs](src/fat16.rs) | Read-only FAT16 |
| [fat32.rs](src/fat32.rs) | FAT32 over blocks: reading, writing, folders, renaming and deleting |
| [file_calls.rs](src/file_calls.rs) | File system system calls |
| [files.rs](src/files.rs) | File-system traits, read-only files in memory |
| [filesystem.rs](src/filesystem.rs) | Writable file-system contract and file log writer |
| [font.rs](src/font.rs) | The 8×16 and 16×32 bitmap fonts |
| [graphics.rs](src/graphics.rs) | Canvases, rectangles, characters, images and dirty regions |
| [hdmi_config.rs](src/hdmi_config.rs) | Validation of the framebuffer that the Pi firmware describes |
| [hdmi_text.rs](src/hdmi_text.rs) | Text cells of the HDMI kernel console |
| [hid.rs](src/hid.rs) | USB HID descriptors, keyboards and mouse reports |
| [input.rs](src/input.rs) | Keyboard and mouse queues, AltGr and the bytes of a mouse event |
| [io.rs](src/io.rs) | Standard streams of processes: pipes and redirected files |
| [kernel_sets.rs](src/kernel_sets.rs) | Kernel-set manifests: verification and choice of current or fallback |
| [kernel_state.rs](src/kernel_state.rs) | The record of the kernel slots and its changes that survive a power loss |
| [keyboard_layout.rs](src/keyboard_layout.rs) | English and German set-1 scancode translation |
| [lfn.rs](src/lfn.rs) | FAT directory entries and long file names |
| [loader.rs](src/loader.rs) | Loading a program into a new address space |
| [log.rs](src/log.rs) | Bounded MLGR diagnostic records and streams |
| [log_file.rs](src/log_file.rs) | A text log in the sectors of one prepared file, and nothing else |
| [memory_files.rs](src/memory_files.rs) | Writable files in memory, such as `/tmp` |
| [message_abi.rs](src/message_abi.rs) | Fixed-width message records shared by the kernels and the SDK |
| [messages.rs](src/messages.rs) | Named services and shared pages |
| [modules.rs](src/modules.rs) | Supervised programs that offer named services |
| [mounted.rs](src/mounted.rs) | Another file system in a folder such as `/sd` |
| [net](src/net) | The network of a machine: stack, protocols, system calls and WPA2 |
| [pages.rs](src/pages.rs) | Physical memory regions described by firmware |
| [partition.rs](src/partition.rs) | MBR and FAT32 partition geometry |
| [process.rs](src/process.rs) | Process records and lifecycle rules |
| [program_memory.rs](src/program_memory.rs) | The memory of programs: calls, guard, shared and argument pages |
| [random.rs](src/random.rs) | Random numbers for programs |
| [read_only.rs](src/read_only.rs) | A file system of which nothing can be changed |
| [runtime.rs](src/runtime.rs) | Process operations through the target interface |
| [sched.rs](src/sched.rs) | Thread scheduling, sleeping, waking and events |
| [screen.rs](src/screen.rs) | Which program has the screen, and the graphics calls |
| [settings.rs](src/settings.rs) | The settings in `/MantOS/conf` that the kernel uses |
| [sha256.rs](src/sha256.rs) | SHA-256, HMAC and PBKDF2 |
| [switching.rs](src/switching.rs) | Starting, switching and ending threads on a machine |
| [syscall.rs](src/syscall.rs) | System-call numbers and shared dispatch |
| [table.rs](src/table.rs) | Growing tables whose entries never move |
| [terminal.rs](src/terminal.rs) | Terminal ownership, input and output queues |
| [terminal_calls.rs](src/terminal_calls.rs) | Terminal system calls and shell lifecycle |
| [text_log.rs](src/text_log.rs) | The last 16 KiB of readable kernel text |
| [thread.rs](src/thread.rs) | Additional threads of a program and futex waiting |
| [time.rs](src/time.rs) | Clock and UTC calendar rules |
| [usb.rs](src/usb.rs) | What the USB controllers share: errors and control requests |
| [usb_storage.rs](src/usb_storage.rs) | USB mass storage, bulk-only transport |
| [usb_volume.rs](src/usb_volume.rs) | A USB stick with exactly one FAT32 partition |
| [volume.rs](src/volume.rs) | A memory card's FAT32, FAT16 or exFAT behind MBR, GPT or no table, read-only |
| [wifi.rs](src/wifi.rs) | Fixed-width records between wireless programs and the Wi-Fi driver |
| [yaml.rs](src/yaml.rs) | The small part of YAML that the settings files use |

The [network modules](src/net) are checksums, diagnostics, DHCP, DNS, frames, IPv4, SNTP, system calls, the stack, UDP and the WPA2 handshake.

The library uses errors as values. Target implementations must still handle hardware safety, DMA, cache visibility, buffer capacity and real device behavior.

## How both kernels connect

[runtime::Target](src/runtime.rs) is the main target interface. It provides memory, files, terminals and access to the network stack, and includes [switching::Threads](src/switching.rs) for interrupts and threads. The shared process and system-call code calls it with interrupts disabled. The target performs the returned switch, wait, wake-up or memory operation. Its memory part is a trait of its own, [program_memory::ProgramMemory](src/program_memory.rs), and [loader::ProgramLoader](src/loader.rs) holds what a target does its own way when it loads a program.

- The PC implements `Target` for `Pc` in [kernel/x64/src/process/mod.rs](../x64/src/process/mod.rs). The ARM kernel, on the Pi and the tablet, implements it for `Pi` in [kernel/arm/rust/src/process.rs](../arm/rust/src/process.rs).
- [sched::Scheduler](src/sched.rs) decides threads; [switching::Machine](src/switching.rs) is what each target adds to save registers and switch.
- [process::ProcessTable](src/process.rs) keeps records; [loader](src/loader.rs) and [program_memory](src/program_memory.rs) manage their memory through the page tables of each target.
- [net::stack::Stack](src/net/stack.rs) owns ARP, ping, TCP and UDP. Target drivers supply frames and time.
- [audio](src/audio.rs) owns process-scoped PCM streams and bounded queues. Hardware playback remains the responsibility of target-specific drivers; without a target backend, audio operations return `DeviceUnavailable`.
- [graphics](src/graphics.rs) draws in memory; each target presents its own display.
- [files](src/files.rs) defines the file systems of programs; the ARM kernel has the files of its image in memory.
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
cargo test --manifest-path kernel/x64/Cargo.toml --locked
bash tools/run_tests.sh unit
```

The second command runs all host tests, also those of the ARM kernel. It tests the ARM kernel in a copy without the firmware programs, which do not build for the host.

The Pi system and self-test images also have QEMU checks. See [Raspberry Pi results](../../%23documentation/raspberry-pi.md#results-on-the-board) for what has and has not run on the board.
