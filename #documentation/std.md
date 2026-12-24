# Standard library on MantOS

An ordinary Rust program can use `std` on the PC and ARMv6. This is a small platform adapter, not a Linux compatibility layer. The kernel and existing programs are unchanged.

## Build

From WSL, with `nightly-2026-12-01` and its `rust-src` component installed:

```sh
bash tools/std/build.sh
```

The script copies the Rust sources to `$HOME/.cache/mantos-qa/std`, applies `tools/std/mantos.patch`, and builds `stdhello`, `stdhello-panic`, and `stdtest` for both JSON targets. It does not edit rustup or the normal Makefile build. Binaries and Cargo outputs stay in the cache.

Run `python3 tools/std/check.py` for the PC checks. `check_arm.py` runs the ARMv6 checks through the emulated Pi, telnet, and a disposable USB stick. Emulator results are not physical-board tests.

The current `stdhello` release is 97,176 bytes on PC and 95,348 bytes on ARMv6; `stdtest` is 297,136 and 292,928 bytes.

## What works

- Allocation uses the SDK heap. Arguments retain raw bytes up to the kernel limit.
- Output, terminal or piped stdin, environment snapshots, and the current directory work.
- `Instant`, `SystemTime`, sleeping, and yielding work. Sleeping waits for an event instead of burning the processor. An unknown UTC date reads as the Unix epoch.
- Files support open/create, read/write/seek/set-length, metadata, append, rename, remove, and directory create/remove. Handles close in `Drop`. A file is made absolute when opened. If it is renamed while open, later metadata and set-length operations lose it. `read_dir` returns names, types, sizes, and times; recursive create and remove work.
- File modification time is available when the kernel supplies it. An unknown time returns `Unsupported`.
- TCP connect, read, write, listen, accept, and UDP bind/send/receive work with event waits and timeouts. Numeric IPv4 addresses work; the DNS resolver is included and needs a configured server. Accepted connections have no peer address, and a connected stream’s local port is unavailable. Peek, half-shutdown, and UDP sender information also return `Unsupported`.
- `Command` supports arguments, environment changes, `env_clear`, a child working directory, inherited streams, spawn, status, wait, kill, `try_wait`, and `process::id`. File-backed piped stdout/stderr, `output()`, `wait_with_output()`, null streams, and file redirection work, including large output. Piped stdin and combining redirection with environment changes or a child working directory return `Unsupported`. Exit statuses distinguish normal exit, kill, fault, and Ctrl+C.
- Panics write to the error stream and exit with status 1. Output failure is `BrokenPipe`.

## What is missing

The kernel does not provide parent pipe reads and writes, so true anonymous pipes and piped child stdin are unavailable; captured output uses temporary files. File locking and duplication, user threads, and several socket options also remain unsupported. Filesystem behavior depends on the mounted filesystem; `/tmp` is flat and cannot contain new directories. The emulated ARM USB stick can time out during large batches of writes or deletes.
