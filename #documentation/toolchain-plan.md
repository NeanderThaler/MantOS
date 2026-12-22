# Native compiler and linker toolchain plan

**Status:** deferred long-term plan; not implemented and not a near-term release dependency.

## Purpose

This plan records the likely long-term port of the Portable C Compiler (PCC), a linker for MantOS, and the conditions for porting the Rust toolchain to MantOS. It does not authorize replacing the current build system or starting a full LLVM/Rust port.

The immediate goal remains host cross-compilation. A compiler running inside MantOS requires a native user-mode runtime, executable loading, filesystem access, memory management, and process support. Those prerequisites are tracked in [Immediate next steps](immediate-next-steps.md), [Raspberry Pi plan](raspberry-pi-plan.md), and [Runtime module updates and rollback](runtime-module-updates.md).

## Current foundation

- The [ARM Rust build](../kernel/arm/rust/README.md) already uses a pinned nightly, `rust-src`, `armv6-none-eabi`, ARM1176JZF-S, soft-float code generation, and `-Zbuild-std=core`.
- The current [mrustc implementation](../programs/mrustc/src/compiler.rs) is a tiny x86-64 demonstration compiler. It is not a self-hosting Rust compiler and cannot compile its own source.
- The existing [32-bit C++ build](../Makefile) is a host cross-toolchain for the x86 loader; it is not a native ARM C toolchain.
- The current ARM images are early bare-metal or Ethernet experiments. They do not provide the complete user-mode runtime needed to run a compiler on the Pi.
- Native physical Raspberry Pi Ethernet remains a hardware gate in the current documentation. Host tests, emulation, and Linux-assisted fixtures are not substitutes for native evidence.

## Terminology

Three different goals must not be conflated:

1. **Cross-compilation:** host `rustc`, PCC, GCC, or Clang runs on the development machine and produces ARMv6 MantOS objects or modules.
2. **Native compiler execution:** PCC, a linker, or `rustc` runs as a MantOS user program on x86-64 or ARM.
3. **Self-hosting:** the compiler running on MantOS compiles another copy of itself, eventually reaching a fixed point.

A custom Rust target specification can describe output for a new platform, but it does not provide a native `rustc`, Cargo, LLVM, standard library, or MantOS runtime. Rust's [custom target documentation](https://doc.rust-lang.org/stable/rustc/targets/custom.html) also warns that target JSON properties are unstable and require a pinned compiler.

## Candidate C toolchain

PCC is the likely candidate because its portable middle layer and ARM backend are designed for retargeting. TinyCC `mob` is a smaller alternative for an initial experiment; chibicc is primarily a readable reference because its current backend is x86-64-focused. Clang/LLVM and GCC are full host toolchains, not the first choice for a small native port.

Before selecting a final implementation, compare:

- ARM1176JZF-S and ARMv6 code generation.
- Soft-float EABI and MantOS calling convention.
- Freestanding operation without hosted libc.
- ELF32 object and archive support.
- Relocation and linker-script requirements.
- Ability to compile a reduced self-hosting source subset.
- License and maintenance considerations.

PCC selection is provisional until a host build and a small ARM backend spike pass. No source port should begin before the native runtime interfaces are defined.

## Linker milestone

A native linker should initially support the subset required by MantOS:

- ELF32 little-endian ARM objects and executables.
- Sections, symbols, relocations, archives, and linker scripts needed by the selected compiler.
- ARM1176 soft-float ABI checks and useful diagnostics.
- Output formats for user executables and, later, kernel modules.
- A clear boundary between linking and MantOS's module loader; a linked ELF image is not automatically a loadable module.

Evaluate GNU binutils and LLVM LLD behavior before choosing a native implementation. Reuse their file formats and semantics where practical, but do not assume either can run unmodified on MantOS. The linker port is independent of whether the frontend is PCC or Rust.

## Rust toolchain assessment

### Available now

