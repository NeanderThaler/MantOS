# MantOS user-program SDK

The SDK is a shared `no_std` Rust library by default, with an opt-in `std-https` feature for programs that use the std adapter. It is not installed as a separate executable. Every program in `programs/` uses its syscall wrappers, startup stub and linker script.

## Components

| File | Responsibility |
| --- | --- |
| [lib.rs](../../programs/sdk/src/lib.rs) | Safe wrappers for console, filesystem, process, anonymous-memory, graphics, terminal, and socket syscalls |
| [heap.rs](../../programs/sdk/src/heap.rs) | Opt-in `GlobalAlloc` implementation for small size classes and page mappings |
| [thread.rs](../../programs/sdk/src/thread.rs) | Thread spawn/join, TLS access, a futex mutex, and an event |
| [target.rs](../../programs/sdk/src/target.rs) | Per-architecture traps and word conversion for x86-64 and ARMv6 |
| [raw.rs](../../programs/sdk/src/raw.rs) | `unsafe` calls with caller-supplied addresses, for testing kernel pointer checks |
| [abi.rs](../../programs/sdk/src/abi.rs) | C-compatible process, graphics, and mouse structures, constructors, and layout tests |
| [audio.rs](../../programs/sdk/src/audio.rs) | Versioned PCM playback wrappers and shared audio ABI records |
| [dns.rs](../../programs/sdk/src/dns.rs) | Allocation-free DNS query construction, answer parsing, and UDP resolution |
| [http.rs](../../programs/sdk/src/http.rs) | Allocation-based, nonblocking plain HTTP/1.0 and HTTP/1.1 responses |
| [fetch.rs](../../programs/sdk/src/fetch.rs) | High-level SDK fetch API and the default 16 MiB response limit |
| [https.rs](../../programs/sdk/src/https.rs) | Opt-in std HTTP/HTTPS GET, redirects, DNS/IPv6 selection, and the MantOS random-backend macro |
| [https_tls.rs](../../programs/sdk/src/https_tls.rs) | rustls TLS 1.3 transport, embedded Mozilla roots, and certificate/time checks |
| [terminal_screen.rs](../../programs/sdk/src/terminal_screen.rs) | Shared terminal text model: wrapping, cursor, UTF-8, scrolling, editing, selection, and damage tracking |
| [entry.asm](../../programs/sdk/src/entry.asm) | Startup stub that calls `app_main()` and exits with its return value |
| [target_arm.rs](../../programs/sdk/src/target_arm.rs) | System calls and startup code for the Raspberry Pi |
| [linker.ld](../../programs/sdk/linker.ld), [linker_arm.ld](../../programs/sdk/linker_arm.ld) | Static image layout beginning at `0x400000`, for the PC and the Pi |
| [validate_elf.py](../../programs/sdk/validate_elf.py) | Host-side MantOS ELF64 profile validator |
| [tests/test_validate_elf.py](../../programs/sdk/tests/test_validate_elf.py) | Validator unit tests |

Hardware-independent ABI records, settings and network-configuration parsers, the DNS codec, SHA-256, and the YAML parser live in the neutral [`mantos-abi` crate](../../abi/src/lib.rs). The SDK and kernel re-export the same modules; user programs should not import kernel source files directly.

The startup stub clears the direction flag and calls `app_main()` with the kernel-provided stack pointer. It passes the returned value to the exit syscall. The linker script places the image in the user image window and discards unsupported metadata sections.

## Syscall wrappers

See [Syscalls](../syscalls.md) for the complete kernel interface, including register order, return values and buffer limits. The SDK wraps every call and converts some results to Rust types.

The `audio` module provides `open`, `configure`, `write`, `start`, `pause`, `resume`, `drain`, `stop`, `close`, `status`, and `set_volume` for the versioned PCM contract. `AudioFormat` and `AudioStreamState` use fixed-width records on both ARM and x86-64. The shared kernel core manages process-owned streams and bounded PCM queues; target playback drivers are not implemented yet, so the wrappers do not produce sound.

