#!/usr/bin/env python3
"""Build LLVM's freestanding libunwind for a MantOS std target.

The Rust toolchain contains the LLVM sources but not a target libunwind.  This
script deliberately builds only the small, heap-free static subset needed by
Rust's GCC personality routine.  No C++ runtime or operating-system loader is
used.  Set MANTOS_UNWIND_TOOLCHAIN to an extracted cross-compiler root when the
host does not provide the compilers.
"""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys


NIGHTLY = "nightly-2026-12-01"


def rust_sysroot() -> Path:
    configured = os.environ.get("MANTOS_RUST_SYSROOT")
    if configured:
        return Path(configured)
    return Path(
        subprocess.check_output(
            [os.environ.get("RUSTC", str(Path.home() / ".cargo/bin/rustc")),
             f"+{NIGHTLY}", "--print", "sysroot"],
            text=True,
        ).strip()
    )


def toolchain_root() -> Path:
    return Path(os.environ.get(
        "MANTOS_UNWIND_TOOLCHAIN",
        str(Path.home() / ".cache/mantos-qa/unwind-toolchain/root"),
    ))


def cxx_version(base: Path) -> str:
    versions = [path for path in base.iterdir()
                if path.is_dir() and path.name.split(".")[0].isdigit()]
    if not versions:
        raise RuntimeError(f"no C++ standard-library version found below {base}")
    version = max(versions, key=lambda path: tuple(
        (0, int(part)) if part.isdigit() else (1, part)
        for part in path.name.replace("-", ".").split(".")
    ))
    return version.name


