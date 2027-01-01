#!/usr/bin/env python3
"""Build a separate PC disk with a program and optional Rust sysroot."""

import argparse
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import make_disk
from kernel_set import KernelSetError

DISK_SIZE = 512 * 1024 * 1024
TARGET = "x86_64-unknown-mantos"
GUEST_LIB = f"/lib/rustlib/{TARGET}/lib"
REQUIRED_CRATES = ("core", "compiler_builtins")


def _sysroot_inputs(root, sysroot):
    source_dir = Path(sysroot).resolve() / "lib" / "rustlib" / TARGET / "lib"
    if not source_dir.is_dir():
        raise ValueError(f"missing sysroot library directory: {source_dir}")
    libraries = sorted(
        path for path in source_dir.iterdir()
        if path.is_file() and path.suffix in (".rlib", ".rmeta")
    )
    for crate in REQUIRED_CRATES:
        prefix = f"lib{crate}"
        if not any(path.suffix == ".rlib" and
                   (path.name == prefix + ".rlib" or path.name.startswith(prefix + "-"))
                   for path in libraries):
            raise ValueError(f"missing required {crate} rlib in {source_dir}")
    auxiliary = [
        (root / "tools" / "std" / f"{TARGET}.json", f"/{TARGET}.json"),
        (root / "tools" / "rustc" / "rustc_core.rs", "/hello.rs"),
        (root / "tools" / "rustc" / "rustc_core.args", "/args"),
        (root / "tools" / "rustc" / "rustc_alloc.rs", "/vec.rs"),
        (root / "tools" / "rustc" / "rustc_pair_lib.rs", "/pair.rs"),
        (root / "tools" / "rustc" / "rustc_pair_main.rs", "/main.rs"),
        (root / "tools" / "rustc" / "rustc_float_lib.rs", "/floatlib.rs"),
        (root / "tools" / "rustc" / "rustc_float_main.rs", "/floatmain.rs"),
        (root / "tools" / "rustc" / "rustc_float_thread.rs", "/floatthread.rs"),
        (root / "tools" / "rustc" / "rustc_float_thread.asm", "/floatthread.asm"),
    ]
    for source, _ in auxiliary:
        if not source.is_file() or not source.stat().st_size:
            raise ValueError(f"missing or empty input: {source}")
    return libraries, auxiliary


def validate_name(name):
    if re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", name) is None:
        raise ValueError("name must start with a letter or digit and contain only letters, digits, '_' or '-'")


def _copy(image, source, destination):
    subprocess.run(
        ["mcopy", "-i", image, str(source), f"::{destination}"],
        check=True,
        stdin=subprocess.DEVNULL,
    )


def build_runtime(root, sysroot, directory):
    """Package the pinned compiler's startup, unwind and allocator runtime."""
    (directory / "empty.rs").write_text("fn main() {}\n")
    args = subprocess.check_output([
        "rustc", "+nightly-2026-12-01", "-Zunstable-options", "--sysroot", str(sysroot.resolve()),
        "--target", str(root / "tools" / "std" / f"{TARGET}.json"), "-Cpanic=unwind", "-O",
        "-Csave-temps", "-Ccodegen-units=1", "--print", "link-args",
        f"-Clink-arg=-T{root / 'programs/sdk/linker_large.ld'}", "-Clink-arg=--eh-frame-hdr",
        "-Clink-arg=--no-pie", "-Clink-arg=-zmax-page-size=4096", "empty.rs", "-o", "reference",
    ], cwd=directory, text=True)
    libs = [Path(arg) for arg in shlex.split(args) if arg.endswith(".rlib")]
    expected = sysroot.resolve() / GUEST_LIB.lstrip("/")
    if not libs or any(lib.parent != expected for lib in libs):
        raise ValueError("expected target runtime libraries from the staged sysroot")
    shims = []
    for obj in directory.glob("reference.*.rcgu.o"):
        symbols = subprocess.check_output(["nm", "--defined-only", str(obj)], text=True).splitlines()
        if any(line.endswith("___rust_alloc") for line in symbols):
            if not all("___rust_alloc" in line or line.endswith(("___rust_dealloc", "___rust_realloc",
                       "___rust_no_alloc_shim_is_unstable_v2")) for line in symbols):
                raise ValueError("unexpected code in allocator shim")
            shims.append(obj.name)
    if len(shims) != 1:
        raise ValueError("expected one rustc allocator shim")
    commands = ["create runtime.a", f"addmod {shims[0]}"]
    for index, lib in enumerate(libs):
        # GNU ar's MRI input cannot quote arbitrary directory names.
        alias = directory / f"runtime{index}.a"
        alias.symlink_to(lib)
        commands.append(f"addlib {alias.name}")
    subprocess.run(["ar", "-M"], cwd=directory, check=True, text=True,
                   input="\n".join(commands + ["save", "end", ""]))
    return directory / "runtime.a"