The library exposes console input/output, filesystem reads, writes, deletion, directory listing, existence and directory checks, `run`, `run_with_args`, `argument_count`, `argument`, `wait`, `wait_status`, `kill`, `processes_after`, `find_process`, `system_info`, `getpid`, `ticks`, `clock_us`, `date`, `yield_now`, `wait_event`, `wait_event_kind`, `memory_map`, `memory_unmap`, and `exit`. `write_bytes` and `write_str` use syscall 22 for atomic string output, falling back to individual `write_char` calls when the kernel returns `u64::MAX`. `processes_after` pages through `ProcessInfo` entries through syscall 62, `find_process` looks up one PID, and `system_info` uses syscall 61; `ticks` uses syscall 60. `clock_us` uses syscall 88 for microseconds since kernel start and never goes backwards. `date` uses syscall 89 and returns seconds since 1970-01-01 UTC, or `None` while the date is unknown. The raw `processes` wrapper retains syscall 23 for older programs. `wait_status` uses syscall 126 and returns the status of a program together with the reason of its end, `END_EXITED`, `END_KILLED`, `END_FAULT` or `END_INTERRUPT`, or the error of the call. `kill` terminates a PID through syscall 24. `write_unicode`, `write_vga`, `clear_screen`, `set_cursor`, and `reload_layout` cover the text console and keyboard layout (syscalls 7–11). Graphics wrappers provide `graphics_info`, `graphics_draw`, `graphics_present`, `graphics_cursor`, and `mouse_event`. Drawing accepts at most 256 commands per call. Terminal wrappers provide `terminal_create`, `terminal_bind`, `terminal_send`, `terminal_read`, `terminal_write`, `terminal_recv`, and `terminal_close` (syscalls 35–41); cursor movement uses syscall 42. `wait_event_kind` takes an event mask; the `EVENT_*` constants select keys and terminals, network, process start or end, messages, or other events.

`pipe_create()` returns the read and write ends of a pipe, `pipe_close(end)` closes
an unused end, and `run_stream(path, args, input, output, group)` starts a program
with `Stream::Console`, `Stream::Pipe(end)`, or `Stream::File(path, mode)`. Its
`StartInfo` contains the PID and pipeline group; launch errors are separate.
`read_stdin(buffer, wait)` returns a byte count, zero at end, or `-2` for an empty
nonblocking input. `write_error(bytes)` writes to the error stream, normally the
terminal rather than a data pipe or redirected output file. File modes are
`STREAM_FILE_INPUT`, `STREAM_FILE_OUTPUT`, and `STREAM_FILE_APPEND`.

`File::open(path)` opens a readable file and `File::create(path)` creates or truncates a readable/writable file. `File::open_with_flags` accepts the `FILE_FLAG_*` values. `read`, `write`, and absolute `seek` use 64-bit positions through the kernel request record; `close` is also called by `Drop`. `file_status` returns size, file/directory kind, and modification time in seconds since 1970-01-01 UTC (zero if unknown). `folder_entries(path, output, visit)` pages through a folder and calls `visit(name, is_directory, size, time)` for every entry; the caller supplies the reusable byte buffer. Handles are program-owned and are closed automatically at process exit.

`delete_file(path)` returns `true` only when the file was deleted. `/tmp` files are memory-only, are lost at restart, and are never written to the SD card.

`dns_server()` returns the configured DNS server as a numeric IPv4 address, or
zero. The `dns` module provides `resolve`, `resolve_all`, and explicit-server
variants. `resolve_all_with_server` returns up to eight addresses through a
caller-provided array. Its pure `build_query` and `parse_answer` functions can
be tested on the host. Errors distinguish invalid names, missing server or
network, NXDOMAIN, no A record, refusal, timeout, and malformed answers.
Numeric addresses do not need a query; `localhost` is rejected because loopback
is not implemented. DNS identifiers are mixed from ticks, PID, a counter, and a
stack address, not from a cryptographic random source.

