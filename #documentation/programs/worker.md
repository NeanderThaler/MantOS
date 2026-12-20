# Worker process test

`worker` is a standalone `no_std` test process for private memory, filesystem syscall validation, scheduling, and exit-status reporting. It intentionally uses direct `int 0x80` syscalls rather than the shared SDK so it can exercise the ABI independently, including atomic string output through syscall 22 with a byte-wise fallback.

## Test sequence

The entry point in [main.rs](../../programs/worker/src/main.rs):

1. Reads its PID and writes marker bytes into a static buffer.
2. Reads `/hello.txt` into a process-owned buffer and probes invalid destination addresses.
3. Prints `private-io-ok` only when the valid read succeeds and the invalid reads are rejected, using the SDK-compatible syscall-22 output path with a byte-wise fallback.
4. Performs a deterministic busy-work loop, then yields the CPU 1,024 times.
5. Checks that its marker survived preemption and prints `preempt-ok` or `preempt-failed`.
6. Prints `worker done` and exits with status `42`.

The panic handler spins because this fixture does not use the SDK panic wrapper. The program is launched by [parent](parent.md), which waits for the status `42`.

## Build and install

Run `make worker_image` from the repository root. The normal `copystuff` target installs it as `/bin/worker` in `mantoshdd.img`. See the [process plan](../process.md) for the process and scheduler contracts.
