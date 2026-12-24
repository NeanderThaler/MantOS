# Parent process test

`parent` is a small SDK-based test application for process creation, waiting, and syscall error handling. It is intended to run together with the [worker](worker.md) test process.

## Test sequence

The entry point in [main.rs](../../programs/parent/src/main.rs) performs these checks:

1. Start `/bin/WORKER` with `run` and obtain its PID.
2. Wait for the child and require exit status `42`.
3. Verify that an invalid run pointer is rejected with `-1`.
4. Verify that an invalid console-write buffer is rejected with `-1` and an empty write returns `0` through syscall 22.
5. Start `/bin/worker` with `fault`, `execute-data`, `execute-stack`, `execute-heap`, `write-code`, and `write-rodata`; require exit status `139` for each forbidden operation.
6. Verify that waiting for an already-reaped PID returns `-4`.
7. Verify that running a missing executable returns `-4`.
8. Verify that attempting to run `/hello.txt` as an ELF returns `-1`.

Each failed check prints a specific diagnostic and returns status `1`. The successful path prints `parent wait ok` and returns `0`. Process creation and waiting use syscalls 14 and 15 through the [SDK](sdk.md); the invalid-pointer and write checks use its `raw` module.

This is a focused integration fixture, not a general process-management API. It depends on the worker executable being installed and on available process slots.

## Build and install

Run `make parent_image` from the repository root. The normal `copystuff` target installs it as `/bin/parent`. The package uses the shared SDK startup and linker files.

See the [process plan](../process.md) for the scheduler and process-lifecycle context.
