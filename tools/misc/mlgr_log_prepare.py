#!/usr/bin/env python3
"""Create the preallocated MLGR log on Linux and report where it is on disk.

create  writes a new file: a marker record in slot 0, then zeroed slots. It
        refuses to replace an existing file.
locate  reads a card, or an image of one, and prints the first sector, the slot
        count and the marker as JSON. It never writes. Unmount the partition
        first: Linux may still hold changes in memory.

The native image is built with the located values and refuses any other layout.
"""

import argparse
import json
import os
import struct
import sys

try:
    from . import mlgr_decode as mlgr
    from . import mlgr_slot_decode as slots
except ImportError:
    import mlgr_decode as mlgr
    import mlgr_slot_decode as slots


MARKER_PAYLOAD = "mantos-log marker"
MAX_SLOTS = 64
SECTOR = slots.SLOT_SIZE
END_OF_CHAIN = 0x0FFFFFF8


class LayoutError(ValueError):
    """The card does not hold a log the native image can use."""


def log_bytes(marker_run_id, slot_count=MAX_SLOTS):
    if not 2 <= slot_count <= MAX_SLOTS:
        raise ValueError(f"slots must be between 2 and {MAX_SLOTS}")
    marker = mlgr.encode_record(marker_run_id, 0, 0, 0, 0, MARKER_PAYLOAD)
    return marker.ljust(slot_count * SECTOR, b"\0")


def create(path, marker_run_id, slot_count=MAX_SLOTS):
    data = log_bytes(marker_run_id, slot_count)
    with open(path, "xb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())


def locate(stream, partition=3, name="MANTOS.LOG"):
    """Return the location of a contiguous root-level log and its marker."""

    def read(lba, count=1):
        stream.seek(lba * SECTOR)
        data = stream.read(count * SECTOR)
        if len(data) != count * SECTOR:
            raise LayoutError(f"cannot read sector {lba}")
        return data

    mbr = read(0)
    if mbr[510:] != b"\x55\xaa":
        raise LayoutError("no MBR")
    entry = mbr[446 + 16 * (partition - 1) :][:16]
    start, sectors = struct.unpack_from("<II", entry, 8)
    # 0x83: FAT32 created inside a partition still labelled as Linux.
    if entry[4] not in (0x0B, 0x0C, 0x83) or not start:
        raise LayoutError(f"partition {partition} is not FAT32")
    boot = read(start)
    sector_size, cluster_sectors, reserved, fats = struct.unpack_from("<HBHB", boot, 11)
    fat_sectors, _, _, root = struct.unpack_from("<IHHI", boot, 36)
    if boot[510:] != b"\x55\xaa" or sector_size != SECTOR or not cluster_sectors or not fat_sectors:
        raise LayoutError("unsupported FAT32 volume")
    data_start = start + reserved + fats * fat_sectors

    def chain(cluster):
        seen = set()
        while 2 <= cluster < END_OF_CHAIN:
            if cluster in seen:
                raise LayoutError("FAT loop")
            seen.add(cluster)
            yield cluster
            table = read(start + reserved + cluster // 128)
            cluster = struct.unpack_from("<I", table, cluster % 128 * 4)[0] & 0x0FFFFFFF

    def cluster_lba(cluster):
        return data_start + (cluster - 2) * cluster_sectors

    stem, _, extension = name.upper().partition(".")
    short = stem.ljust(8).encode() + extension.ljust(3).encode()
    directory = b"".join(read(cluster_lba(c), cluster_sectors) for c in chain(root))
    for offset in range(0, len(directory), 32):
        item = directory[offset : offset + 32]
        if item[0] == 0:
            break
        if item[:11] == short and not item[11] & 0x18:
            break
    else:
        item = bytes(32)
    if item[0] == 0:
        raise LayoutError(f"{name} not found")
    high, low, size = struct.unpack_from("<H", item, 20)[0], *struct.unpack_from("<HI", item, 26)
    clusters = list(chain(high << 16 | low))
    if size % SECTOR or not 2 <= size // SECTOR <= MAX_SLOTS:
        raise LayoutError(f"unusable log size: {size}")
    if clusters != list(range(clusters[0], clusters[0] + len(clusters))):
        raise LayoutError("log is fragmented")
    first = cluster_lba(clusters[0])
    if len(clusters) != -(-size // (cluster_sectors * SECTOR)) or first + size // SECTOR > start + sectors:
        raise LayoutError("log size does not match its clusters")

    events = list(slots.decode_slots(read(first, size // SECTOR)))
    marker = events[0].record
    if marker is None or marker.payload != MARKER_PAYLOAD:
        raise LayoutError("slot 0 does not hold the marker")
    used = max(event.slot for event in events if event.kind != "unused")
    return {
        "first_lba": first,
        "slots": size // SECTOR,
        "marker_run_id": marker.run_id,
        "next_slot": used + 1,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    creator = commands.add_parser("create", help="write a new preallocated log file")
    creator.add_argument("path")
    creator.add_argument("--marker-run-id", type=int, required=True)
    creator.add_argument("--slots", type=int, default=MAX_SLOTS)
    locator = commands.add_parser("locate", help="report the log's sectors; read-only")
    locator.add_argument("card", help="whole card device or image, not a partition")
    locator.add_argument("--partition", type=int, choices=range(1, 5), default=3)
    args = parser.parse_args(argv)
    try:
        if args.command == "create":
            create(args.path, args.marker_run_id, args.slots)
        else:
            with open(args.card, "rb") as stream:
                print(json.dumps(locate(stream, args.partition)))
    except (OSError, ValueError) as exc:
        print(f"mlgr-prepare: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
