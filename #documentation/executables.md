# Executables

MantOS programs are static ELF files. The shared parser in
[elf.rs](../kernel/shared/src/elf.rs) accepts little-endian ELF64 files for
x86-64 and ELF32 files for ARM. Both targets use `ET_EXEC` images. The SDK in
[programs/sdk](../programs/sdk/) supplies startup code, linker scripts, and
system call wrappers.

## Image checks

The parser checks the ELF header, program-header table, file offsets, virtual
addresses, and sizes with overflow checks. It accepts at most eight `PT_LOAD`
segments. It rejects `PT_DYNAMIC`, `PT_INTERP`, overlapping load segments,
invalid file sizes, and an entry point outside an executable segment.

Only load segments are copied. File data is copied first and the rest of each
segment is zeroed for BSS. Other ELF sections, symbols, and debug information
are not needed by the kernel. Dynamic linking, shared libraries, PIE, and
`ET_REL` loading are not supported.

## PC loading

The [shared program loader](../kernel/shared/src/loader.rs) reads ELF headers
and segments directly into process pages. Small images lie between `0x400000`
and `0x500000`. Large ones are linked at `0x10000000` with
[linker_large.ld](../programs/sdk/linker_large.ld) and may use up to 128 MiB, if
there is that much memory.

The loader allocates and zeroes physical pages and page tables. It starts the
user stack of small programs at `0x700000`–`0x800000` and the 8 MiB stack of large
ones below `0x30800000`, both with four pages. ELF write and execute flags protect these pages; stack, heap,
and shared pages are non-executable. The user entry trampoline in
[user.rs](../kernel/x64/src/arch/x86_64/user.rs) enters ring 3 with the ELF entry
point and stack top. Process memory and lifecycle are described in
[process.md](process.md).

The SDK's [x86-64 linker script](../programs/sdk/linker.ld) places the image at
`0x400000`. Its [startup assembly](../programs/sdk/src/entry.asm) calls the
program entry and uses `int 0x80` for system calls. See
[the SDK guide](programs/sdk.md) for building a program.

## Pi loading

The same loader takes ELF32 ARM images on the Pi, with the address layout and
cache handling of the [Pi memory code](../kernel/arm/rust/src/memory.rs).
The range of small images is also `0x400000`–`0x500000`, and their stack range is
`0x700000`–`0x800000`. Large ones are linked at `0x30000000` with
[linker_arm_large.ld](../programs/sdk/linker_arm_large.ld), may use up to 64 MiB,
and have 8 MiB of stack from `0x38000000`. The kernel of the tablet places them
at `0x1c000000`, with [linker_arm_tablet_large.ld](../programs/sdk/linker_arm_tablet_large.ld);
no program for the tablet uses that yet. The entry point must be four-byte aligned. Four initial
stack pages are mapped, and further stack pages can be added on use.

The ARM target applies the ELF write and execute flags to program pages. The
kernel mappings remain closed to the program. Anonymous memory can be mapped
from 1 GiB to 2 GiB.

The Pi system image embeds its programs in a RAM filesystem. The
[ARM build script](../kernel/arm/rust/build.py) cross-builds the programs and
writes them into the image; see [system.rs](../kernel/arm/rust/src/system.rs)
for the files included by that image. The ARM linker script is
[linker_arm.ld](../programs/sdk/linker_arm.ld).

## Test of a large program

[largetest](../programs/largetest/src/main.rs) has 3 MiB of numbers without a
pattern and uses 4 MiB of stack. It starts itself again with 100 arguments, an
environment and a working directory. The PC regression and the Pi's USB stick
test run it. It is not part of the normal disk.

## Program startup and system calls

On x86-64, the SDK uses `int 0x80`, with the system call number in `RAX` and the
first three arguments in `RDI`, `RSI`, and `RDX`. The result returns in `RAX`.
On ARMv6, the SDK uses `svc #0`, with the number in `R7`, arguments in `R0` to
`R2`, and the result in `R0`. The target-specific wrappers are in
[target_x86_64.rs](../programs/sdk/src/target_x86_64.rs) and
[target_arm.rs](../programs/sdk/src/target_arm.rs).

Process creation with arguments uses system calls 32, 33, and 34. A process can
receive four arguments, each shorter than 512 bytes. Normal program exit uses
system call 0. The complete ABI is in [syscalls.md](syscalls.md).

## Known limits

- Images are static and fixed-address. There is no dynamic loader or relocation
  support.
- The PC reads at most 256 KiB per program and accepts at most eight load
  segments.
- The Pi system image starts programs from its image and from `/tmp`, there
  up to 256 KiB. It has no disk.
- For later work, see [roadmap.md](roadmap.md).