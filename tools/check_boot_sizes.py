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
        else:
            raise ValueError(f"unknown boot image: {path}")
        print(f"{path}: {len(data)} bytes")


if __name__ == "__main__":
    raise SystemExit(main())
