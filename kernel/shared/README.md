# mantos-core

`mantos-core` (`mantos_core`) is a dependency-free Rust 2021 `no_std` library for
`x86_64` and `armv6-none-eabi`. Platform entry code, timers, serial ports, and Ethernet
drivers remain in their targets. It does not allocate or start threads. The shared
network checksum and frame codecs are implemented in `mantos_core::net`.

## Contracts and units

- **`MemoryRange` / `BootInfo`**: physical addresses use bytes and inclusive `u64`
  endpoints, so `len()` is `end - start + 1`. `MemoryRange::from_start_len` safely
  converts firmware start/length input with checked arithmetic. Reversed or empty ranges,
  full-address-space ranges, and arithmetic overflow are rejected. `BootInfo` borrows
  usable and reserved slices with a non-static lifetime, allowing checked stack storage.
  It rejects an empty usable list, malformed ranges, overlaps, and total-length overflow.
  Accounted bytes are not necessarily contiguous or allocatable.
- **`Clock`**: one tick is one microsecond. The wrapping `u32` counter and bounded
  deadlines support wraparound; the clock must come from a monotonic source.
- **`Diagnostic`**: individual `write` calls must finish and make bounded progress.
  `write_all` stops on short-write completion, zero progress, invalid counts, or device
  errors. It does not allocate or impose formatting.
- **`Ethernet`**: each `receive` and `transmit_frame` call must return without waiting
  indefinitely or sleeping. Buffers remain caller-owned. `transmit` validates `frame_len`
  before passing a slice to `transmit_frame`. `receive` reports absence with `Ok(None)`;
  zero-length and over-capacity received frames are rejected. Frame lengths exclude FCS;
  drivers must not include it.
  `receive_until` checks deadline expiry before every device access and performs at most
  `max_polls` device accesses. It therefore terminates even with a frozen clock and returns
  `Timeout` when the deadline or poll budget is exhausted. A zero budget performs no device
  access.

- **`sched::Scheduler`, `process::ProcessTable`, `terminal::Terminals`**: these decide
  but never touch hardware. The target calls them with interrupts disabled and performs
  what they return: a switch, a wait, a wake-up or the freeing of memory. They use no
  64-bit atomics, which ARMv6 lacks, and must stay valid when all bytes are zero where
  noted, so that they need no space in the kernel image.
- **`runtime::Target`**: what a target provides for processes: threads, memory and
  blocking interrupts. The functions in `runtime` start, wait for, end and stop
  programs with it, in the order in which that is safe.
- **`syscall`**: the numbers of all system calls, and the calls about processes.
- **`graphics`**: draws rectangles, characters and images into a picture in memory, also
  for the drawing calls of programs. Bringing it to a display is up to the target.
- **`keyboard_layout`**: translates set-1 scancodes. Reading a keyboard is up to the
  target.
- **`hid`**: validates boot HID configuration descriptors (including composite
  configurations), diffs boot keyboard reports into PS/2 set-1 key events (including
  modifiers and extended keys), and decodes signed boot mouse reports. It does not perform
  USB transfers or access hardware. Print Screen, Pause, report descriptors, and wheel
  reports remain separate work.

All errors are values, not panics. Unsafe platform implementations remain responsible for
DMA/cache correctness, buffer capacity, and hardware behavior.

## Validation

From the repository root:

```sh
cargo test --manifest-path kernel/shared/Cargo.toml --locked
cargo +nightly-2026-12-01 check --manifest-path kernel/shared/Cargo.toml --locked \
  --target armv6-none-eabi -Zbuild-std=core
```

The ARM command checks the core-only target; it does not imply target runtime testing.

## Current integration slices

- **WP05:** `boot::checkpoint` validates a fixed startup window against usable and reserved ranges; platform initialization is not complete.
- **WP06:** `net::diagnostics` encodes MANT events, while `net::frame` and `net::checksum` provide shared codecs for E1000 and SMSC adapter work. This is not a shared socket runtime or physical-delivery proof.
- **WP07:** `files::RamFileSystem` is the portable read-only RAM reader; `fat32`, `block`, `partition`, and `filesystem` provide the shared block-backed FAT32 implementation. No mounted Pi filesystem is claimed.

The next gates are consumer wiring and identical offline fixtures. Native common initialization, physical Ethernet delivery, and a mounted Pi filesystem remain separate integration work. See the [immediate plan](../../%23documentation/immediate-next-steps.md) for WP00–WP07 status and the WP03 offline command.
