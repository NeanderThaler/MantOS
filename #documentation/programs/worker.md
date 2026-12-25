# Worker process test

`worker` is a standalone `no_std` test process for private memory, filesystem syscall validation, scheduling, and exit-status reporting. It uses the shared [SDK](sdk.md), including its `raw` module to pass deliberately invalid output addresses to the kernel.

The alloc feature also uses **miniz_oxide 0.8.9**, licensed under **MIT OR Zlib OR Apache-2.0**, unchanged with default features disabled and only `with-alloc` enabled. `worker pack SIZE` compresses and decompresses SIZE bytes twice, compares the data and the process memory after both runs, and prints `pack ok SIZE -> PACKED`.

## Test sequence

The entry point in [main.rs](../../programs/worker/src/main.rs):

1. Uses 75 recursive 8 KiB stack frames, verifies their volatile writes and reads, and prints `stack-ok` on success.
2. Reads its PID and writes marker bytes into a static buffer.
3. Reads `/hello.txt` into a process-owned buffer and probes invalid destination addresses.
4. Prints `private-io-ok` only when the valid read succeeds and the invalid reads are rejected.
5. Performs a deterministic busy-work loop, then yields the CPU 1,024 times.
6. Checks that its marker survived preemption and prints `preempt-ok` or `preempt-failed`.
7. Prints `worker done` and returns status `42`.

The program is launched by [parent](parent.md), which waits for the status `42`.

With the argument `write`, it writes a file of 4 MB, removes it, and prints how many clock ticks passed meanwhile.

With `worker threads COUNT`, it starts COUNT threads (up to 200). Each thread
allocates and releases memory and adds 1000 to one counter under a mutex. The
main thread joins all of them and prints `threads-ok` only when the result is
exact. `worker threads-fault` faults in a second thread and ends the program with
status 139; `worker stack-overflow` starts a thread with an 8192-byte stack whose function recurses until it touches the closed page below the stack; `worker threads-exit` exits from a second thread with status 7 and ends all threads.

The regression commands `worker race`, `worker pipe`, `worker wait-threads`,
`worker message-threads`, and `worker udp-threads` check concurrent file I/O with
unmapping, two pipe readers, independent child waits, message receivers and callers,
and two threads waiting on program-owned sockets. They print a scenario-specific
`-ok` line only when all operations succeed.

With the argument `fault`, it instead reads supervisor-only memory immediately. `execute-data`, `execute-stack`, and `execute-heap` jump into non-executable memory; `write-code` and `write-rodata` write read-only pages. The kernel must stop each with status `139`; `parent` uses these to check that one crashing process does not affect another. With the argument `overflow`, it recurses until the demand-grown stack reaches its guard page, and the kernel stops it with status `139`.

## Build and install

Run `make worker_image` from the repository root. The normal `copystuff` target installs it as `/bin/worker` in `mantoshdd.img`. See the [process plan](../process.md) for the process and scheduler contracts.
