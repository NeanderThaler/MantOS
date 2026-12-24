# Standard library on MantOS

An ordinary Rust program can use `std` on the PC and ARMv6. This is a small platform adapter, not a Linux compatibility layer. The kernel and existing programs are unchanged.

## Build

From WSL, with `nightly-2026-12-01` and its `rust-src` component installed:

```sh
bash tools/std/build.sh
```

The script copies the Rust sources to `$HOME/.cache/mantos-qa/std`, applies `tools/std/mantos.patch`, and builds `stdhello` and `stdhello-panic` for both JSON targets. It does not edit rustup or the normal Makefile build. Binaries and Cargo outputs stay in the cache.

For the PC check, first build `bootkernel`, `kernel64_image`, `msh_image`, and `telnetd_image`, then run:

```sh
python3 tools/std/check.py
```

`check_arm.py` runs the ARMv6 binaries through the emulated Pi, telnet, and a disposable USB stick. Emulator results are not physical-board tests.

## Verified output

The PC checker verified a 600-byte argument, piped stdin, time, environment, current directory, files, and panic exit:

```text
Hello from std: {"alpha": 2, "beta": 1}
sum 385
long-result 600
stdin terminal
time sleep-ok wall-ok
env var-ok cwd-ok 1
files ok
stdhello panic
Executable exited with an error
```

The emulated Pi also passed arguments, piped stdin, time, environment,
files, and panic handling. Its test image has no UTC date, so its time line is
`time sleep-ok wall-unknown`; the final checker line is
`PASS: ARMv6 stdhello through emulated Pi telnet and USB stick`.

Release sizes before/after this work:

| Target | `stdhello` before | `stdhello` after | panic before | panic after |
| --- | ---: | ---: | ---: | ---: |
| x86-64 | 92,808 | 156,088 | 58,024 | 62,712 |
| ARMv6 | 96,052 | 158,492 | 55,888 | 56,336 |

## Works and limits

- Allocation uses the SDK heap. Arguments grow to the kernel's 64 KiB limit and retain raw bytes in `OsString`.
- Output, stdin (terminal or file/pipe stream), `Instant`, `SystemTime`, `thread::sleep`, environment snapshots, and current directory work. Sleep currently busy-waits; an unknown UTC date reads as the Unix epoch.
- Files support open/create, read/write/seek/set-length, metadata, append, rename, remove, and directory create/remove. Handles close in `Drop`. `read_dir` remains unsupported. The kernel distinguishes missing entries and some invalid operations; permission errors and detailed storage errors are not separately reported.
- Panics write to the error stream and exit with status 1. Output failure is `BrokenPipe`; ARM startup clears both argument registers.
- Environment mutation, timestamps, permissions, file locking/duplication, processes, networking, and user threads remain unsupported. Filesystem behavior still depends on the mounted kernel filesystem; `/tmp` is flat and cannot contain new directories.

## Next steps

1. Add `read_dir` and any missing folder/error operations in the kernel and std adapter.
2. Use the existing wait calls for sleeping instead of busy-waiting, and expose UTC only when the kernel knows the date.
3. Connect std networking to the existing nonblocking network calls; descriptor polling, DNS, and error mapping are still needed.
4. Add kernel user-thread creation, scheduling, futex waiting, and TLS before replacing the single-thread adapters. Environment mutation and metadata timestamps also need new kernel calls.
