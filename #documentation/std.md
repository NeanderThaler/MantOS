# Standard library on MantOS

An ordinary Rust program can use `std` on the PC and ARMv6. This is a small platform adapter, not a Linux compatibility layer. Existing programs keep their behavior; the kernel also provides the shared pipe and start calls used by the adapter.

## Build

From WSL, with `nightly-2026-12-01` and its `rust-src` component installed:

```sh
bash tools/std/build.sh
```

The script copies the Rust sources to `$HOME/.cache/mantos-qa/std`, applies `tools/std/mantos.patch`, and builds `stdhello`, `stdhello-panic`, and `stdtest` for both JSON targets. It does not edit rustup or the normal Makefile build. Binaries and Cargo outputs stay in the cache.

Run `python3 tools/std/check.py` for the PC checks. `check_arm.py` runs the ARMv6 checks through the emulated Pi, telnet, and a disposable USB stick. Emulator results are not physical-board tests.

The current `stdhello` binary is 96,776 bytes on PC and 94,568 bytes on ARMv6.

## What works

- Allocation uses the SDK heap. Arguments retain raw bytes up to the kernel limit.
- Output, terminal or piped stdin, environment snapshots, and the current directory work.
- `Instant`, `SystemTime`, sleeping, and yielding work. Sleeping waits for an event instead of burning the processor. An unknown UTC date reads as the Unix epoch.
- Files support open/create, read/write/seek/set-length, metadata, append, rename, remove, and directory create/remove. Handles close in `Drop`. A file is made absolute when opened. If it is renamed while open, later metadata and set-length operations lose it. `read_dir` returns names, types, sizes, and times; recursive create and remove work.
- File modification time is available when the kernel supplies it. An unknown time returns `Unsupported`.
- TCP connect, read, write, listen, accept, and UDP bind/send/receive work with event waits and timeouts. Numeric IPv4 addresses work; the DNS resolver is included and needs a configured server. Accepted connections have no peer address, and a connected stream’s local port is unavailable. Peek, half-shutdown, and UDP sender information also return `Unsupported`.
- `Command` supports arguments, environment changes, `env_clear`, a child working directory, inherited streams, spawn, status, wait, kill, `try_wait`, and `process::id`. Real pipes work for stdin, stdout, and stderr, including environment and directory changes together. `output()` and `wait_with_output()` drain both streams without temporary files or deadlock. Null streams and file redirection work. Exit statuses distinguish normal exit, kill, fault, and Ctrl+C. `std::io::pipe()` works; cloning a pipe end returns `Unsupported` because there is no dup call.
- Panics write to the error stream and exit with status 1. Output failure is `BrokenPipe`.

## What is missing

File locking and duplication, user threads, and several socket options remain unsupported. Filesystem behavior depends on the mounted filesystem; `/tmp` is flat and cannot contain new directories. The emulated ARM USB stick can time out during large batches of writes or deletes. The optional `file-timing` test reports microseconds per file for creation, writing, and deletion. On the emulated USB stick it currently stops with `other error` while writing file 48; this is a filesystem limitation, not a pipe failure.