The nonblocking TCP socket wrappers are `socket`, `bind`, `listen`, `accept`, `connect`, `send`, `recv`, and `close` (syscalls 25–31 and 67). `accept` returns a new descriptor for each client and leaves the listener open. `connect(fd, ip, port)` returns `-2` while connecting, `0` when connected, and named constants `CONNECT_REFUSED`, `CONNECT_TIMEOUT`, and `CONNECT_NO_ROUTE` for the failures. The `tcp::open(host, port)` helper resolves DNS names or addresses, waits with `wait_event`, and closes the descriptor on failure. The kernel does not time out idle connections; use `ticks` (100 per second since boot) for deadlines. The UDP wrappers are `udp_socket`, `udp_bind`, `udp_connect`, `udp_send`, `udp_recv`, and `udp_close` (syscalls 43–48). Bind a UDP socket before connecting it. UDP destinations use the same numeric IPv4 representation as the kernel, for example `0x0a00_0203` for `10.0.2.3`; `udp_send` uses the connected peer. UDP payloads are limited to 1472 bytes. A would-block result is `-2`; callers should yield and retry, including while ARP resolution is pending. `udp_recv` currently discards source address metadata. The [webserver](webserver.md) and [telnetd](telnetd.md) demonstrate TCP; a temporary SDK client validated a UDP DNS exchange in QEMU.

`http::get(url, limit, progress)` loads a plain HTTP page, follows up to five redirects, and returns the response (status, reason, length) and the decoded body as a `Vec<u8>`. `limit` is the largest body in bytes. `progress` gets the bytes so far, and the length if the server told it. It needs the feature `alloc` and uses the SDK's nonblocking TCP wrappers.

For std-based programs, enable `std-https` and use `fetch::get(url, limit, progress)` or `fetch::get_with_family(url, limit, ipv6_only, progress)`. The `fetch` module re-exports the existing `https` implementation and provides `fetch::DEFAULT_LIMIT` (16 MiB). These functions return the same response/body shape and support HTTP and HTTPS, content-length, chunked and connection-delimited bodies, informational responses, and scheme-aware redirects. HTTPS-to-HTTP redirects are rejected. The std transport uses blocking TCP with timeouts; on MantOS, `-6`-style AAAA selection uses the SDK DNS resolver.

The `std-https` feature enables `std` only for this opt-in module; the default SDK and existing `no_std` programs do not enable it. TLS uses rustls/rustls-pure with TLS 1.3, X25519, and AES-128-GCM. Certificate-chain, hostname, and validity-time checks remain enabled. The production trust store is the maintained `webpki-roots` 1.0.12 Mozilla root set embedded at compile time; `MANTOS_FETCH_ROOT_STORE` is not needed for normal MantOS HTTPS.

On MantOS, HTTPS uses `date()` for UTC and `secure_random` for randomness, and fails closed if either is unavailable. A final binary using the module must invoke `mantos_sdk::mantos_https_random_backend!()` once to connect getrandom to that hardware source. Host builds use the host random source. `MANTOS_FETCH_NOW` and `MANTOS_FETCH_ROOT_STORE` are explicit overrides only on non-MantOS hosts or when the separate `std-https-test` feature is enabled for a focused test binary; they are not production configuration.

`ping_send(ip, sequence)` sends one ICMP request with a fixed 32-byte payload;
`ping_receive()` returns the next answered sequence for the calling process, or
`-2` when no answer is ready. Both are nonblocking and use syscalls 64 and 65.

