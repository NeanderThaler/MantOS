# Worker process test

`worker` is a standalone `no_std` test process for private memory, filesystem syscall validation, scheduling, and exit-status reporting. It uses the shared [SDK](sdk.md), including its `raw` module to pass deliberately invalid output addresses to the kernel.

## Test sequence

The entry point in [main.rs](../../programs/worker/src/main.rs):

1. Reads its PID and writes marker bytes into a static buffer.
2. Reads `/hello.txt` into a process-owned buffer and probes invalid destination addresses.
3. Prints `private-io-ok` only when the valid read succeeds and the invalid reads are rejected.
4. Performs a deterministic busy-work loop, then yields the CPU 1,024 times.
5. Checks that its marker survived preemption and prints `preempt-ok` or `preempt-failed`.
6. Prints `worker done` and returns status `42`.

The program is launched by [parent](parent.md), which waits for the status `42`.

With the argument `fault`, it instead reads supervisor-only memory immediately. The kernel must stop it with status `139`; `parent` uses this to check that one crashing process does not affect another.

## Build and install

Run `make worker_image` from the repository root. The normal `copystuff` target installs it as `/bin/worker` in `mantoshdd.img`. See the [process plan](../process.md) for the process and scheduler contracts.
