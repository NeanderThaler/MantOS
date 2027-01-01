# Standard library on MantOS

An ordinary Rust program can use `std` on the PC and ARMv6. This is a small platform adapter, not a Linux compatibility layer. Existing programs keep their behavior; the kernel also provides the shared pipe and start calls used by the adapter.

## Build

From WSL, with `nightly-2026-12-01` and its `rust-src` component installed:

```sh
bash tools/std/build.sh
```

The script copies the Rust sources to a locked workspace, applies `tools/std/mantos.patch` followed by `apply_threads.py` and `apply_unwind.py`, and builds `stdhello`, `stdhello-panic`, and `stdtest` for both JSON targets. It does not edit rustup or the normal Makefile build. Binaries and the source snapshot stay in `$HOME/.cache/mantos-qa/std`.

The PC uses the unwinder vendored with Rust. ARMv6 needs a cross-compiler for LLVM libunwind (set `MANTOS_UNWIND_TOOLCHAIN` to its extracted root). The crate build reuses the cached ARM archive.

Cargo includes absolute package paths in crate metadata. The scripts therefore use the fixed workspace `/tmp/mantos-std-build` by default, serialize builds with `flock`, and copy the finished artifacts to `MANTOS_STD_CACHE`. Set `MANTOS_STD_WORK` and `MANTOS_STD_LOCK` to override those paths. Cache, workspace, and lock paths must be absolute; the cache and workspace must be different directories outside the repository. For a reproducibility comparison, use two cache directories but the **same** workspace: the pinned Cargo embeds the workspace path in crate disambiguators even with path remapping.

To check reproducibility, build twice with different cache directories and compare the `bin` and `crates-bin` trees. On 2026-12-28, all 16 PC and ARMv6 `stdhello`/`stdtest`/panic and crate-example binaries were byte-identical between two such builds with `nightly-2026-12-01`.

### Building an unchanged application

MantOS stores `OsStr` and `OsString` as bytes. It exposes Rust's existing `std::os::unix::ffi::{OsStrExt, OsStringExt}` for libraries such as `clap` 2.34.0 that use this path on non-Windows targets. This does **not** enable `cfg(unix)`, Unix file descriptors, or POSIX APIs. In-memory strings preserve non-UTF-8 and embedded NUL bytes; MantOS filesystem paths still reject them.

After rebuilding `std`, run the following in WSL on the Linux filesystem. Set `manifest` to the absolute `Cargo.toml` path of a local application with a lockfile, or use the published `rustfilt` package as shown. The commands assume the cache path contains no spaces.

```bash
cargo info rustfilt@0.2.2
manifest=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/rustfilt-0.2.2/Cargo.toml' -print -quit)
cache=${MANTOS_STD_CACHE:-$HOME/.cache/mantos-qa/std}
for target in x86_64-unknown-mantos armv6-unknown-mantos; do
    if [[ $target == x86_64-* ]]; then
        flags="-Clink-arg=-T$cache/linker_large.ld -Clink-arg=--eh-frame-hdr -Clink-arg=--no-pie"
    else
        flags="-Lnative=$cache/unwind/$target -Ctarget-cpu=arm1176jzf-s -Crelocation-model=static -Clink-arg=-T$cache/linker_arm_large.ld"
    fi
    __CARGO_TESTS_ONLY_SRC_ROOT="$cache/library" RUSTFLAGS="-Clink-arg=-zmax-page-size=4096 $flags" \
        cargo +nightly-2026-12-01 build --release --locked --bins \
        -Zjson-target-spec -Zbuild-std=std,panic_unwind \
        -Zbuild-std-features=compiler-builtins-mem,panic-unwind \
        --target "$cache/$target.json" --target-dir "$cache/apps" --manifest-path "$manifest" || break
done
```

