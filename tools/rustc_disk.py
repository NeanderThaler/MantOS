#!/usr/bin/env python3
"""Build a separate PC disk with a program and optional Rust sysroot."""

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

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
        (root / "tools" / "rustc_core.rs", "/hello.rs"),
        (root / "tools" / "rustc_core.args", "/args"),
        (root / "tools" / "rustc_alloc.rs", "/vec.rs"),
        (root / "tools" / "rustc_pair_lib.rs", "/pair.rs"),
        (root / "tools" / "rustc_pair_main.rs", "/main.rs"),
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


def create_disk(root, program, name, output, sysroot=None, linker=None, cargo_probe=None):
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
    if cargo_probe is not None:
        if sysroot is None:
            raise ValueError("Cargo query probe needs --sysroot")
        if not cargo_probe.is_file() or not cargo_probe.stat().st_size:
            raise ValueError(f"missing or empty Cargo query probe: {cargo_probe}")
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
            common = (root / "tools/rustc_core.args").read_text().splitlines()
            common = [flag for flag in common if flag not in ("--emit=obj", "/hello.rs", "-o", "/hello.o")]
            for filename, flags in (
                ("vecargs", ["--emit=obj", "/vec.rs", "-o", "/vec.o"]),
                ("libargs", ["--crate-name=pair", "--crate-type=rlib", "/pair.rs", "-o", "/libpair.rlib"]),
                ("mainargs", ["--extern", "pair=/libpair.rlib", "--emit=obj", "/main.rs", "-o", "/main.o"]),
            ):
                args = Path(temporary) / filename
                args.write_bytes(("\n".join(common + flags) + "\n").encode())
                _copy(image, args, f"/{filename}")
        if linker is not None:
            _copy(image, linker.resolve(), "/bin/ld")
        if cargo_probe is not None:
            _copy(image, cargo_probe.resolve(), "/bin/cargo-probe")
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
    parser.add_argument("--linker", type=Path, help="native single-object linker to install at /bin/ld")
    parser.add_argument("--cargo-probe", type=Path,
                        help="host-built compiler query probe to install at /bin/cargo-probe")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    try:
        create_disk(root, args.program, args.name, args.output, args.sysroot, args.linker,
                    args.cargo_probe)
    except (OSError, ValueError, KeyError, KernelSetError, subprocess.CalledProcessError) as error:
        print(f"rustc_disk: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
