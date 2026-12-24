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

## Large programs

- Small images stay at `0x400000`–`0x500000`. Large ones have their own place and
  8 MiB of stack, see [executables](executables.md). The program keeps the stack
  pointer that the kernel gives it.
- The loader reads the headers, and then each segment page by page straight into
  the memory of the program. It never holds the whole file.
- While a program starts another one, all others run between the pages: loading
  3 MiB from the emulated disk takes 2 s. A kill of the caller waits until the start
  is complete. If the file is replaced meanwhile, the new program may be a mixture
  of both, which harms only itself. Modules are loaded without a switch.
- All ranges and overlaps are checked before pages are allocated. After any
  failure, all pages are freed.
- Arguments and the environment may have 64 KiB each. They lie behind the working
  directory in memory of the new process, which gets only the pages that they
  need: usually one. Calls 33 and 34 read arguments as before; calls 101–105 start
  a program with an environment, and read that and the working directory.
- A child gets the working directory of its parent, but only the environment that
  the parent passes with call 101.

## Known limits

- The system is single-CPU. It has no SMP, `fork`, or POSIX signal model.
- The 65,536-entry process limit is a table ceiling, not a memory guarantee.
- Console and driver ownership is not a complete locking system. See
  [implementation.md](implementation.md#known-limits) for the current limits.
- For work after this state, see [roadmap.md](roadmap.md).