# top

`top` is a small user-mode process monitor. It lists active processes with their PID, scheduler state, allocated memory in KiB, and CPU percentage. It also summarizes active process count, process-pool memory use, and system CPU use.

## Commands

- `refresh` prints a new snapshot.
- `kill <pid>` terminates another process and prints a new snapshot.
- `quit` exits `top`.
- `help` prints the command summary.

The program cannot kill itself. Killing a missing or already-exited PID is reported as an error. Killed processes receive exit status `-1`; waiting processes are awakened, and unused process entries are reclaimed immediately.

## Statistics

CPU percentages are calculated from PIT timer ticks since scheduler startup. They are approximate utilization figures, not a precise sampling interval. Memory figures describe image, stack, and page-table pages for each process, compared with the memory total reported by the kernel. They do not represent total physical RAM or a general heap allocator.

The kernel exposes this data through syscalls 60–62 (`SYS_TICKS`, `SYS_SYSTEM_INFO`, and paged `SYS_PROCESS_LIST`) and termination through syscall 24 (`SYS_KILL`). The program uses a 16-entry buffer and requests subsequent pages by PID; see [the process plan](../process.md) for the layouts and error values.

## Source and build

The implementation is in [main.rs](../../programs/top/src/main.rs), using the shared [SDK](sdk.md). Run `make top_image` from the repository root to build it. The normal `copystuff` target installs it as `/bin/top` in `mantoshdd.img`; from `msh`, run `/bin/top` or add `/bin` to the search path and use the matching filename.
