#!/usr/bin/env python3
"""Create an offline A/B publication record; never mount or stage a device."""

import argparse
import hashlib
from pathlib import Path
import stat
import struct

CAPACITY = (3 << 20) - 4096  # reload::CAPACITY


def record(slot, generation, image):
    if slot not in (0, 1) or not 0 < generation < 2**64 or not 0 < len(image) <= CAPACITY:
        raise ValueError("invalid slot, generation, or image size")
    data = struct.pack("<7sBQQ32s", b"MABOOT\x01", slot, generation, len(image),
                       hashlib.sha256(image).digest())
    return data + hashlib.sha256(data).digest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("slot", choices=("a", "b"))
    parser.add_argument("generation", type=int)
    parser.add_argument("image", type=Path)
    parser.add_argument("record", type=Path, help="new regular file on the host")
    args = parser.parse_args()
    try:
        if not stat.S_ISREG(args.image.stat().st_mode):
            raise ValueError("image must be a regular file")
        with args.image.open("rb") as source:
            data = record(int(args.slot == "b"), args.generation, source.read(CAPACITY + 1))
        with args.record.open("xb") as output:
            output.write(data)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
