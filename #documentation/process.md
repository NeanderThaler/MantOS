# Processes and threads

MantOS uses one scheduler for kernel threads and user processes. The shared
rules are in [sched.rs](../kernel/shared/src/sched.rs) and
[process.rs](../kernel/shared/src/process.rs). The PC and Pi supply the register,
memory, interrupt, and driver operations through [runtime.rs](../kernel/shared/src/runtime.rs).

## Process and thread records

- The scheduler has kernel-thread slots, one idle slot, and one slot for each
  user thread. The first thread of a program uses its process record; additional
  threads have their own records and 32 KiB kernel stacks.
- Process and thread records grow in chunks of 64 entries. Additional thread
  records share the first record's page tables but are not listed as programs.
  The table limit is 65,536 records, but available RAM normally ends first.
- A program has a nonzero PID, a parent ID, a state, an exit status, CPU ticks, a
  terminal, three standard-stream handles (input, output, and error), a pipeline
  group, a page directory, and counts of its memory pages. Handle zero means the
  existing console; other handles identify a pipe end or redirected file. Every
  thread record names its program, so files, terminals, arguments, environment,
  and memory accounting belong to the program rather than to one thread.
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

[sched.rs](../kernel/shared/src/sched.rs) only decides which thread runs.
[switching.rs](../kernel/shared/src/switching.rs) does the work around a decision,
once for both kernels: it starts and ends threads, keeps their stacks, holds,
blocks, wakes, waits for events and counts ticks. It calls the scheduler with
interrupts disabled. Each kernel implements two small traits for it, `Hardware`
(interrupts and memory blocks) and `Machine` (the context of a thread, preparing a
stack, switching the address space and registers, the idle thread and the access
to its scheduler). Every `Machine` then has the trait `Threads`, which the shared
process rules use.

The idle thread stays per machine, because the order "check, then wait" differs:
the PC enables interrupts and halts in one step, the Pi waits with interrupts
disabled. On the PC, the [PC scheduler](../kernel/x64/src/sched/mod.rs) switches
`CR3`, updates the TSS, and saves the register context and FS base. Each thread has
a 32 KiB ring-0 stack with a guard word. The first thread's TLS pointer is zero.
An additional thread gets its pointer from `THREAD_START`; the PC reads it with
`fs:0`, which contains the pointer itself. On the Pi, TPIDRURO (`c13, c0, 3`) is
saved and restored at every switch and is readable by the program. When an ended
program thread is reaped, the kernel log says so if its stack used more than three
quarters of its 32 KiB stack; this includes additional threads while the rest of
the program is running. If several additional threads cross the threshold in one
cleanup, one message names the deepest use and counts them. The tests fail then.
The PC timer runs at 100 Hz. The
[Pi scheduler](../kernel/arm/rust/src/sched.rs) uses the same shared code and
32 KiB stacks, but switches ARM address spaces and caches.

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

`wait` blocks until the selected program ends and returns its status. The kernel
shell has no wait-all command because permanent servers would keep it blocked.
`kill` ends another program with status `-1`. Ctrl+C ends every member of a
foreground pipeline group. Exiting releases graphics ownership, sockets,
terminals, pipe ends, and redirected files once for the whole program. Memory is
released only after every thread has left the address space. Orphaned programs
are reaped when the runtime checks them.

Calls 127–131 create and inspect threads and implement futexes. `THREAD_START`
uses a program-supplied user stack and TLS pointer. `THREAD_EXIT` ends only the
calling thread unless it is the last one. Before a nonzero join address is set
to a 32-bit zero and its waiters are woken, the thread is no longer scheduled;
it can then finish on its kernel stack without touching its user stack again.
`FUTEX_WAIT` checks and registers a waiter
without a lost-wake window, and `FUTEX_WAKE` wakes waiters of the same program and
address. `SYS_EXIT`, kill, Ctrl+C, and a fault end all threads of the program.
A thread number is not a PID and cannot be used with `SYS_WAIT` or `SYS_KILL`.

The kernel shell commands are listed in [implementation.md](implementation.md).
The system call numbers and data layouts are in [syscalls.md](syscalls.md).

## Memory on the PC

Each PC program has its own page-table tree, shared by all of its threads. Its fixed virtual ranges are:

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

The [address space](../kernel/x64/src/process/address_space.rs) holds the only
walk through the four levels. It reaches memory through a small trait, so host
tests run it with fake memory.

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

## Counted memory

A process record counts whole pages; their sum with the shared pages is the
memory that the process list shows.

| Count | Pages |
| --- | --- |
| `image_pages` | ELF image and BSS |
| `stack_pages` | The four pages of stack at the start |
| `context_pages` | Arguments, environment and working directory |
| `extra_pages` | Anonymous pages, guard pages among them, and stack added later |
| `page_table_pages` | Page tables of the program |
| `shared_pages` | Shared objects that the process created |

- A mapped shared page is not counted in `extra_pages`; a table that it needs is
  counted.
- A table is counted when it is made and no longer when it is empty and freed.
  On the PC this includes the three tables of a new program. On ARM it includes
  the two pages of the first table, and one page holds the tables of 4 MiB.
- `extra_pages` changes with each page, in the shared code which changes the
  tables ([extra_memory.rs](../kernel/shared/src/extra_memory.rs)). During a
  long call, the count already holds a part of it; after a failed call it is as
  before.
- A call to take back a range which holds a shared page removes the pages behind
  that page, counts them, and fails.

## Memory of a running program

[program_memory.rs](../kernel/shared/src/program_memory.rs) does the calls for
extra memory and guard pages, the shared pages and stack growth once for both
kernels: it holds the thread, disables interrupts, asks whether the kernel still
uses the memory and then changes the tables through the trait `PageTables`. Each
kernel implements that trait with its own entry format, cache and translation
buffer handling and address layout.

`ProgramMemory` is the memory part of the interface to a kernel: how to reach the
tables of a program, freeing all of its memory, the memory that a system call may
use, and, done once for both, the pages for arguments and the shared pages.

## Loading a program

[loader.rs](../kernel/shared/src/loader.rs) loads programs for both kernels. It
takes a work page for the ELF headers, makes an address space, maps the pages of
the load segments, fills them, and adds four pages of stack. After a failure it
frees all of it. A missing page of the image ends the parser like a broken file
does, so the start fails as invalid and not as out of memory.

The tablet's opt-in `--disk-programs` system build uses this same streaming
loader for `/sd/mantos/bin/hello`, with `/sd/mantos/fallback/hello` as a separate
recovery image. The fixture is mounted through the read-only filesystem and
block-device policies. A missing or malformed current image selects the fallback
and is logged; an I/O or allocation failure is not hidden by a fallback. The
default tablet build keeps its embedded `/bin/hello` recovery program.

Each kernel says with `ProgramLoader` what is its own:

| | PC | Pi and tablet |
| --- | --- | --- |
| Largest program | 128 MiB | 64 MiB |
| New address space | Three tables | Copy of the kernel's sections, then published |
| After writing to a page | Nothing | The data cache writes it back |
| After loading | Nothing | The instruction cache is emptied |
| First address | Any | A multiple of 4 (ARM code) |
| Waiting interrupts get through | Before a page is added | At every page of every segment |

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
  failure, all pages are freed; see [loading a program](#loading-a-program).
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