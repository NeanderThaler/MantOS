# Rustc on MantOS: static build and routes

## PC bootstrap for #51

The PC now streams static `ET_EXEC` files and supports [large images](../kernel/x64/src/process/range.rs) up to 128 MiB. This is an image limit, not a RAM budget. The 2024 Linux compiler below is not a MantOS executable. Use a separate 512 MiB FAT image and 512 MiB of guest RAM for compiler experiments.

From a Linux build copy with the normal PC prerequisites, run `make -j3 copystuff` and [build std](std.md) with the pinned nightly first. Use the same `MANTOS_STD_WORK` as the std build. Stage from a fresh target release directory, not host artifacts. The target sysroot includes the matching `.rmeta` files because this Cargo build leaves metadata stubs in its archives.

```bash
work=${MANTOS_STD_WORK:-/tmp/mantos-std-build}
target=x86_64-unknown-mantos
python3 tools/rustc/rustc_sysroot.py --deps "$work/target/$target/$target/release" --output target/sysroot
rustc +nightly-2026-12-01 -Zunstable-options --target "tools/std/$target.json" \
    --sysroot target/sysroot --edition 2021 -O -Clink-arg=-Tprograms/sdk/linker_large.ld \
    -Clink-arg=--eh-frame-hdr -Clink-arg=--no-pie -Clink-arg=-zmax-page-size=4096 \
    tools/rustc/rustc_probe.rs -o target/probe
python3 tools/rustc/rustc_disk.py --program target/probe --name probe --output target/probe.img
flock /tmp/mantos-heavy.lock python3 tools/rustc/rustc_qemu.py --disk target/probe.img --name probe
```

Use new output paths when repeating. The [probe](../tools/rustc/rustc_probe.rs) checks arguments, thread-local storage, thread completion, reading its own ELF header, `current_exe` and `canonicalize`. It requires the MantOS paths to succeed rather than accepting `unsupported`. `compiler startup probe ok` is **not** a compiler version.

### Native driver: `rustc --version`

The [build script](../tools/rustc/check_native_rustc.sh) downloads the matching compiler source at `75a3786afbc93bbddf2c0259033b63957b45ace1` and uses the patched standard library in `MANTOS_STD_CACHE`. Without `build` it runs only `cargo check`. The driver build is independent of the standalone probe. Use a Linux checkout without spaces in its path.

```bash
CARGO_BUILD_JOBS=3 bash tools/rustc/check_native_rustc.sh build
python3 tools/rustc/rustc_disk.py --program target/rustc-check/x86_64-unknown-mantos/release/rustc-main \
    --name rustc --output target/rustc.img
flock /tmp/mantos-heavy.lock python3 tools/rustc/rustc_qemu.py --name rustc --disk target/rustc.img
```

On 2026-12-29 the 90,118,536-byte static driver ran `/bin/rustc --version` inside MantOS PC QEMU, printed `rustc 1.102.0-nightly` and returned to `msh`. The checker runs on a snapshot with networking disabled. This is not evidence of compiling programs inside MantOS or of a hardware run.

The driver uses buffered files, scalar source scanning and hashing, and the x86 `rdrand` backend for `getrandom` (requires hardware support when called). It uses the installed `/bin/rustc` location for static driver discovery. POSIX Ctrl+C handling is omitted and dynamic plugin loading returns an error. `rustc_metadata` is built without optimization because LLVM 23 crashed at `-O1`. The `build` mode is version-only. The `clif` mode below links the backend.

### Cargo compiler queries

The static driver registers `x86_64-unknown-mantos` as its built-in host target. This lets Cargo's
implicit host queries run without `-Zunstable-options`; explicit JSON target queries still use the
existing unstable option. Build [the query probe](../tools/rustc/rustc_cargo_probe.rs) with the matching
pinned compiler and sysroot, then stage it on the disposable compiler image:

```bash
rustc +nightly-2026-12-01 -Zunstable-options --target tools/std/x86_64-unknown-mantos.json \
    --sysroot target/sysroot --edition 2021 -O \
    -Clink-arg=-Tprograms/sdk/linker_large.ld -Clink-arg=--eh-frame-hdr \
    -Clink-arg=--no-pie -Clink-arg=-zmax-page-size=4096 \
    tools/rustc/rustc_cargo_probe.rs -o target/cargo-probe
python3 tools/rustc/rustc_disk.py --program target/rustc-check/x86_64-unknown-mantos/release/rustc-main \
    --name rustc --sysroot target/sysroot --linker target/ld \
    --cargo-probe target/cargo-probe --output target/core.img
flock /tmp/mantos-heavy.lock python3 tools/rustc/rustc_qemu.py --disk target/core.img --name rustc \
    --cargo-queries
```

The probe checks `rustc -vV` and the implicit and explicit target queries used by Cargo. It does not
run Cargo, build a project, or establish general std/Cargo compatibility.

### Static Cranelift and the single-object check

Use a fresh sysroot staged as above, built with the current MantOS `std` patch. The compiler uses `env::split_paths`, a temporary directory and `fs::copy` when handling the final object. The adapter splits and joins byte paths with `:`, defaults to `/tmp` and copies file contents without POSIX permission handling.

```bash
CARGO_BUILD_JOBS=3 bash tools/rustc/check_native_rustc.sh clif
rustc +nightly-2026-12-01 -Zunstable-options --target tools/std/x86_64-unknown-mantos.json \
    --sysroot target/sysroot --edition 2021 -O -Clink-arg=-Tprograms/sdk/linker_large.ld \
    -Clink-arg=--eh-frame-hdr -Clink-arg=--no-pie -Clink-arg=-zmax-page-size=4096 \
    tools/rustc/rustc_link.rs -o target/ld
python3 tools/rustc/rustc_disk.py --program target/rustc-check/x86_64-unknown-mantos/release/rustc-main \
    --name rustc --sysroot target/sysroot --linker target/ld --std --output target/core.img
flock /tmp/mantos-heavy.lock python3 tools/rustc/rustc_qemu.py --disk target/core.img --name rustc --core --alloc --pair --std
```

The [disk builder](../tools/rustc/rustc_disk.py) installs the [source](../tools/rustc/rustc_core.rs), [response file](../tools/rustc/rustc_core.args), target JSON, sysroot, native compiler and [linker](../tools/rustc/rustc_link.rs). The object and executable must be produced inside the guest. In `msh` the commands are:

```text
/bin/rustc @/args
/bin/ld /hello.o /answer
/answer
```

The expected result is `Program ended with status 42`. The linker accepts a single self-contained x86-64 ELF object with a returning `_start` function, adds a MantOS exit syscall and separates code and writable data. It can search simple Rust archives but does not replace `rust-lld`. The PC target uses the x86-64 SSE2 ABI consistently in the target JSON, the pinned rustc target, and the rebuilt standard libraries. The test is integer-only; floating-point compatibility is checked separately by `--float`.

### Bounded allocation check

`--alloc` runs `/bin/rustc @/vecargs`, `/bin/ld /vec.o /vector` and `/vector` on the same snapshot. The [example](../tools/rustc/rustc_alloc.rs) grows a `Vec<u64>` in a 4096-byte single-threaded arena, checks all 32 values and returns 73. The linker resolves the object's GOTPCREL references through a read-only table. This object needs no external symbols. This example does not require archive resolution.

The PC QEMU check returned 42 and 73 respectively. These checks do not establish general ABI compatibility, a reclaiming heap or the ability to link arbitrary `alloc` or `std` programs.

### Two crates in the guest

Use `--pair` on a newly built compiler disk. The checker compiles the [library](../tools/rustc/rustc_pair_lib.rs) and [caller](../tools/rustc/rustc_pair_main.rs) separately, links the caller against the archive, then runs it:

```text
/bin/rustc @/libargs
/bin/rustc @/mainargs
/bin/ld /main.o /paired /libpair.rlib
/paired
```

PC QEMU returned 87. The caller has an undefined `pair_add` reference and the library provides its definition. The [archive reader](../tools/rustc/rustc_archive.rs) and linker select members needed by global references, including transitive dependencies. This does not establish general `std` linking or Cargo support.

### Floating-point ABI check