def create_disk(root, program, name, output, sysroot=None, linker=None, cargo_probe=None, std=False,
                offline_cargo=None):
    root = Path(root).resolve()
    program = Path(program)
    output = Path(output)
    validate_name(name)
    resolved_output = output.resolve()
    normal_disks = {
        root / "mantoshdd.img",
        root / "target/mantoshdd.img",
        Path("mantoshdd.img").resolve(),
        Path("target/mantoshdd.img").resolve(),
    }
    if resolved_output in {path.resolve() for path in normal_disks}:
        raise ValueError(f"refusing to use the normal disk path {output}")
    if os.path.lexists(output):
        raise ValueError(f"refusing to replace existing image {output}")
    if not program.is_file() or not program.stat().st_size:
        raise ValueError(f"missing or empty program: {program}")
    if linker is not None and (not linker.is_file() or not linker.stat().st_size):
        raise ValueError(f"missing or empty linker: {linker}")
    if std and (sysroot is None or linker is None):
        raise ValueError("--std needs --sysroot and --linker")
    if cargo_probe is not None:
        if sysroot is None:
            raise ValueError("Cargo query probe needs --sysroot")
        if not cargo_probe.is_file() or not cargo_probe.stat().st_size:
            raise ValueError(f"missing or empty Cargo query probe: {cargo_probe}")
    if offline_cargo is not None:
        if sysroot is None or linker is None:
            raise ValueError("--offline-cargo needs --sysroot and --linker")
        if not offline_cargo.is_file() or not offline_cargo.stat().st_size:
            raise ValueError(f"missing or empty offline Cargo: {offline_cargo}")
        project = root / "tools/rustc/offline_cargo_project"
        for relative in ("Cargo.toml", "src/main.rs", "message/Cargo.toml",
                         "message/src/lib.rs", "greeting/Cargo.toml", "greeting/src/lib.rs"):
            if not (project / relative).is_file():
                raise ValueError(f"missing offline Cargo fixture input: {project / relative}")
    sysroot_inputs = _sysroot_inputs(root, sysroot) if sysroot is not None else None

    output = resolved_output
    program = program.resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="rustc-disk-", dir=output.parent) as temporary:
        candidate = Path(temporary) / "disk.img"
        make_disk.make_disk(root, candidate, root / "kernel/x64/kernel64.bin", name, DISK_SIZE)
        image = f"{candidate}@@{make_disk.PARTITION_START * make_disk.SECTOR}"
        if sysroot_inputs is not None:
            libraries, auxiliary = sysroot_inputs
            for folder in ("/lib", "/lib/rustlib", f"/lib/rustlib/{TARGET}", GUEST_LIB):
                subprocess.run(
                    ["mmd", "-D", "s", "-i", image, f"::{folder}"],
                    check=True,
                    stdin=subprocess.DEVNULL,
                )
            for source in libraries:
                _copy(image, source, f"{GUEST_LIB}/{source.name}")
            for source, destination in auxiliary:
                _copy(image, source, destination)
            common = (root / "tools/rustc/rustc_core.args").read_text().splitlines()
            common = [flag for flag in common if flag not in ("--emit=obj", "/hello.rs", "-o", "/hello.o")]
            if std or offline_cargo is not None:
                runtime = build_runtime(root, sysroot, Path(temporary))
                if std:
                    float_object = Path(temporary) / "floatthread.asm.o"
                    subprocess.run(
                        ["nasm", "-f", "elf64", str(root / "tools/rustc/rustc_float_thread.asm"),
                         "-o", str(float_object)],
                        check=True,
                    )
                    subprocess.run(["ar", "rcs", str(runtime), str(float_object)], check=True)
                _copy(image, runtime, "/runtime.a")
            if std:
                _copy(image, root / "tools/rustc/rustc_std.rs", "/stdtest.rs")
                std_flags = [flag for flag in common if flag != "-Cpanic=abort"]
                std_flags.extend(["-Cpanic=unwind", "--emit=obj", "/stdtest.rs", "-o", "/stdtest.o"])
                stdargs = Path(temporary) / "stdargs"
                stdargs.write_bytes(("\n".join(std_flags) + "\n").encode())
                _copy(image, stdargs, "/stdargs")
                float_flags = [
                    "/floatthread.rs" if flag == "/stdtest.rs"
                    else "/floatthread-rust.o" if flag == "/stdtest.o" else flag
                    for flag in std_flags
                ]
                floatargs = Path(temporary) / "floatthreadargs"
                floatargs.write_bytes(("\n".join(float_flags) + "\n").encode())
                _copy(image, floatargs, "/floatthreadargs")
            for filename, flags in (
                ("vecargs", ["--emit=obj", "/vec.rs", "-o", "/vec.o"]),
                ("libargs", ["--crate-name=pair", "--crate-type=rlib", "/pair.rs", "-o", "/libpair.rlib"]),
                ("mainargs", ["--extern", "pair=/libpair.rlib", "--emit=obj", "/main.rs", "-o", "/main.o"]),
                ("floatlibargs", ["--crate-name=floatlib", "--crate-type=rlib", "/floatlib.rs", "-o", "/libfloatlib.rlib"]),
                ("floatmainargs", ["--extern", "floatlib=/libfloatlib.rlib", "--emit=obj", "/floatmain.rs", "-o", "/floatmain.o"]),
            ):
                args = Path(temporary) / filename
                args.write_bytes(("\n".join(common + flags) + "\n").encode())
                _copy(image, args, f"/{filename}")
        if linker is not None:
            _copy(image, linker.resolve(), "/bin/ld")
        if cargo_probe is not None:
            _copy(image, cargo_probe.resolve(), "/bin/cargo-probe")
        if offline_cargo is not None:
            _copy(image, offline_cargo.resolve(), "/bin/cargo")
            project = root / "tools/rustc/offline_cargo_project"
            for directory in ("/project", "/project/src", "/project/message",
                              "/project/message/src", "/project/greeting", "/project/greeting/src"):
                subprocess.run(["mmd", "-D", "s", "-i", image, f"::{directory}"],
                               check=True, stdin=subprocess.DEVNULL)
            for relative in ("Cargo.toml", "src/main.rs", "message/Cargo.toml",
                             "message/src/lib.rs", "greeting/Cargo.toml", "greeting/src/lib.rs"):
                _copy(image, project / relative, f"/project/{relative}")
        _copy(image, program, f"/bin/{name}")
        try:
            os.link(candidate, output)
        except FileExistsError:
            raise ValueError(f"refusing to replace existing image {output}") from None
    print(f"created {output} ({DISK_SIZE} bytes) with /bin/{name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--program", type=Path, required=True)
    parser.add_argument("--name", required=True, help="program name in /bin, for example rustc or probe")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--sysroot", type=Path, help="staged sysroot to add to the guest")
    parser.add_argument("--linker", type=Path, help="native archive linker to install at /bin/ld")
    parser.add_argument("--cargo-probe", type=Path,
                        help="host-built compiler query probe to install at /bin/cargo-probe")
    parser.add_argument("--std", action="store_true", help="stage the unwind runtime and std source")
    parser.add_argument("--offline-cargo", type=Path,
                        help="host-built offline Cargo to install at /bin/cargo with a path-dependency fixture")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    try:
        create_disk(root, args.program, args.name, args.output, args.sysroot, args.linker,
                    args.cargo_probe, args.std, args.offline_cargo)
    except (OSError, ValueError, KeyError, KernelSetError, subprocess.CalledProcessError) as error:
        print(f"rustc_disk: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