Copy `$cache/apps/<target>/release/rustfilt` to `/bin/rustfilt` on a disposable PC image, or to the emulated Pi's USB stick and then into `/tmp/rustfilt`. Put a text file `sym.txt` containing `_ZN3foo3barE` beside it. Run `/bin/rustfilt -i /bin/sym.txt` or `/tmp/rustfilt -i /tmp/sym.txt`; expect `foo::bar`.

The following unchanged crates.io releases passed separate manual trials on Linux, MantOS PC QEMU and MantOS ARMv6 QEMU. They are not the five local examples below or physical-board results.

| Release | Checked behavior |
| --- | --- |
| `rustfilt` 0.2.2 | Demangle a Rust symbol from a file using `-i`. |
| `jsonxf` 1.1.1 | Minify JSON with `-m -i input.json`. |
| `gorgo` 0.1.0 | Serve `index.gmi` from a worker pool over TCP. The Spartan response matched Linux byte for byte. |

### Refresh the upstream patch

`python3 tools/std/refresh_patch.py --check` verifies that the checked-in patch produces the same source tree as a fresh regeneration from the pinned `rust-src`. Its isolated tests are in `tools/std/test_refresh_patch.py`.

For an upstream upgrade, apply the old patch to a copy of the new sources outside the repository, resolve conflicts manually, and copy the two support files (`programs/sdk/src/heap.rs` and `abi/src/net/dns.rs`) into their build locations. Then run `python3 tools/std/refresh_patch.py --source NEW_LIBRARY --patched-source PATCHED_LIBRARY --output tools/std/mantos.patch`. The script refuses a failed patch application instead of silently publishing a partial refresh. See `tools/std/README.md` for the complete commands and the subsequent build checks.

Run `python3 tools/std/check.py` for the PC checks. `check_arm.py` runs the ARMv6 checks through the emulated Pi, telnet, and a disposable USB stick. Emulator results are not physical-board tests.