Use `--float` on a newly built compiler disk. The checker compiles the
[floating-point library](../tools/rustc/rustc_float_lib.rs) and [caller](../tools/rustc/rustc_float_main.rs)
separately with the same target, links them, and runs the result:

```text
/bin/rustc @/floatlibargs
/bin/rustc @/floatmainargs
/bin/ld /floatmain.o /floatapp /libfloatlib.rlib
/floatapp
```

The expected result is `Program ended with status 91`. The library performs `f64` addition and
`f32` multiplication across a crate boundary. This checks SSE2 code generation and ABI agreement.

With `--std --float-thread`, the checker also compiles and links
[the threaded probe](../tools/rustc/rustc_float_thread.rs). Parent and child threads keep different
values in XMM0 across syscall 16 (`SYS_YIELD`) and verify them after the switch. Each thread also
changes `MXCSR` and the x87 control word in a destructor during `catch_unwind`; the probe verifies
that unwinding restores its original FP control state. A small NASM helper performs the syscall and
FP control accesses because Cranelift’s global-assembly path is unsupported on MantOS. The expected
output is `float thread ok`. The x86-64 kernel enables FXSR and saves/restores a per-thread
512-byte FX area at context switches and first thread entry. This tests register preservation;
it does not establish general SIMD or physical-hardware support.

### Bounded standard library check

`--std` on the disk builder uses the matching pinned host compiler and an empty `main` to discover the unwind runtime dependencies and allocator shim. GNU `nm` checks the shim symbols. GNU `ar` packages the shim and selected target libraries into `/runtime.a`; the empty application and its objects are not installed. The [application](../tools/rustc/rustc_std.rs) is supplied as source only. Omit `--std` from both commands to skip this fixture.

In PC QEMU `--std` runs:

```text
/bin/rustc @/stdargs
/bin/ld /stdtest.o /stdapp /runtime.a
/stdapp
native std ok
```

The guest compiles with `-Cpanic=unwind`, links the runtime's `_start` directly and returns to the shell. Archive extraction handles weak symbols and the linker emits a GNU unwind lookup header. This checks normal startup and output only; it does not check panic recovery, Cargo or a general-purpose linker.

### Bounded offline Cargo check

Build the [offline Cargo implementation](../tools/rustc/rustc_offline_cargo.rs) with the same pinned target and static linker used above, then pass it to the disk builder. For example, using the existing `target/ld` and compiler paths:

```bash
rustc +nightly-2026-12-01 -Zunstable-options --target tools/std/x86_64-unknown-mantos.json \
    --sysroot target/sysroot --edition 2021 -O \
    -Clink-arg=-Tprograms/sdk/linker_large.ld -Clink-arg=--eh-frame-hdr \
    -Clink-arg=--no-pie -Clink-arg=-zmax-page-size=4096 \
    tools/rustc/rustc_offline_cargo.rs -o target/cargo-offline
python3 tools/rustc/rustc_disk.py --program target/rustc-check/x86_64-unknown-mantos/release/rustc-main \
    --name rustc --sysroot target/sysroot --linker target/ld --std \
    --offline-cargo target/cargo-offline --output target/offline-cargo.img
flock /tmp/mantos-heavy.lock python3 tools/rustc/rustc_qemu.py \
    --disk target/offline-cargo.img --name rustc --offline-cargo
```

`--offline-cargo` installs the implementation as `/bin/cargo`, together with the three-crate [path-dependency fixture](../tools/rustc/offline_cargo_project/Cargo.toml). This implementation intentionally supports only local path dependencies and a binary target. It does not implement registry or Git resolution, workspaces, build scripts, procedural macros, or network access. Registry and Git dependencies are rejected rather than downloaded.

The QEMU check runs:

```text
/bin/cargo build --offline --manifest-path /project/Cargo.toml
/project/target/debug/cargo-probe
```

The fixture has a root crate, `message`, and `greeting`; the expected output is `Hello, MantOS!`. This checks recursive local path dependency compilation and linking, not general Cargo compatibility.

`python3 tools/rustc/rustc_abi_check.py OBJECT_OR_EXECUTABLE` scans executable ranges using GNU objdump. A clean scan is not proof of ABI compatibility. Linear decoding can misinterpret embedded data: the allocation executable flagged a possible x87 instruction and undecodable bytes and needs further inspection.