Host `rustc` can cross-compile `no_std` ARMv6 objects using the existing pinned toolchain and build-std approach. This is the appropriate path for initial Rust kernel-module development. A custom target JSON may be useful for a MantOS-specific ABI, but it should be treated as an unstable, pinned-toolchain interface.

### Full native port

Porting `rustc` itself to MantOS is a substantially larger project than adding an ARM target. It requires some combination of:

- Building LLVM, `rustc`, Cargo, and `rust-lld` for an ARM MantOS host.
- A host standard library or a compatibility layer; `no_std` output targets do not make the compiler itself `no_std`.
- `rust-src`, `core`, compiler builtins, and target-specific libraries.
- Native process execution, filesystem access, memory management, terminal I/O, and resource limits.
- Package/registry handling for Cargo, initially using local or read-only sources if networking is not ready.
- A native linker and executable/module loader.

A reduced native Rust toolchain should be considered only after the runtime and linker milestones. It should start with `no_std` libraries and a small set of programs rather than attempting to port all of `std`, Cargo, and LLVM at once.

## Deferred implementation phases

### Phase 0 — Runtime prerequisites

Complete the ARM user-mode runtime, ELF32 loader, SDK adaptation, memory management, and writable storage required by a compiler process. Define the module ABI and its trust model before generating native modules.

**Exit criterion:** an ARM user program can read source files, allocate memory, execute, and write an output file without affecting the kernel.

### Phase 1 — Host cross-toolchain

Use the existing pinned Rust toolchain to produce ARMv6 `no_std` objects. Add PCC or another C compiler only as a host cross-compiler if C modules are required. Keep host and target outputs in separate directories.

**Exit criterion:** host tests produce inspectable ARM ELF32 objects with the expected CPU, ABI, sections, and relocations.

### Phase 2 — Native linker

Implement and test the linker subset against host-generated ARM objects. Add MantOS file and memory adapters only after the object format tests pass on the host.

**Exit criterion:** the linker produces a valid ARM user executable and rejects malformed objects, unsupported relocations, and invalid scripts.

### Phase 3 — PCC port

Port the selected PCC configuration to MantOS, starting with a freestanding reduced subset. Build stage 0 on the host, stage 1 on MantOS, and stage 2 with stage 1. Compare outputs or behavior at the fixed point.

**Exit criterion:** PCC compiles itself on MantOS and produces valid ARMv6 soft-float objects without hosted libc dependencies.

### Phase 4 — Native Rust toolchain evaluation

Evaluate a reduced native `rustc`/LLVM toolchain only after Phases 0–3. Document whether a host standard-library port or compatibility layer is feasible. Do not claim native Rust support based solely on a custom target JSON or a successful cross-build.

**Exit criterion:** a native `rustc` can compile a small `no_std` ARM program on MantOS, with explicit evidence for each required host component. Full Cargo and `std` support remain separate milestones.

### Phase 5 — Integration and validation

Integrate the selected compiler and linker with module loading and the runtime update plan. Test host, Unicorn/QEMU, and native Pi results separately. Physical Pi trials require the existing approval and recovery procedures.

**Exit criterion:** C and Rust module generation, linking, loading, execution, and failure handling have recorded results on each claimed target.

## Validation requirements

- Host frontend, object-format, relocation, and linker tests.
- ARM1176 emulation for generated code and compiler execution where feasible.
- Self-host fixed-point tests for PCC and, if attempted, native Rust.
- Wrong architecture, wrong ABI, malformed ELF, unsupported relocation, and missing runtime tests.
- Native Raspberry Pi results only after stable Ethernet and the approved hardware workflow.
- Explicit separation of host cross-compilation, emulation, QEMU, and physical-board evidence.

## Relationship to other plans

This is a deferred toolchain plan, not a prerequisite for stable Ethernet, the current runtime-module update work, or the existing mrustc demonstration. It should be revisited after the ARM user-mode runtime and storage milestones. The [runtime module update plan](runtime-module-updates.md) remains the authority for AI-controlled module updates and rollback.
