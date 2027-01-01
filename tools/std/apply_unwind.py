#!/usr/bin/env python3
"""Enable Rust's GCC unwinding backend for the MantOS custom targets.

Run after mantos.patch and apply_threads.py.  This generator intentionally does
not edit the shared mantos.patch.  The native static libunwind archive is built
separately by build_unwind.py and supplied to rust-lld by build.sh.
"""

from pathlib import Path
import sys


def replace_once(path: Path, old: str, new: str) -> None:
    text = path.read_text()
    count = text.count(old)
    if count != 1:
        raise RuntimeError(f"{path}: expected one match, found {count}: {old!r}")
    path.write_text(text.replace(old, new, 1))


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("usage: apply_unwind.py LIBRARY_COPY")
    library = Path(sys.argv[1])

    personality = library / "std/src/sys/personality/mod.rs"
    replace_once(
        personality,
        '        all(target_family = "unix", not(target_os = "espidf"), not(target_os = "nuttx")),',
        '        target_os = "mantos",\n'
        '        all(target_family = "unix", not(target_os = "espidf"), not(target_os = "nuttx")),',
    )

    unwind = library / "unwind/src/lib.rs"
    replace_once(
        unwind,
        "        unix,\n        windows,",
        "        unix,\n        target_os = \"mantos\",\n        windows,",
    )
    replace_once(
        unwind,
        "extern crate libc as _;",
        "extern crate libc as _;\n\n"
        "#[cfg(all(target_os = \"mantos\", target_arch = \"x86_64\"))]\n"
        "extern crate unwinding as _;",
    )
    replace_once(
        unwind,
        "#[cfg(target_abi = \"pauthtest\")]",
        "#[cfg(all(target_os = \"mantos\", target_arch = \"arm\"))]\n"
        "#[link(name = \"unwind\", kind = \"static\")]\n"
        "unsafe extern \"C\" {}\n\n"
        "#[cfg(target_abi = \"pauthtest\")]",
    )
    # The x86-64 pure-Rust backend is used instead of GCC's SSE-heavy C++
    # libunwind.  Its default x86-64 exception layout has six private words;
    # MantOS uses Rust's Itanium layout with exactly two private words.
    arch = library / "vendor/unwinding-0.2.10/src/arch.rs"
    replace_once(
        arch,
        "        pub const UNWIND_PRIVATE_DATA_SIZE: usize = 6;",
        "        #[cfg(target_os = \"mantos\")]\n"
        "        pub const UNWIND_PRIVATE_DATA_SIZE: usize = 2;\n"
        "        #[cfg(not(target_os = \"mantos\"))]\n"
        "        pub const UNWIND_PRIVATE_DATA_SIZE: usize = 6;",
    )
    x86_arch = library / "vendor/unwinding-0.2.10/src/unwinder/arch/x86_64.rs"
    text = x86_arch.read_text()
    # Cleanup during unwinding can change FP control state.  Keep the upstream
    # save/restore instructions so the landing pad gets the original values.
    for instruction in (
        "            stmxcsr [rsp + 0x88]\n",
        "            fnstcw [rsp + 0x90]\n",
        "            ldmxcsr [rdi + 0x88]\n",
        "            fldcw [rdi + 0x90]\n",
    ):
        if text.count(instruction) != 1:
            raise RuntimeError(f"{x86_arch}: missing instruction {instruction!r}")

    manifest = library / "unwind/Cargo.toml"
    replace_once(
        manifest,
        'unwinding = { version = "0.2.7",',
        'unwinding = { path = "../vendor/unwinding-0.2.10",',
    )
    text = manifest.read_text()
    dependency = '''\n[target.'cfg(all(target_os = "mantos", target_arch = "x86_64"))'.dependencies]\nunwinding = { path = "../vendor/unwinding-0.2.10", features = ["rustc-dep-of-std", "unwinder", "fde-static"], default-features = false }\n'''
    if 'target_os = "mantos"' not in text:
        manifest.write_text(text + dependency)

    panic = library / "panic_unwind/src/lib.rs"
    replace_once(
        panic,
        '        all(target_family = "unix", not(any(target_os = "espidf", target_os = "nuttx"))),',
        '        target_os = "mantos",\n'
        '        all(target_family = "unix", not(any(target_os = "espidf", target_os = "nuttx"))),',
    )

    pal = library / "std/src/sys/pal/mantos/mod.rs"
    text = pal.read_text()
    if "MANTOS_UNWIND_ABORT" not in text:
        pal.write_text(text + r'''

// LLVM's freestanding unwinder uses abort only on malformed unwind data.
// Keep the existing MantOS process exit behavior and provide the C ABI symbol.
#[unsafe(no_mangle)]
pub extern "C" fn abort() -> ! {
    abort_internal()
}
// MANTOS_UNWIND_ABORT
''')

    print(f"enabled MantOS unwinding in {library}")


if __name__ == "__main__":
    main()
