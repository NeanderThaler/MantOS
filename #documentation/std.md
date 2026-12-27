# Standard library on MantOS

An ordinary Rust program can use `std` on the PC and ARMv6. This is a small platform adapter, not a Linux compatibility layer. Existing programs keep their behavior; the kernel also provides the shared pipe and start calls used by the adapter.

## Build

From WSL, with `nightly-2026-12-01` and its `rust-src` component installed:

```sh
bash tools/std/build.sh
```

The script copies the Rust sources to `$HOME/.cache/mantos-qa/std`, applies `tools/std/mantos.patch` and then the separate `tools/std/apply_threads.py` support generator, and builds `stdhello`, `stdhello-panic`, and `stdtest` for both JSON targets. The target JSON files enable threading and use key-based TLS. The generator does not edit the shared `mantos.patch`. It does not edit rustup or the normal Makefile build. Binaries and Cargo outputs stay in the cache.

Run `python3 tools/std/check.py` for the PC checks. `check_arm.py` runs the ARMv6 checks through the emulated Pi, telnet, and a disposable USB stick. Emulator results are not physical-board tests.

The crate examples have their own lockfile. After building `std`, compile them for both targets with:

```sh
bash tools/std/crates/build.sh
```

The 2026-12-24 build results and sizes below are for the crate examples.

| Example | PC: build and emulated runtime | ARMv6: build and emulated runtime | PC bytes | ARMv6 bytes |
| --- | --- | --- | ---: | ---: |
| `lexopt_memchr` (`lexopt`/`memchr`) | Passed | Passed | 114,496 | 118,176 |
| `serde_json_example` (`serde_json`) | Passed | Passed | 119,216 | 118,676 |
| `regex_example` (`regex`) | Passed | Passed | 1,705,832 | 1,602,080 |
| `pico_args_example` (`pico-args`) | Passed | Passed | 93,832 | 88,448 |

The current `stdhello` binary is 96,592 bytes on PC and 95,276 bytes on ARMv6.

## What works

- Allocation uses the SDK heap. Arguments retain raw bytes up to the kernel limit.
- Output, terminal or piped stdin, environment snapshots, and the current directory work.
- `Instant`, `SystemTime`, sleeping, and yielding work. Sleeping waits for an event instead of burning the processor. An unknown UTC date reads as the Unix epoch.
- Files support open/create, read/write/seek/set-length, metadata, append, rename, remove, and directory create/remove. Handles close in `Drop`. A file is made absolute when opened. If it is renamed while open, later metadata and set-length operations lose it. `read_dir` returns names, types, sizes, and times; recursive create and remove work.
- File modification time is available when the kernel supplies it. An unknown time returns `Unsupported`.
- TCP connect, read, write, listen, accept, and UDP bind/send/receive work with event waits and timeouts. Numeric IPv4 addresses work; the DNS resolver is included and needs a configured server. Accepted connections have no peer address, and a connected stream’s local port is unavailable. Peek, half-shutdown, and UDP sender information also return `Unsupported`.
- `Command` supports arguments, environment changes, `env_clear`, a child working directory, inherited streams, spawn, status, wait, kill, `try_wait`, and `process::id`. Real pipes work for stdin, stdout, and stderr, including environment and directory changes together. `output()` and `wait_with_output()` drain both streams without temporary files or deadlock. Null streams and file redirection work. Exit statuses distinguish normal exit, kill, fault, and Ctrl+C. `std::io::pipe()` works; cloning a pipe end returns `Unsupported` because there is no dup call.
- Panics write to the error stream and exit with status 1. Output failure is `BrokenPipe`. Panics currently abort the process; unwinding and returning a panic payload through `JoinHandle::join` are not implemented.
- `std::thread` spawn/join and detached handles work with per-thread stacks, key-based TLS, TLS destructors, mutexes, condvars, once locks, rwlocks and futex waits. A detached-handle reaper reclaims finished stacks; its queue applies backpressure instead of dropping mappings. Additional stacks use syscall 141: metadata and a closed guard page are mapped initially, the remaining pages are reserved and mapped on demand, and join/detached cleanup releases mapped and reserved pages.
- The focused `thread-test` checks eight threads with independent TLS values and destructors, mutex/atomic updates and detached handles. `stack-growth-test` checks demand growth and cleanup for joined and detached threads. `thread-stress-test` checks 200 threads, including concurrent first use of a new TLS key. `sync-test` covers a waiting `Condvar`, `Once` and `RwLock`; `thread-exit-test` checks normal process exit with detached threads still running. All five passed in PC QEMU and emulated ARMv6 QEMU on 2026-12-27. These are emulator results, not physical-board tests.
- Unmodified `lexopt`/`memchr`, `serde_json`, `regex`, and `pico-args` examples build for both targets and pass on the emulated PC and emulated Pi. By default the ARMv6 crate examples are not run; pass their directory to `check_arm.py` with `--crate-dir` to include all four in the emulated-Pi check.

On 2026-12-24, the PC and ARMv6 QEMU checks passed, including files, recursive folders, relative paths, processes and real pipes, TCP/UDP, and panics. On 2026-12-25, the optional ARMv6 run passed all four crate examples as well. These results do not include a physical-board test.

## What is missing

File locking and duplication and several socket options remain unsupported. Real unwinding needs an EH-frame/unwind backend and is not enabled. `available_parallelism` currently reports one and thread names are accepted but not retained. Filesystem behavior depends on the mounted filesystem; `/tmp` is flat and cannot contain new directories. The optional `file-timing` test reports microseconds per file for creation, writing, and deletion. Creating, writing and deleting a small file takes 48, 30 and 13 ms on the emulated PC disk, and 35, 61 and 35 ms on the emulated USB stick. Use an image without a time limit for it (`--seconds 0`).