## Historical Linux study: scope and evidence

Issue [#50](https://github.com/NeanderThaler/MantOS/issues/50) asked how to run rustc inside MantOS. At the time, MantOS loaded static, fixed-address `ET_EXEC` files, rejected dynamic loading, and limited a PC image to 256 KiB. The measurements and gaps below describe that Linux/WSL study, not current MantOS.

Facts, measurements and estimates are labelled separately. The stock nightly has separate `rustc_driver` and Cranelift shared objects and uses `dlopen` ([driver manifest](https://github.com/rust-lang/rust/blob/7e1da703d5746375a7ec01669c778dc0e2246c35/compiler/rustc_driver/Cargo.toml), [backend loader](https://github.com/rust-lang/rust/blob/7e1da703d5746375a7ec01669c778dc0e2246c35/compiler/rustc_interface/src/util.rs)).

[bjorn3's pinned WebAssembly work](https://github.com/bjorn3/rust/commit/29fc7ad5e5af675b0d1746dcf4bbe45701d70461) adds `lib` beside `dylib`, links Cranelift through a feature, and supplies a non-Unix loading error ([main patch](https://github.com/bjorn3/rust/commit/295aca58b83a.patch), 22 files, +325/-21). Its synchronous-Cranelift patch is [+13/-13](https://github.com/bjorn3/rust/commit/8a78561a6feb.patch). This proves a single-program Wasm design, not a native static build by itself.

Redox built Cargo Hello World inside the OS in [July 2024](https://www.redox-os.org/news/this-month-240731/) and reports working rustc/Cargo in [January 2026](https://www.redox-os.org/news/this-month-260131/). Its [dynamic loader](https://www.redox-os.org/news/02_rsoc2024_dynamic_linker/) handles `PT_INTERP`, `PT_LOAD`, relocations and lazy binding. No comparable self-hosted rustc demonstration was found for [SerenityOS](https://github.com/SerenityOS/serenity/tree/master/Toolchain), [Managarm](https://doc.rust-lang.org/beta/rustc/platform-support/managarm.html), or [Hermit](https://dev-doc.rust-lang.org/rustc/platform-support/hermit.html).

`rust-lld` previously linked a MantOS hello into an accepted static `ET_EXEC` and it ran in QEMU. Wild linked after line-ending normalization but placed its first segment below MantOS's image range. External procedural macros still need a loader, Wasm runtime or IPC service; built-in macros and `macro_rules!` do not.

## Build results

- The first per-target bootstrap used GNU `llvm,cranelift`, musl `cranelift`, `build=gnu`, `host=musl`, and stage 2. It found CI LLVM commit `08273780d84816d85f002f4385c342fc7eaba58b`, but the old `rust-dev` artifact returned HTTP 404. Alternate CI/static URLs also returned 404; system LLVM installation required unavailable root permission.
- Direct Cargo attempt 1 failed in `rustc_interface` because `RUSTC_INSTALL_BINDIR` was undefined. Attempt 2 added it and linked a static PIE, but compilation panicked in `filesearch.rs` with `dladdr failed`. An experimental `current_exe()` fallback fixed that lookup.
- The next test reached metadata loading and rejected the dated nightly sysroot with E0514: `aa067fb98` versus pinned `29fc7ad5e5af`. Building pinned `core` directly with Cranelift also failed on the unrecognized `simd_from_exposed_addr` intrinsic.
- A second worktree pinned upstream `79424056b05eaa9563d16dfab9b9a0c8f033f220`, which has a matching rustup sysroot. Compatible bjorn3 driver/Cranelift hunks, synchronous codegen, and the `current_exe()` fallback were applied. Direct release Cargo with target musl and feature `cranelift` finished in **14m39s**.
- The resulting static PIE was 91,889,960 bytes unstripped. A second link with `-C relocation-model=static -C link-arg=-no-pie` produced a statically linked `ET_EXEC`; `strip --strip-all` produced **68,597,504 bytes**. `file` and `ldd` confirmed a static executable, and `--version` matched the April 13 nightly sysroot.
- The original desktop build failed in Cranelift while assembling inline `int 0x80`; an explicit `-Zcodegen-backend=cranelift` retry failed identically. Hello and alloc succeeded. External SDK tests below show two assembly alternatives that compile and link desktop.

## Measurements with the static `ET_EXEC` compiler

Each timed command invoked rustc directly, without Cargo or a linker, using `-Zthreads=1 -Ccodegen-units=1` and the matching April 13 sysroot. File bytes are distinct successfully opened regular files still present at the end, including outputs; they are not bytes transferred. Thread/process values are creation calls, not simultaneous objects.

| Program / result | Peak RSS KiB | Wall s | Files / bytes | Open calls | Thread / process calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| hello / object produced | 84,396 | 0.06 | 7 / 51,750,294 | 15 | 2 / 0 |
| alloc / object produced | 100,252 | 0.32 | 9 / 57,706,913 | 17 | 2 / 0 |
| desktop / inline-asm failure | 133,612 | 1.26 | 21 / 52,120,187 | 28 | 4 / 1 |

With `clone` and `clone3` refused from the third call onward, both hello and alloc still produced objects. The first two calls are required at startup: one `ctrlc` helper thread and one rustc compilation thread. Refusing all calls fails first in `ctrlc`, then in `rustc_interface`; `-Zthreads=1` does not remove those two threads.

## Linux calls needed by option C

The three `ET_EXEC` traces contain **41 distinct calls and 28,071 calls total**. Labels: **exists** means a MantOS call is sufficient; **small** means an adapter or limited extension; **large** means a substantial subsystem. This is an estimate of work, not a claim that the compatibility layer is implemented.

| Call | Count | What MantOS needs |
| --- | ---: | --- |
| mmap | 8,965 | **large**: general/file mappings; call 49 covers only anonymous pages |
| munmap | 8,919 | **small**: adapt complete anonymous ranges to call 50 |
| madvise | 8,741 | **small**: observed `MADV_FREE` is only a hint |
| write | 438 | **small**: descriptor/console adapter over calls 1/22/13 |
| readlink | 231 | **small**: `/proc/self/exe` and required symlink subset |
| stat | 86 | **small**: metadata adapter over calls 5/12 |
| fcntl | 76 | **small**: descriptor-flag adapter |
| read | 68 | **small**: descriptor adapter over calls 4/55 |
| close | 65 | **small**: descriptor table and close operation |
| brk | 58 | **small**: heap adapter over calls 49/50 |
| open | 57 | **small**: path-to-descriptor adapter over file calls |
| fstat | 48 | **small**: metadata adapter |
| rt_sigprocmask | 47 | **large**: POSIX signal-mask ABI |
| ioctl | 37 | **small**: observed `TIOCGWINSZ` via call 52 |
| sigaltstack | 32 | **large**: alternate signal stacks |
| rt_sigaction | 30 | **large**: signal handlers and ABI |
| getdents64 | 24 | **small**: directory iterator over call 3 |
| mprotect | 20 | **small**: page-permission update |
| futex | 17 | **large**: synchronization primitive |
| getcwd | 11 | **small**: path adapter |
| pipe2 | 10 | **large**: milestone-4 pipes and descriptors |
| mremap | 10 | **large**: move/resize mappings |
| clone | 9 | **large**: user threads and process creation |
| prctl | 8 | **small**: observed `PR_SET_NAME` adapter |
| getrandom | 7 | **exists**: call 69 |
| lstat | 7 | **small**: metadata adapter |
| unlinkat | 6 | **small**: delete adapter; directory removal is needed |
| execve | 4 | **small** for observed spawn/wait use; general exec is larger |
| arch_prctl | 4 | **large**: TLS and CPU state |
| set_tid_address | 4 | **small**: TID bookkeeping after threads exist |
| poll | 4 | **small**: event-wait adapter over call 53 |
| getpid | 4 | **exists**: call 17 |
| copy_file_range | 4 | **small**: read/write loop; no zero-copy needed |
| exit | 4 | **exists**: call 0 |
| exit_group | 4 | **small**: process exit after threads exist |
| mkdir | 3 | **exists**: call 68 |
| openat | 3 | **small**: path-to-descriptor adapter |
| fchmod | 2 | **small**: metadata-permission adapter |
| unlink | 2 | **exists**: call 66 |
| dup2 | 1 | **small**: descriptor duplication |
| wait4 | 1 | **small**: adapter over call 15 |

FreeBSD's [Linuxulator](https://wiki.freebsd.org/Linuxulator) and [gVisor](https://gvisor.dev/docs/) show that this is a real compatibility layer, not a few trivial calls. Their scale does not make a MantOS implementation small.

## How to repeat it

- Commit `79424056b05eaa9563d16dfab9b9a0c8f033f220`; patch `tools/rustc/rustc-static.patch` is **595 lines in 12 files**.
- The patch links Cranelift statically, makes code generation synchronous, and uses `current_exe()` for sysroot lookup.
- `tools/rustc/build_static_rustc.sh` fetches the source, sets the environment, builds musl `ET_EXEC`, strips it, and checks hello/alloc.
- Verified from an empty directory in **12m25s**; output was 68,679,424 bytes with SHA-256 `131ba8bfd57483fed1b5fff2d017715914078a632810374267ed86071517a748` (the delivered binary).
- The repeatable files are in `~/rustc-study/static`; its README has 10 lines. The measurement table above refers to the first static build; this run proves repeatability.

## Desktop assembly test

The refused form is the SDK's `#[inline] asm!("int 0x80", ...)` syscall wrappers, inlined into desktop.
With a copy outside the repository, C-callable stubs added to `entry.asm` compiled and linked desktop.
A `global_asm!` version also compiled and linked after using one SDK copy, so either avoids the inline-asm obstacle. Both variants also produced desktop objects with the final repeat-built compiler.

## Options

| Way | Needs from MantOS | Main risk | Rough work (estimate) |
| --- | --- | --- | --- |
| **A: own MantOS-target build, static** | Milestone-4 `std`; MantOS target specification; static driver/Cranelift; no Linux syscall shim | `std` is a prerequisite; Cranelift inline assembly needs work | Very large, but aligned with milestone 4 |
| **B: same build with a loader** | A plus PIE/shared objects, `PT_INTERP`/`PT_LOAD`, relocations, `dlopen` and TLS | A loader does not make a Linux program's syscalls work; dominated by A | Very large |
| **C: static musl build on Linux plus Linux-call layer** | Static `ET_EXEC` rustc, matching sysroot files, and the 41-call ABI above | Not a small shim: memory, threads, signals, pipes and process execution are large subsets; original inline assembly needs a workaround | Large compatibility project; hello smoke test is cheap |

## Recommendation

**Choose A after milestone 4: build rustc for a MantOS target in static form.** Do not choose stock rustc plus a loader: that solves libraries but not Linux syscalls. B is dominated by A because a static MantOS build needs no loader. C is a bounded fallback experiment, not the recommended main route, because its compatibility layer contains large subsystems.

The first cheap proof/kill step for A is to build only milestone-4 `core` and `alloc` for `x86_64-unknown-none`, link the existing hello with `rust-lld`, and run it in QEMU. This tests the prerequisite and supplies the sysroot needed for a later native rustc; if it fails, A is blocked. A separate optional C smoke test can run the static `ET_EXEC` compiler's `--version` and hello under a minimal shim before committing to the full ABI.

## Remaining gaps and open questions

- Milestone 4 explicitly includes `alloc`, `std`, large programs, open files, threads, pipes, time and random numbers ([roadmap.md](roadmap.md)); those are prerequisites for A, not completed features.
- The static compiler is 68.6 MB stripped, far above the current 256 KiB image buffer. A larger static-image loader and enough physical/page-table memory are required even without dynamic loading.
- General `mmap`/`mremap`, descriptor files, directory metadata, TLS, signals, futexes, pipes and user threads remain unimplemented. The measured peaks were 84,396ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Å“133,612 KiB.
- The original desktop inline assembly fails in Cranelift; external `entry.asm` and `global_asm!` variants compiled and linked successfully. A full native MantOS rustc build and a complete Linux compatibility layer were not built or measured here.
- External procedural macros need a loader, Wasm runtime or IPC service; the first milestone should avoid them.