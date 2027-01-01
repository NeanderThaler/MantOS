#!/usr/bin/env python3
"""Build and run the freestanding C++ pre-kernel host tests."""

import os
from pathlib import Path
import shutil
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[2]
BUILD = ROOT / "target/pc-boot-host"


def main():
    BUILD.mkdir(parents=True, exist_ok=True)
    compiler = shutil.which("g++")
    static = False
    if compiler is None:
        compiler = shutil.which("i686-linux-gnu-g++")
        static = compiler is not None
    if compiler is None:
        print("g++ (or i686-linux-gnu-g++) is required", file=sys.stderr)
        return 2
    binary = BUILD / "pc_boot_test"
    command = [compiler, "-std=c++11", "-Wall", "-Wextra",
               "-I", str(ROOT / "boot/kernelCpp"),
               str(ROOT / "tools/qemu/pc_boot_test.cpp"), str(ROOT / "boot/kernelCpp/Fat32.cpp"),
               str(ROOT / "boot/kernelCpp/KernelSet.cpp"), str(ROOT / "boot/kernelCpp/KernelState.cpp"),
               str(ROOT / "boot/kernelCpp/Sha256.cpp"),
               str(ROOT / "boot/kernelCpp/BootMemory.cpp"), "-o", str(binary)]
    if static:
        command.insert(1, "-static")
    subprocess.run(command, check=True)
    subprocess.run([str(binary)], check=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
