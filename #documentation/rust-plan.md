# Rust on MantOS

**Goal:** write a Rust program on MantOS, compile it there with `rustc` and run it. The way there has three steps, and each one is useful by itself.

| Step | What it brings | State |
| --- | --- | --- |
| `core` | Programs without an operating system: fixed buffers, no lists that grow | Works; all programs use it |
| `alloc` | `Vec`, `String`, `Box`, `format!`, and many crates | Works behind the SDK `alloc` feature on the PC and Pi |
| `std` | Files, threads, network and programs, as on Linux; most crates | [Milestone 4](https://github.com/NeanderThaler/MantOS/issues/49) |
| `rustc` and `cargo` | Compiling inside MantOS, on the PC | [Milestone 5](https://github.com/NeanderThaler/MantOS/issues/53) |

## Why this order

`rustc` is itself a very large `std` program. It needs threads, thousands of files, long names, several hundred megabytes of memory and a linker. Everything it needs is also needed by ordinary programs, so `std` comes first.

## What programs lack today

| Today | Needed |
| --- | --- |
| Program of 1 MiB in memory, 256 KiB on disk; stack of 1 MiB | Tens or hundreds of megabytes |
| Four arguments, no environment variables | Any number, up to a total size |
| Files are read and written as a whole, by name | Open files, positions, folders, long names |
| One thread for each program | Threads with own memory, and waiting for each other |
| A clock with steps of 10 ms, no date, no random numbers | Precise time, date, good random numbers |
| Memory in pages from the kernel | Small allocations use the SDK heap; large allocations map pages directly |

## The standard library

`std` has a layer for each operating system. MantOS gets its own, as a small set of changes beside a fixed version of the Rust sources, and one target for each machine. Programs are first compiled on the PC under Linux. The work can grow step by step: output and memory first, then files, time, threads, network and programs.

## The compiler

Two questions are open. A [trial under Linux](https://github.com/NeanderThaler/MantOS/issues/50) answers them before anything is ported:

- **Code generator.** The usual one, LLVM, is a very large C++ program. Cranelift is written in Rust and is the better candidate. It supports x86-64, but not the 32-bit ARM processor of the Raspberry Pi 1.
- **Linker.** One written in Rust, LLVM's `lld`, or an own small one for exactly the program format of MantOS.

**The Raspberry Pi 1 runs `std` programs, but no compiler:** it has about 440 MB of memory and one slow processor. Its programs are compiled on a PC.

## Other compilers

The small [mrustc](programs/mrustc.md) stays as an example. A C compiler is only needed for the boot code and for foreign C programs, and has no plan yet.
