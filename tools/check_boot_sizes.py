#!/usr/bin/env python3
"""Check the fixed boot image areas before they are installed."""

import argparse
from pathlib import Path


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("files", nargs="+", type=Path)
    args = parser.parse_args()
    for path in args.files:
        data = path.read_bytes()
        name = path.name
        if name == "boot_stage1.bin":
            if len(data) != 512 or data[510:] != b"\x55\xaa" or any(data[446:510]):
                raise ValueError("stage 1 MBR exceeds its 446-byte code area")
        elif name == "stage1_loader.bin":
            if len(data) > 4096:
                raise ValueError("stage 1 continuation exceeds eight sectors")
        elif name == "boot_stage2.bin":
            if len(data) > 4096:
                raise ValueError("stage 2 overlaps KERNEL.SYS at 0xB000")
        elif name == "bootkernel.bin":
            if len(data) > 512:
                raise ValueError("protected-mode stub exceeds one sector")
        elif name == "kernel.bin":
            # The raw image starts at 0xB200. Its holes place the BIOS stub at
            # 0x10000 and the growing pre-kernel after it at 0x10200.
            if len(data) > 0x60000 - 0xB200:
                raise ValueError("pre-kernel overlaps the BIOS video buffer")
            if len(data) <= 0x10200 - 0xB200:
                raise ValueError("pre-kernel does not contain text after the BIOS stub")
        elif name == "kernel.sys":
            if len(data) > 0x55000:
                raise ValueError("KERNEL.SYS exceeds the stage 2 load area")
        else:
            raise ValueError(f"unknown boot image: {path}")
        print(f"{path}: {len(data)} bytes")


if __name__ == "__main__":
    raise SystemExit(main())
