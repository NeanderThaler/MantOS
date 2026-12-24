# Standard library trial

This is the first std milestone, not a Linux compatibility layer. An ordinary `fn main()` program uses `std` on the PC and cross-compiles for ARMv6. The kernel and existing programs are unchanged.

## Build and proof

From WSL, with `nightly-2026-12-01` and its `rust-src` component installed:

```sh
bash tools/std/build.sh
```

The script copies the Rust library to `$HOME/.cache/mantos-qa/std/library`, applies the 483-line `tools/std/mantos.patch`, and builds with `-Zbuild-std=std,panic_abort`. It never edits rustup. Targets and Cargo outputs stay in that cache; binaries are written to `bin/x86_64-unknown-mantos` and `bin/armv6-unknown-mantos` there. The normal Makefile does not build `programs/stdhello`.

After the normal `bootkernel`, `kernel64_image`, and `telnetd_image` artifacts exist, `python3 tools/std/check.py` runs a disposable PC disk through telnet. The measured proof was:

```text
/bin/stdhello alpha beta alpha
Hello from std: {"alpha": 2, "beta": 1}
sum 385
/bin/stdhello-panic
thread 'main' (1) panicked at src/panic.rs:2:5:
stdhello panic
Executable exited with an error
```

The last line is the shell's nonzero-exit report. The release `stdhello` is 92,808 bytes on x86-64 and 96,052 bytes on ARMv6; the panic binaries are 58,024 and 55,888 bytes.

A separate run on the emulated Raspberry Pi also passed. The ARMv6 binary was copied from a disposable FAT32 USB stick to `/tmp`, then run through the emulated telnet service:

```text
Hello from std: {"alpha": 2, "beta": 1}
sum 385
stdhello panic
Executable exited with an error
PASS: ARMv6 stdhello and panic through emulated Pi telnet and USB stick
```

This is emulator evidence, not a physical-board test.

## What works

- `println!`, formatting, `BTreeMap<String, usize>`, `Vec<u64>`, iterators, and allocation.
- Console output through calls 22 and 93; anonymous memory through 49/50; exit through 0.
- `std::env::args`: the process name from calls 17/58 is `argv[0]`, followed by calls 33/34.
- Random bytes and HashMap seed material through call 69, in chunks of at most 256 bytes.
- Panics print through the error stream and abort with status 1 (`panic=abort`). Returning from `main` preserves its status.
- One thread, using std's no-thread synchronization and thread-local variants.

## What returns "unsupported"

The patched std platform deliberately retains the upstream unsupported stubs for files, environment variables, processes, pipes, network sockets, time, and thread creation. Standard input is EOF in this trial. Filesystem calls 3/4/5/12/13/55/66/68/106/107/108–123 exist in the kernel, but no std file adapter is implemented yet. Time calls 60/88/89 exist, but std time currently panics. Network calls 25–31, 43–48, 59, 63–67 exist, but std networking is not connected. Process calls 14/15/32/91/101 exist, but `std::process` is unsupported. There is no user-thread creation/futex/TLS implementation yet.

## Next steps, in order

1. **Files:** adapt std `fs` to calls 108–123 and ranged reads, then directory/metadata calls 3/5/12/123. Missing: descriptor ownership, path conversion, directory iteration, and error mapping in std; kernel file calls themselves exist.
2. **Time:** implement `Instant`/`SystemTime` and sleeping with calls 60/88/89 and wait call 53/94. Missing: std clock conversion and deadline/sleep adapters; kernel clocks and waiting exist.
3. **Network:** connect std TCP/UDP and name resolution to calls 25–31, 43–48, 59, 63–67. Missing: std descriptor/poll adapters, blocking retry, DNS, and socket error mapping; the kernel's nonblocking calls exist.
4. **Threads:** add kernel user-thread creation and scheduling, futex wait/wake, TLS, and process-wide exit. Calls 16/53/94 can help waiting, but there is no clone/thread-creation or futex syscall yet. The current single-thread variants must be replaced only after that kernel support exists.