These scripts are the repeatable compatibility suite. They cover arguments, standard input/output, environment, files and folders, processes and pipes, time, TCP, UDP, threads, TLS, stack growth, panic unwinding, and the five examples below using unmodified crates.io dependencies. Both checkers also run [selected upstream tests](#selected-upstream-tests). The `scoped_io` example uses `crossbeam-utils` to run a scoped worker that reads JSON from a file, parses it with `serde_json`, and checks a UDP receive timeout. With an `IPv4:port` argument after the file name, it also collects numbers in a `Vec`, counts them with a `HashMap`, and exchanges `ping` and `pong` over connected UDP. The live check uses the same Rust source on all three platforms and needs no public network.

Run `python3 tools/std/check_linux.py` on Linux. For the PC and ARMv6 checks, pass `--crate-dir` pointing to the corresponding `crates-bin/<target>` directory after the build below. The PC uses the QEMU host alias and the Pi uses its emulated neighbor. The worker must print `live I/O ok` before the main thread reports `scoped I/O ok 3`. Omitting the peer when running the example manually keeps the original timeout-only mode.

The crate examples have their own lockfile. After building `std`, compile them for both targets with:

```sh
bash tools/std/crates/build.sh
```

The 2026-12-28 results and sizes below are for the integrated thread, unwinding and timeout adapter in a fixed non-default workspace. The PC emulated check passed all runtime checks, including the new timeout test. The ARMv6 emulated check passed `stdhello`, file/environment/process/timeout/panic checks and all five crate examples. These are emulator results, not physical-board tests.

| Example | PC: build and emulated runtime | ARMv6: build and emulated runtime | PC bytes | ARMv6 bytes |
| --- | --- | --- | ---: | ---: |
| `lexopt_memchr` (`lexopt`/`memchr`) | Passed | Passed | 127,568 | 142,792 |
| `serde_json_example` (`serde_json`, including file input) | Passed | Passed | 159,976 | 174,640 |
| `scoped_io` (`crossbeam-utils`, JSON file and UDP timeout) | Passed | Passed | 214,224 | 234,556 |
| `regex_example` (`regex`) | Passed | Passed | 1,728,992 | 1,656,980 |
| `pico_args_example` (`pico-args`) | Passed | Passed | 106,912 | 121,304 |

In the same build, `stdhello` was 257,560 bytes on PC and 177,992 bytes on ARMv6.

## What works

- Allocation uses the SDK heap. Arguments retain raw bytes up to the kernel limit.
- Output, terminal or piped stdin, environment snapshots, and the current directory work.
- `Instant`, `SystemTime`, sleeping, and yielding work. Sleeping waits for an event instead of burning the processor. An unknown UTC date reads as the Unix epoch.
- Files support open/create, read/write/seek/set-length, metadata, append, rename, remove, and directory create/remove. Handles close in `Drop`. A file is made absolute when opened. If it is renamed while open, later metadata and set-length operations lose it. `read_dir` returns names, types, sizes, and times; recursive create and remove work.
- File modification time is available when the kernel supplies it. An unknown time returns `Unsupported`.
- TCP connect, read, write, listen, accept, and UDP bind/send/receive work with event waits and timeouts. A zero read/write timeout is rejected with `InvalidInput`, as in Rust. Numeric IPv4 and IPv6 addresses (zero scope and flow info) work; the DNS resolver is included and needs a configured server. Accepted IPv4 connections have no peer address, and a connected streamâ€™s local port is unavailable. Peek, half-shutdown, and unconnected IPv4 UDP sender information also return `Unsupported`.
- `Command` supports arguments, environment changes, `env_clear`, a child working directory, inherited streams, spawn, status, wait, kill, `try_wait`, and `process::id`. Real pipes work for stdin, stdout, and stderr, including environment and directory changes together. `output()` and `wait_with_output()` drain both streams without temporary files or deadlock. Null streams and file redirection work. Exit statuses distinguish normal exit, kill, fault, and Ctrl+C. `std::io::pipe()` works; cloning a pipe end returns `Unsupported` because there is no dup call.
- Panics write to the error stream. With unwinding, a panic escaping `main` exits with status 101. Output failure is `BrokenPipe`. Unwinding runs destructors, supports `catch_unwind`, and returns panic payloads through `JoinHandle::join`; an uncaught panic in a detached thread does not terminate the process.
- The focused `catch-unwind-test`, `thread-panic-join-test`, and `uncaught-thread-panic-test` checks passed in PC QEMU and emulated ARMv6 QEMU. These are emulator results, not physical-board tests. The checks require status 101 for `stdhello-panic` with unwinding. With crate examples enabled, calling `pico_args_example` without `--name` also tests `panic=abort`: a panic diagnostic and status 1 are required. A CPU fault does not count as a successful panic test.
- `std::thread` spawn/join and detached handles work with per-thread stacks, dynamically allocated page-backed TLS, TLS destructors, mutexes, condvars, once locks, rwlocks and futex waits. TLS metadata and values use direct map/unmap syscalls rather than the global allocator, so early key creation does not recursively enter TLS. A detached-handle reaper reclaims finished stacks; its queue applies backpressure instead of dropping mappings. Additional stacks use syscall 141: metadata and a closed guard page are mapped initially, the remaining pages are reserved and mapped on demand, and join/detached cleanup releases mapped and reserved pages.
- The focused `thread-test` checks eight threads with independent TLS values and destructors, mutex/atomic updates and detached handles. Its dynamic-TLS portion initializes 70 keys in four threads, checks independent main-thread values and verifies destructor counts. `stack-growth-test` checks demand growth and cleanup for joined and detached threads. `thread-stress-test` checks 200 threads, including concurrent first use of a new TLS key. `sync-test` covers a waiting `Condvar`, `Once` and `RwLock`; `thread-exit-test` checks normal process exit with detached threads still running. All five passed in PC QEMU and emulated ARMv6 QEMU on 2026-12-28. The dynamic-TLS version also passed the PC QEMU suite; its ARMv6 build passed, but the ARMv6 QEMU suite was not rerun. These are emulator results, not physical-board tests.
- Examples using unmodified `lexopt`/`memchr`, `serde_json`, `crossbeam-utils`, `regex`, and `pico-args` build for both targets and pass on the emulated PC and emulated Pi. By default the ARMv6 crate examples are not run; pass their directory to `check_arm.py` with `--crate-dir` to include all five in the emulated-Pi check.

On 2026-12-24, the PC and ARMv6 QEMU checks passed, including files, recursive folders, relative paths, processes and real pipes, TCP/UDP, and panics. On 2026-12-25, the optional ARMv6 run passed all four crate examples as well. These results do not include a physical-board test.

## Runtime errors and limits

These are adapter limits and common error mappings, not Linux `errno` values. Kernel and filesystem limits may be lower. See the [syscall reference](syscalls.md) for the underlying ABI.

| Area | Limits and behavior | Rust errors |
| --- | --- | --- |
| Files | Absolute UTF-8 file paths up to 510 bytes. Reads up to 64 KiB per call, writes in 64 KiB chunks. Directory reads collect entries in 4 KiB pages. `canonicalize` resolves dot segments and checks that the path exists; MantOS has no symlink resolution. | Invalid options or paths: `InvalidInput`; existing `create_new` or rename destination: `AlreadyExists`; missing path: `NotFound`; wrong object type: `IsADirectory` or `NotADirectory`. |
| Processes | Up to 128 arguments after the executable, each up to 65,535 UTF-8 bytes. Program path up to 511 bytes. Encoded environment up to 64 KiB including separators and terminators. | Invalid input or excess size: `InvalidInput`; missing executable: `NotFound`; other start failures: `Other`. |
| Pipes | Requests up to 64 KiB. After the writer closes, buffered bytes can still be read before EOF. Cloning pipe ends is unsupported. | `WouldBlock` for a nonblocking wait; `BrokenPipe` on write after the reader closes. |
| TCP | Up to 2,048 bytes per read or write. The shared stack has 12 sockets and four pending accepts per listener. | Connect failures include `ConnectionRefused`, `TimedOut` and `AddrNotAvailable`. |
| UDP | Up to 1,472 IPv4 or 1,452 IPv6 payload bytes per send. Four sockets, each with a four-datagram queue. | Oversized send: `InvalidInput`; IPv4 receive without a known peer via `recv_from`: `Unsupported`. |
| Both socket types | Automatic binding tries up to 32 ports in 49,152?65,535. Blocking operations wait for network events. | `AddrInUse` after exhausting automatic bind retries; zero timeout: `InvalidInput`; nonblocking wait: `WouldBlock`; expired timeout: `TimedOut`. |
| DNS | A first; one AAAA attempt on a no-address answer via the same IPv4 server. Labels of 1?63 ASCII bytes, up to 253 bytes excluding the trailing dot. Up to eight addresses, 512-byte packets, three attempts with 100/200/400 tick budgets. | Resolver errors reaching `ToSocketAddrs` map to `Unsupported`; they do not distinguish NXDOMAIN from timeout. |

## Selected upstream tests

`bash tools/std/build.sh` generates a module in the temporary `stdhello` build copy from the **unpatched** `rust-src` of `nightly-2026-12-01`. The two QEMU checkers run `stdtest upstream-test` automatically. Use a fresh `--run-dir` for each ARMv6 run to avoid a leftover socket. To repeat just this subset, run `/bin/stdtest upstream-test` on the prepared PC or `/tmp/stdtest upstream-test` on the prepared Pi. Each function must return normally. The checkers require all 12 `upstream ok NAME` lines in order and a final `upstream complete` line.

| Area | Original functions run on both targets |
| --- | --- |
| Threads | `test_named_thread`, `test_unnamed_thread`, `available_parallelism` |
| Synchronization | `test_barrier` (ten participants) |
| Files | `file_open_not_found`, `read_dir_not_found` |
| UDP | `test_timeout_zero_duration` |
| Time | `instant_monotonic`, `instant_elapsed`, `sleep_until` |
| Processes | `test_interior_nul_in_progname_is_error`, `test_process_output_fail_to_start` |

The [generator](../tools/std/upstream.py) copies the original function bodies verbatim, supplies imports and the upstream UDP helpers, and calls the functions sequentially instead of using `libtest`. Only reviewed, argument-free tests returning `()` are selected. This is not the whole upstream suite. Tests requiring a host shell, a working loopback service, or the Rust test harness are outside this subset. The first PC run exposed a missing-directory error: the adapter now uses file status after a failed first directory read to distinguish `NotFound` and `NotADirectory`.

When upgrading Rust, review the test attributes, helpers and source changes before updating the source hashes in the generator. A changed or missing source file stops the build rather than silently skipping a test. The physical Pi trial below did not run this subset.

## I/O compatibility checks

On both emulators, `files-test` checks that invalid read-only creation returns `InvalidInput` without changing file contents. `process-test` checks `BrokenPipe` when the reader closes and drains buffered bytes before EOF when the writer closes. `timeout-test` rejects a zero TCP connect timeout and distinguishes UDP `WouldBlock` from `TimedOut`. Invalid DNS labels and `localhost.` currently return `Unsupported` without an external DNS request; this is a MantOS limitation.

Both checkers run `dns-test` against an isolated responder. They require queries for `normal.test` and `cname.test` and check the returned IPv4 addresses and port. PC QEMU boots a disposable network snapshot for DNS before the regular DHCP test. For ARMv6, use `--build-image` or supply a serial-network image built with `--dns 192.168.178.27` (the emulated neighbor). No public DNS server is involved.

The ARMv6 guest exchanges UDP `ping`/`pong` on port 18081 and accepts an HTTP request on TCP port 18080. The peer verifies the response separately from the shell session. PC also checks outgoing HTTP. `hashmap-test` checks default map lookup and compares hashes of the same keys under independently initialized `RandomState` instances in two threads. This is a seeding smoke test, not a measurement of randomness quality.

## Thread compatibility checks

On PC and ARMv6 QEMU, `thread-test` checks two behaviors from the pinned Rust nightly (`library/std/src/thread/tests.rs::test_named_thread` and `library/std/tests/thread.rs::available_parallelism`). The worker and parent must see the requested name through `current()` and `JoinHandle::thread()` respectively, and both must obtain the same parallelism estimate. `thread-panic-join-test` also checks that a panicking worker runs its TLS destructor exactly once before `join()` returns. These are MantOS adaptations, not a run of the upstream test harness. The physical trial below predates these extra assertions.

## Physical Pi trial (2026-12-28)

On a Raspberry Pi 1 B+, all 13 focused checks passed in 1.68 seconds. They covered arguments, TLS and destructors, stack growth, 200 threads, synchronization, thread cleanup on exit, catching panics, joined and detached thread panics, timeout options, `pico-args` and both panic exit codes. Linux returned and the card checks passed. This was not a full filesystem, networking or crate suite.

For a [board run](raspberry-pi.md#how-to-do-a-run), use `board_check.py --std-dir DIR` instead of the generic checker. Put the ARMv6 `stdhello`, `stdtest`, `stdhello-panic` and `pico_args_example` binaries together in `DIR` outside `target/board`. They are uploaded to the running system's RAM, not the card.

## What is missing

File locking and duplication, pipe cloning, several socket options, unconnected UDP source addresses, and accepted-connection address reporting remain unsupported or incomplete. `available_parallelism` reports one. `env::current_exe` returns the absolute, normalized path used at launch; it does not depend on the current directory or PATH. Rust retains the name set by `Builder::name`, but the kernel does not expose it. Filesystem behavior depends on the mounted filesystem; `/tmp` is flat and cannot contain new directories. The optional `file-timing` test reports microseconds per file for creation, writing, and deletion. Creating, writing and deleting a small file takes 48, 30 and 13 ms on the emulated PC disk, and 35, 61 and 35 ms on the emulated USB stick. Use an image without a time limit for it (`--seconds 0`).