`memory_map(length)` and `memory_unmap(address, length)` wrap syscalls 49 and 50. Lengths are rounded up to 4 KiB pages. Mapping returns the new base address or a negative error; unmapping requires a page-aligned address in the anonymous range and returns `0` only when the entire range was mapped. See [Anonymous memory](../syscalls.md#anonymous-memory) for address limits and failure codes.

## Threads

`thread::spawn(function, argument, stack_bytes)` allocates a user stack and starts
`function` with `argument` in the first argument register. It returns a `Thread`
or a negative error. The stack size is the requested size, rounded up to whole
4 KiB pages, with at least one page. It does not grow. The first bytes of the
stack's memory hold the start record of the thread. One more page below the
stack is closed to the program, and touching it ends the program with
`thread stack overflow`. A single function whose frame is larger than 4 KiB can
jump over this page. `Thread::join` waits for the thread and releases the whole
mapping, including the closed page. `thread::current` returns the calling thread
number and `thread::pointer` returns its TLS pointer. The PC exposes that pointer
through `fs:0`; the Pi uses read-only TPIDRURO.

`thread::Mutex` provides a lock guard and `thread::Event` provides `wait`, `set`,
`reset`, and `is_set`; both sleep on futexes rather than busy-waiting. The heap
uses a lock after the first thread is spawned and keeps the original unlocked
path when the program has no threads.

## Rust `alloc`

Enable the SDK feature in the program manifest:

```toml
[dependencies]
mantos-sdk = { path = "../sdk", features = ["alloc"] }
```

Then import the `alloc` crate in the `no_std` program:

```rust
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

let mut values = Vec::new();
values.push(42);
let text: String = format!("value={}", values[0]);
```

The feature defines the global allocator and the panic handler; programs without it do not link the heap. An alloc-enabled program must not define another panic handler. The PC uses stable Rust's prebuilt `alloc`. The Pi build uses `-Zbuild-std=core,alloc` for programs that enable the feature; `kernel/arm/rust/build.py` does this only for `worker`.

Small requests use 16, 32, 64, 128, 256, 512, 1024, and 2048-byte classes. Each class gets free lists and four-page runs. Larger requests map whole pages directly and are unmapped when freed. Alignments through 2048 bytes select a suitable class; larger alignments use an over-mapped page range. `realloc` stays in place when the class or existing mapping is large enough; a large piece that shrinks to less than half gives pages back. Fresh kernel pages are zeroed; small allocations are explicitly zeroed by `alloc_zeroed`.

One empty run per class is cached to avoid a syscall for every small free. Other empty runs are returned immediately. Thus freeing 10 MiB in 16-byte pieces leaves 16 KiB cached and returns the rest; using all eight classes leaves at most 128 KiB cached. Allocation failure returns null so `try_reserve` can report it. Infallible allocation APIs use Rust's default no-std allocation panic; the SDK panic handler recognizes it, prints `alloc: out of memory`, and exits with status 1. Other panics print `program panic` and also exit 1. The allocator is locked after the first thread is spawned. Double frees and foreign pointers are not checked.

The C-compatible ABI structures are `GraphicsInfo`, `DrawCommand`, and `MouseEvent`. `GraphicsInfo::rgb` converts RGB components using the masks and shifts reported by the kernel. The ABI layout tests are in [abi.rs](../../programs/sdk/src/abi.rs).

## Terminal text model

[terminal_screen.rs](../../programs/sdk/src/terminal_screen.rs) is shared by the desktop and console. It stores Latin-1 cells in a 512-line ring, with up to 416 lines of scrollback and at most 96 visible rows. It handles wrapping, cursor movement, tabs, backspace, ANSI clear/cursor commands, split UTF-8 reads, selection, and damage ranges. Characters outside the font's glyph repertoire are ignored.

Its unit tests run on the host with `cargo test --target x86_64-unknown-linux-gnu` in `programs/sdk`; the opt-in HTTPS tests additionally use `--features std-https`. The SDK also has target-boundary integration tests.

## ELF validation

[validate_elf.py](../../programs/sdk/validate_elf.py) checks the static x86-64 ELF profile used by MantOS, including:

- ELF64 little-endian `ET_EXEC` images;
- loadable segments within `0x400000`–`0x500000`;
- file and memory sizes, segment overlap, alignment, and an executable entry point;
- rejection of dynamic and interpreter segments and images with too many load segments.

Run its unit tests from the SDK directory with `python3 -m unittest discover -s tests -p 'test_*.py'` in WSL, or use the Windows Python launcher from the repository root. The validator is a host-side check; it does not replace kernel loader validation.

## Build usage

Applications declare `mantos-sdk = { path = "../sdk" }` in their Cargo manifests. The root Makefile provides `msh_image`, `worker_image`, `hello_image`, `parent_image`, `desktop_image`, `webserver_image`, `telnetd_image`, and `mrustc_image` targets and installs the resulting programs into `/bin`. See the [executables and user-program ABI plan](../executables.md) for the complete format and startup contract.

**Raspberry Pi:** `make arm-selftest` builds `hello`, `parent` and `worker` from the same sources for ARMv6. [build.py](../../kernel/arm/rust/build.py) passes the target, linker script and compiler options. The [ARM README](../../kernel/arm/rust/README.md#kernel-self-test-threads-and-programs) lists what works there.
