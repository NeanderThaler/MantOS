#!/usr/bin/env python3
"""Cross-build only the isolated Pi kernel-set QEMU fixture."""

import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess


NIGHTLY = "nightly-2026-12-01"
TARGET = "armv6-none-eabi"
ROOT = Path(__file__).resolve().parent
NAME = "mantos-pi-kernel-fixture"


def run(*arguments, **kwargs):
    return subprocess.run(arguments, check=True, **kwargs)


def output(*arguments):
    return subprocess.check_output(arguments, text=True)


def build():
    for command in (
        "cargo", "rustup", "readelf", "arm-linux-gnueabihf-as",
        "arm-linux-gnueabihf-nm", "arm-linux-gnueabihf-objcopy",
    ):
        if shutil.which(command) is None:
            raise SystemExit(f"Missing prerequisite: {command}")
    components = output(
        "rustup", "component", "list", "--installed", "--toolchain", NIGHTLY
    )
    if "rust-src" not in components.split():
        raise SystemExit(
            f"Install rust-src with rustup component add rust-src --toolchain {NIGHTLY}"
        )

    target = ROOT / "target"
    environment = os.environ | {"CARGO_TARGET_DIR": str(target), "CARGO_NET_OFFLINE": "true"}
    run(
        "cargo", "+" + NIGHTLY, "rustc", "--manifest-path", ROOT / "Cargo.toml",
        "--locked", "--offline", "--release", "--target", TARGET,
        "--target-dir", target, "-Zbuild-std=core", "--bin", NAME,
        "--", "-C", "target-cpu=arm1176jzf-s", env=environment,
    )
    firmware = target / TARGET / "release" / NAME
    info = output("readelf", "-hrWA", firmware)
    for pattern in (
        r"Entry point address:\s+0x8000\b", r"soft-float ABI",
        r"Tag_CPU_arch:\s+v6\b", r"There are no relocations",
    ):
        if not re.search(pattern, info):
            raise SystemExit(f"Unexpected fixture ELF: missing {pattern}\n{info}")
    if re.search("sdhost", output("arm-linux-gnueabihf-nm", firmware)):
        raise SystemExit("The RAM-only fixture must not contain SD card code")

    elf = target / f"{NAME}.elf"
    image = target / f"{NAME}.bin"
    shutil.copyfile(firmware, elf)
    run("arm-linux-gnueabihf-objcopy", "-O", "binary", elf, image)
    data = image.read_bytes()
    if not 0 < len(data) <= 256 * 1024:
        raise SystemExit(f"Invalid fixture size: {len(data)}")
    print(
        f"Fixture image: {image} ({len(data)} bytes, "
        f"SHA-256 {hashlib.sha256(data).hexdigest()})"
    )
    return image


if __name__ == "__main__":
    build()
