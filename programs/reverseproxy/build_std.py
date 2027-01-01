#!/usr/bin/env python3
"""Build reverseproxy with the repository's MantOS Rust standard library."""

import argparse
import fcntl
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


NIGHTLY = "nightly-2026-12-01"
TARGETS = ("x86_64-unknown-mantos", "armv6-unknown-mantos")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    cache = Path(os.environ.get("MANTOS_STD_CACHE", Path.home() / ".cache/mantos-qa/std"))
    work = Path(os.environ.get("MANTOS_STD_WORK", "/tmp/mantos-std-build"))
    lock = Path(os.environ.get("MANTOS_STD_LOCK", str(work) + ".lock"))
    required = (
        cache / "library/std/src/sys/mantos.rs",
        cache / (args.target + ".json"),
        cache / "linker_large.ld",
        cache / "linker_arm_large.ld",
    )
    if args.target == "armv6-unknown-mantos":
        required += (cache / "unwind/armv6-unknown-mantos/libunwind.a",)
    if not all(path.is_file() for path in required):
        environment = os.environ.copy()
        if args.target == "x86_64-unknown-mantos":
            environment["MANTOS_STD_SKIP_ARM"] = "1"
        subprocess.run(["bash", str(root / "tools/std/build.sh")], check=True, env=environment)
    if not all(path.is_file() for path in required):
        raise SystemExit("MantOS std cache is incomplete: " + str(cache))

    lock.parent.mkdir(parents=True, exist_ok=True)
    with lock.open("a+") as lock_file:
        fcntl.flock(lock_file, fcntl.LOCK_EX)
        temporary = Path(tempfile.mkdtemp(prefix="reverseproxy-std-"))
        try:
            library = temporary / "library"
            shutil.copytree(cache / "library", library)
            target_json = temporary / (args.target + ".json")
            shutil.copy2(cache / target_json.name, target_json)
            shutil.copy2(cache / "linker_large.ld", temporary / "linker_large.ld")
            shutil.copy2(cache / "linker_arm_large.ld", temporary / "linker_arm_large.ld")
            flags = [
                f"--remap-path-prefix={temporary}=/usr/src/mantos-std",
                "--remap-path-scope=all",
                "-Clink-arg=-zmax-page-size=4096",
                "--cfg",
                'getrandom_backend="custom"',
                "--cfg",
                'curve25519_dalek_backend="serial"',
                "--cfg",
                'poly1305_backend="soft"',
                "--cfg",
                'polyval_backend="soft"',
                "--cfg",
                'aes_backend="soft"',
                "--cfg",
                'sha2_backend="soft"',
                "--cfg",
                'sha2_256_backend="soft"',
                "--cfg",
                'sha2_512_backend="soft"',
            ]
            if args.target == "x86_64-unknown-mantos":
                flags += [
                    f"-Clink-arg=-T{temporary / 'linker_large.ld'}",
                    "-Clink-arg=--eh-frame-hdr",
                    "-Clink-arg=--no-pie",
                ]
            else:
                unwind = temporary / "unwind/armv6-unknown-mantos"
                unwind.mkdir(parents=True)
                shutil.copy2(
                    cache / "unwind/armv6-unknown-mantos/libunwind.a",
                    unwind / "libunwind.a",
                )
                flags += [
                    f"-Lnative={unwind}",
                    "-Ctarget-cpu=arm1176jzf-s",
                    "-Crelocation-model=static",
                    f"-Clink-arg=-T{temporary / 'linker_arm_large.ld'}",
                ]
            environment = os.environ.copy()
            environment["__CARGO_TESTS_ONLY_SRC_ROOT"] = str(library)
            environment["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
            environment["CARGO_PROFILE_RELEASE_STRIP"] = "true"
            environment["CARGO_PROFILE_RELEASE_LTO"] = (
                "true" if args.target == "armv6-unknown-mantos" else "false"
            )
            target_dir = temporary / "target"
            subprocess.run(
                [
                    "cargo",
                    "+" + NIGHTLY,
                    "build",
                    "--release",
                    "--locked",
                    "--manifest-path",
                    str(root / "programs/reverseproxy/Cargo.toml"),
                    "-Zjson-target-spec",
                    "-Zbuild-std=std,panic_unwind",
                    "-Zbuild-std-features=compiler-builtins-mem,panic-unwind",
                    "--target",
                    str(target_json),
                    "--target-dir",
                    str(target_dir),
                ],
                check=True,
                env=environment,
            )
            binary = target_dir / args.target / "release/reverseproxy"
            args.output.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(binary, args.output)
            print(f"reverseproxy {args.target}: {args.output} ({binary.stat().st_size} bytes)")
        finally:
            shutil.rmtree(temporary, ignore_errors=True)


if __name__ == "__main__":
    main()