def compilers(target: str, root: Path) -> tuple[list[str], list[str], list[str]]:
    if target == "x86_64-unknown-mantos":
        cxx = os.environ.get("MANTOS_X86_64_CXX")
        cc = os.environ.get("MANTOS_X86_64_CC")
        if not cxx:
            cxx = shutil.which("g++") or shutil.which("i686-linux-gnu-g++")
        if not cc:
            cc = shutil.which("gcc") or shutil.which("i686-linux-gnu-gcc")
        if not cxx or not cc:
            raise RuntimeError("an x86-64 C++ compiler is required")
        prefix = [
            "-m64", "-msoft-float"
        ]
        version = cxx_version(root / "usr/include/c++")
        includes = [
            root / "usr/include/c++" / version,
            root / "usr/include/x86_64-linux-gnu/c++" / version,
            root / "usr/include/c++" / version / "backward",
            root / "usr/include",
            root / "usr/include/x86_64-linux-gnu",
        ]
        return [cxx, *prefix], [cc, *prefix], [str(p) for p in includes]

    cxx = os.environ.get("MANTOS_ARM_CXX")
    cc = os.environ.get("MANTOS_ARM_CC")
    if not cxx:
        candidate = root / "usr/bin/arm-linux-gnueabi-g++-15"
        cxx = str(candidate) if candidate.is_file() else shutil.which("arm-linux-gnueabi-g++")
    if not cc:
        candidate = root / "usr/bin/arm-linux-gnueabi-gcc-15"
        cc = str(candidate) if candidate.is_file() else shutil.which("arm-linux-gnueabi-gcc")
    if not cxx or not cc:
        raise RuntimeError(
            "an ARMv6 soft-float C++ compiler is required; set MANTOS_ARM_CXX/MANTOS_ARM_CC"
        )
    prefix = ["-march=armv6", "-mfloat-abi=soft", "-marm"]
    cxx_include = root / "usr/arm-linux-gnueabi/include/c++"
    version = cxx_version(cxx_include)
    includes = [
        cxx_include / version,
        cxx_include / version / "arm-linux-gnueabi",
        cxx_include / version / "backward",
        root / "usr/arm-linux-gnueabi/include",
    ]
    return [cxx, *prefix], [cc, *prefix], [str(p) for p in includes]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=["x86_64-unknown-mantos", "armv6-unknown-mantos"])
    parser.add_argument("output", type=Path)
    parser.add_argument("--toolchain-root", type=Path, default=toolchain_root())
    args = parser.parse_args()

    sysroot = rust_sysroot()
    llvm = sysroot / "lib/rustlib/src/rust/src/llvm-project/libunwind"
    if not (llvm / "src/libunwind.cpp").is_file():
        raise RuntimeError(f"LLVM libunwind sources are missing below {llvm}")
    cxx, cc, includes = compilers(args.target, args.toolchain_root)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    here = Path(__file__).resolve().parent
    common = [
        "-O2", "-ffreestanding", "-fno-stack-protector", "-fno-pic", "-fno-pie",
        "-DNDEBUG", "-D_LIBUNWIND_IS_BAREMETAL", "-D_LIBUNWIND_IS_NATIVE_ONLY",
        "-D_LIBUNWIND_NO_HEAP", f"-I{here / 'unwind_include'}",
        *[f"-isystem={p}" for p in includes],
        f"-I{llvm / 'include'}", f"-I{llvm / 'src'}",
    ]
    cxx_common = [
        "-std=c++17", "-fno-exceptions", "-fno-rtti", "-fno-threadsafe-statics",
        "-fno-use-cxa-atexit", *common,
    ]
    if args.target == "armv6-unknown-mantos":
        # Keep callee-saved registers in the native unwinder's own EHABI frames.
        # With -fno-exceptions, _Unwind_Resume can use r4 without saving it even
        # though the unwinder must restore it when resuming a landing pad.
        cxx_common = ["-fexceptions" if flag == "-fno-exceptions" else flag
                      for flag in cxx_common]
        cxx_common.append("-funwind-tables")
    c_common = ["-std=c99", *common]

    ehabi_source = llvm / "src/Unwind-EHABI.cpp"

    environment = os.environ.copy()
    host_libraries = args.toolchain_root / "usr/lib/x86_64-linux-gnu"
    if host_libraries.is_dir():
        environment["LD_LIBRARY_PATH"] = os.pathsep.join(filter(None, [
            str(host_libraries), environment.get("LD_LIBRARY_PATH", "")
        ]))

    def compile(compiler: list[str], source: Path, name: str, cxx_flags: bool) -> Path:
        destination = output / name
        flags = cxx_common if cxx_flags else [*c_common, "-fexceptions"]
        command = [*compiler, *flags, "-c", str(source), "-o", str(destination)]
        print(" ".join(command), flush=True)
        subprocess.run(command, check=True, env=environment)
        return destination

    objects = [compile(cxx, llvm / "src/libunwind.cpp", "libunwind.o", True)]
    if args.target == "armv6-unknown-mantos":
        objects.append(compile(cxx, ehabi_source, "Unwind-EHABI.o", True))
    for name in ("UnwindLevel1.c", "UnwindLevel1-gcc-ext.c"):
        objects.append(compile(cc, llvm / "src" / name, name + ".o", False))
    for name in ("UnwindRegistersSave.S", "UnwindRegistersRestore.S"):
        objects.append(compile(cc, llvm / "src" / name, name + ".o", False))
    objects.append(compile(cc, here / "unwind_pthread.c", "unwind_pthread.o", False))

    archive = output / "libunwind.a"
    ar = os.environ.get("AR") or (
        str(args.toolchain_root / "usr/bin/arm-linux-gnueabi-ar")
        if args.target == "armv6-unknown-mantos"
        and (args.toolchain_root / "usr/bin/arm-linux-gnueabi-ar").is_file()
        else shutil.which("ar") or "ar"
    )
    subprocess.run([ar, "rcs", str(archive), *map(str, objects)], check=True, env=environment)
    print(archive)


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, subprocess.CalledProcessError) as error:
        print(f"build_unwind.py: {error}", file=sys.stderr)
        raise SystemExit(1)
