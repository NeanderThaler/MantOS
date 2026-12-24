# Processes and threads

MantOS uses one scheduler for kernel threads and user processes. The shared
rules are in [sched.rs](../kernel/shared/src/sched.rs) and
[process.rs](../kernel/shared/src/process.rs). The PC and Pi supply the register,
memory, interrupt, and driver operations through [runtime.rs](../kernel/shared/src/runtime.rs).

## Process and thread records

- The scheduler has two kernel-thread slots, one idle slot, and one thread slot
  for each process.
- Process records grow in chunks of 64 entries. Thread records grow in chunks of
  64 entries. The table limit is 65,536 processes, but available RAM normally
  ends first.
- A process has a nonzero ID, a parent ID, a state, an exit status, CPU ticks, a
  terminal, three standard-stream handles (input, output, and error), a pipeline
  group, a page directory, and counts of its memory pages. Handle zero means the
  existing console; other handles identify a pipe end or redirected file.
- A process name is at most 16 bytes. A process can have four arguments, each
  shorter than 512 bytes.
- States are `Empty`, `Ready`, `Running`, `Blocked`, and `Exited`.

The records and their rules are in [process.rs](../kernel/shared/src/process.rs).
The chunked table in [table.rs](../kernel/shared/src/table.rs) keeps entries at
stable addresses when it grows.

## Scheduling and context switches

Ready threads take turns. A thread can block for an event or a deadline. The
scheduler keeps waiting threads in deadline order and has a separate list for
each event kind. An event wakes only the threads interested in that kind;
syscall 53 remains interested in every kind. The running and idle threads are
not in the ready list.

The kernel can hold the current thread: no other thread runs, but interrupts still
do, so the clock and the keyboard go on. Reading and writing files and starting a
program work this way; redirected file I/O also runs with interrupts enabled,
outside the short stream-handle locks. The last `release` does a switch that was due
meanwhile. A held thread must not wait or end itself; it may end others.

The target calls scheduler methods with interrupts disabled. On the PC, the
[PC scheduler](../kernel/x64/src/sched/mod.rs) switches `CR3`, updates the TSS,
and saves the register context. Each thread has a 32 KiB ring-0 stack with a
guard word. When a program ends, the kernel log says so if it used more than three
quarters of its stack; the tests fail then. The PC timer runs at 100 Hz. The [Pi scheduler](../kernel/arm/rust/src/sched.rs)
uses the same shared rules and 32 KiB stacks, but switches ARM address spaces
and caches.

```mermaid
flowchart LR
    A[Load program] --> B[Create process record]
    B --> C[Create thread and address space]
    C --> D[Ready queue]
    D --> E[Target context switch]
    E --> F[User program]
    F --> G[System call]
    G --> H[Shared kernel service]
```

## Start, wait, exit, and kill

[runtime.rs](../kernel/shared/src/runtime.rs) combines the process table with the
target operations. Starting a program loads its image, reserves its records and
arguments, and makes its thread ready. A failed start releases the partial
allocations.

`wait` blocks until the selected process ends and returns its status. The kernel
shell has no wait-all command because permanent servers would keep it blocked.
`kill` ends another process with status `-1`. Ctrl+C ends every member of a
foreground pipeline group. Exiting releases graphics ownership, sockets,
terminals, pipe ends, and redirected files immediately. Memory is released after
the process thread has stopped. Orphaned processes are reaped when the runtime checks
them.

The kernel shell commands are listed in [implementation.md](implementation.md).
The system call numbers and data layouts are in [syscalls.md](syscalls.md).

## Memory on the PC

Each PC process has its own page-table tree. Its fixed virtual ranges are:

| Range | Use |
| --- | --- |
| `0x400000`–`0x500000` | ELF image and BSS |
| `0x700000`–`0x800000` | User stack, growing down |
| `0x8000000000`–`0x800000000000` | Anonymous pages mapped by the program |

The loader maps only pages used by load segments and starts with four stack
pages at the top of the stack range. ELF `PF_W` and `PF_X` flags make code and
read-only data non-writable and data non-executable. Stack, heap, and shared
pages are non-executable; `EFER.NXE` enables this on the PC. A user page fault
can add another stack page above the guard page. The lowest stack page stays
unmapped. Anonymous pages are allocated and removed with system calls 49 and 50.

The [PC physical allocator](../kernel/x64/src/process/physical.rs) uses the E820
map and reserves boot, kernel, page-table, and graphics ranges. The
shared [block allocator](../kernel/shared/src/blocks.rs) hands out blocks of one,
two, or four 4 KiB pages and joins freed neighbors. The PC kernel also has a
supervisor direct map for usable physical memory below 64 GiB.

## Memory on the Pi

The [Pi memory code](../kernel/arm/rust/src/memory.rs) uses the same image and
stack addresses. It starts with four stack pages and can add more on use. The
lowest stack page is also a guard page here. Anonymous pages use the range from
1 GiB to 2 GiB.

The Pi kernel reserves memory below `0x800000`. Its kernel mappings are closed
to programs, and program pages carry read, write, and execute permissions from
the ELF segment flags. Stack, heap, and shared pages are non-executable.
Programs come from the kernel image or from `/tmp`; see
[process.rs](../kernel/arm/rust/src/process.rs).

## Large program design

- Small ELF images stay at `0x400000`–`0x500000`; large images are linked at
  `0x10000000` and may use 128 MiB on the PC or 64 MiB on ARM, subject to free memory.
- The legacy stack stays at `0x700000`–`0x800000` for old entry stubs. New images
  also get an 8 MiB stack ending at `0x30800000`, with one guard page below it.
  The SDK keeps the kernel-provided stack pointer. Existing anonymous mappings
  keep their current ranges.
- The loader reads only ELF headers, then streams each segment in page-sized
  pieces with `FileSystem::read_range`. It never needs a whole-file buffer.
- All ranges and overlaps are checked before pages are allocated. Every failure
  releases partial mappings; changed or truncated segment reads fail the load.
- BSS-only pages start zeroed. ARM programs embedded in its kernel image retain
  the existing no-file-read path.
- Arguments and `KEY=VALUE` environment entries share at most 64 KiB in the new
  process's own mapped memory. Syscalls 33 and 34 retain their legacy interface;
  calls 101–105 expose launch, environment, and the inherited working directory.
- Children inherit arguments-independent environment and working directory.
  `msh` passes its directory and arbitrary command arguments through the SDK.

## Known limits

- The system is single-CPU. It has no SMP, `fork`, or POSIX signal model.
- The 65,536-entry process limit is a table ceiling, not a memory guarantee.
- Console and driver ownership is not a complete locking system. See
  [implementation.md](implementation.md#known-limits) for the current limits.
- For work after this state, see [roadmap.md](roadmap.md).