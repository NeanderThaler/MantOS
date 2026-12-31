#!/usr/bin/env python3
"""Pack independently verified p22 identity into a private loader plan."""

import argparse
import os
from pathlib import Path
import re
import struct
import uuid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("disk-sectors", "start", "sectors"):
        parser.add_argument("--" + key, type=int, required=True)
    parser.add_argument("--type-guid", type=uuid.UUID, required=True)
    parser.add_argument("--partition-guid", type=uuid.UUID, required=True)
    parser.add_argument("--lba0-sha256", required=True)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if not (3 <= args.start < args.start + args.sectors < args.disk_sectors <= 0xffffffff
            and args.type_guid.int and args.partition_guid.int
            and re.fullmatch(r"[0-9a-fA-F]{64}", args.lba0_sha256)
            and int(args.lba0_sha256, 16)):
        parser.error("invalid capacity, p22 extent, GUID, or LBA0 hash")
    try:
        with open(args.output, "xb", opener=lambda path, flags: os.open(path, flags, 0o600)) as out:
            out.write(struct.pack("<8sQQQ16s16s32s", b"MABPLAN\x01", args.disk_sectors,
                                  args.start, args.sectors, args.type_guid.bytes_le,
                                  args.partition_guid.bytes_le, bytes.fromhex(args.lba0_sha256)))
    except OSError as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
