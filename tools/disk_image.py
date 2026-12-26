#!/usr/bin/env python3
"""Inspect/modify MBR partitions and format FAT32 in raw images.

This is a low-level tool, not a complete MantOS installer. Use make_disk.py or
`make copystuff` to install the bootloader, programs, and kernel sets.
"""

import argparse
from dataclasses import dataclass
import os
from pathlib import Path
import struct
import sys

SECTOR_SIZE = 512
TABLE_OFFSET = 446
ENTRY_SIZE = 16
ENTRY_COUNT = 4
SIGNATURE = b"\x55\xaa"
MAX_U32 = 0xFFFFFFFF
MAX_MBR_SECTORS = 1 << 32
EXTENDED_TYPES = {0x05, 0x0F, 0x85, 0xEE}
FAT32_TYPES = {0x0B, 0x0C}
FAT32_MIN_CLUSTERS = 65525
FAT32_MAX_CLUSTERS = 0x0FFFFFEF - 1
RESERVED_SECTORS = 32
FAT_COUNT = 2


class DiskImageError(ValueError):
    """The image or requested operation is invalid."""


@dataclass(frozen=True)
class Partition:
    index: int
    bootable: bool
    partition_type: int
    start_lba: int
    sector_count: int

    @property
    def end_lba(self):
        return self.start_lba + self.sector_count


class RawImage:
    def __init__(self, path, writable=False):
        self.path = Path(path)
        try:
            self.file = self.path.open("r+b" if writable else "rb")
        except OSError as exc:
            raise DiskImageError(f"cannot open {self.path}: {exc}") from None
        size = os.fstat(self.file.fileno()).st_size
        if size == 0 or size % SECTOR_SIZE:
            self.file.close()
            raise DiskImageError("image size must be a nonzero multiple of 512 bytes")
        self.sector_count = size // SECTOR_SIZE

    def close(self):
        self.file.close()

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc_value, traceback):
        self.close()

    def read_sector(self, lba):
        self._check_lba(lba, 1)
        self.file.seek(lba * SECTOR_SIZE)
        data = self.file.read(SECTOR_SIZE)
        if len(data) != SECTOR_SIZE:
            raise DiskImageError(f"short read at LBA {lba}")
        return data

    def write_sector(self, lba, data):
        if len(data) != SECTOR_SIZE:
            raise DiskImageError("sector writes require exactly 512 bytes")
        self._check_lba(lba, 1)
        self.file.seek(lba * SECTOR_SIZE)
        if self.file.write(data) != SECTOR_SIZE:
            raise DiskImageError(f"short write at LBA {lba}")

    def flush(self):
        self.file.flush()
        os.fsync(self.file.fileno())

    def _check_lba(self, lba, count):
        if not isinstance(lba, int) or not isinstance(count, int) or lba < 0 or count < 0:
            raise DiskImageError("LBA and sector count must be nonnegative integers")
        if lba + count > self.sector_count:
            raise DiskImageError("sector range is outside the image")


def _u32(value, name):
    if not isinstance(value, int) or isinstance(value, bool) or not 0 <= value <= MAX_U32:
        raise DiskImageError(f"{name} must be an integer from 0 through {MAX_U32}")
    return value


def _index(value):
    _u32(value, "partition index")
    if not 0 <= value < ENTRY_COUNT:
        raise DiskImageError("partition index must be from 0 through 3")
    return value


def parse_mbr(sector, device_sectors):
    if len(sector) != SECTOR_SIZE or sector[510:512] != SIGNATURE:
        raise DiskImageError("missing MBR signature 0x55AA")
    partitions = []
    for index in range(ENTRY_COUNT):
        offset = TABLE_OFFSET + index * ENTRY_SIZE
        entry = sector[offset:offset + ENTRY_SIZE]
        boot_flag = entry[0]
        kind = entry[4]
        start, count = struct.unpack_from("<II", entry, 8)
        if boot_flag not in (0, 0x80):
            raise DiskImageError(f"partition {index} has invalid boot flag 0x{boot_flag:02x}")
        if kind == 0:
            if boot_flag or start or count:
                raise DiskImageError(f"empty partition {index} has nonzero fields")
            continue
        if kind in EXTENDED_TYPES:
            raise DiskImageError(f"partition {index} uses unsupported extended type 0x{kind:02x}")
        if not start or not count:
            raise DiskImageError(f"partition {index} has a zero start or size")
        end = start + count
        if end > MAX_MBR_SECTORS:
            raise DiskImageError(f"partition {index} exceeds the MBR LBA range")
        if end > device_sectors:
            raise DiskImageError(f"partition {index} is outside the image")
        partitions.append(Partition(index, boot_flag == 0x80, kind, start, count))

    for position, left in enumerate(partitions):
        for right in partitions[position + 1:]:
            if left.start_lba < right.end_lba and right.start_lba < left.end_lba:
                raise DiskImageError(
                    f"partitions {left.index} and {right.index} overlap")
    return partitions


def list_partitions(path):
    with RawImage(path) as image:
        return parse_mbr(image.read_sector(0), image.sector_count)


def _read_table(image):
    sector = image.read_sector(0)
    return sector, parse_mbr(sector, image.sector_count)


def _find(partitions, index):
    _index(index)
    for partition in partitions:
        if partition.index == index:
            return partition
    raise DiskImageError(f"partition slot {index} is empty")


def _write_entry(image, sector, partition):
    updated = bytearray(sector)
    offset = TABLE_OFFSET + partition.index * ENTRY_SIZE
    updated[offset:offset + ENTRY_SIZE] = bytes(ENTRY_SIZE)
    updated[offset] = 0x80 if partition.bootable else 0
    updated[offset + 1:offset + 4] = b"\xfe\xff\xff"
    updated[offset + 4] = partition.partition_type
    updated[offset + 5:offset + 8] = b"\xfe\xff\xff"
    struct.pack_into("<II", updated, offset + 8,
                     partition.start_lba, partition.sector_count)
    image.write_sector(0, bytes(updated))
    image.flush()


def create_partition(path, index, partition_type, start_lba, sector_count,
                     bootable=False):
    _index(index)
    _u32(partition_type, "partition type")
    if partition_type > 0xFF:
        raise DiskImageError("partition type must fit in one MBR byte")
    _u32(start_lba, "start LBA")
    _u32(sector_count, "sector count")
    if partition_type == 0 or partition_type in EXTENDED_TYPES:
        raise DiskImageError("only nonzero, non-extended primary partition types are allowed")
    if not start_lba or not sector_count:
        raise DiskImageError("start LBA and sector count must be nonzero")
    if start_lba + sector_count > MAX_MBR_SECTORS:
        raise DiskImageError("partition exceeds the MBR LBA range")

    with RawImage(path, writable=True) as image:
        sector, partitions = _read_table(image)
        if any(partition.index == index for partition in partitions):
            raise DiskImageError(f"partition slot {index} is occupied")
        candidate = Partition(index, bool(bootable), partition_type, start_lba, sector_count)
        if candidate.end_lba > image.sector_count:
            raise DiskImageError("partition is outside the image")
        for other in partitions:
            if candidate.start_lba < other.end_lba and other.start_lba < candidate.end_lba:
                raise DiskImageError(
                    f"partition overlaps existing partition {other.index}")
        _write_entry(image, sector, candidate)
    return candidate


def delete_partition(path, index):
    with RawImage(path, writable=True) as image:
        sector, partitions = _read_table(image)
        partition = _find(partitions, index)
        updated = bytearray(sector)
        offset = TABLE_OFFSET + partition.index * ENTRY_SIZE
        updated[offset:offset + ENTRY_SIZE] = bytes(ENTRY_SIZE)
        image.write_sector(0, bytes(updated))
        image.flush()


def resize_partition(path, index, sector_count):
    _u32(sector_count, "sector count")
    if not sector_count:
        raise DiskImageError("sector count must be nonzero")
    with RawImage(path, writable=True) as image:
        sector, partitions = _read_table(image)
        old = _find(partitions, index)
        candidate = Partition(old.index, old.bootable, old.partition_type,
                              old.start_lba, sector_count)
        if candidate.end_lba > MAX_MBR_SECTORS:
            raise DiskImageError("partition exceeds the MBR LBA range")
        if candidate.end_lba > image.sector_count:
            raise DiskImageError("partition is outside the image")
        for other in partitions:
            if other.index == index:
                continue
            if candidate.start_lba < other.end_lba and other.start_lba < candidate.end_lba:
                raise DiskImageError(
                    f"resized partition overlaps existing partition {other.index}")
        _write_entry(image, sector, candidate)
    return candidate


def _fat_geometry(total_sectors, sectors_per_cluster):
    if sectors_per_cluster not in (1, 2, 4, 8, 16, 32, 64, 128):
        raise DiskImageError("sectors per cluster must be a power of two from 1 through 128")
    fat_sectors = 1
    for _ in range(32):
        overhead = RESERVED_SECTORS + FAT_COUNT * fat_sectors
        if overhead >= total_sectors:
            raise DiskImageError("partition is too small for FAT32 metadata")
        clusters = (total_sectors - overhead) // sectors_per_cluster
        required_entries = clusters + 2
        new_fat_sectors = (required_entries * 4 + SECTOR_SIZE - 1) // SECTOR_SIZE
        if new_fat_sectors <= fat_sectors:
            return fat_sectors, clusters
        fat_sectors = new_fat_sectors
    raise DiskImageError("could not determine stable FAT32 geometry")


def _choose_geometry(total_sectors):
    for sectors_per_cluster in (1, 2, 4, 8, 16, 32, 64, 128):
        try:
            fat_sectors, clusters = _fat_geometry(total_sectors, sectors_per_cluster)
        except DiskImageError:
            continue
        if FAT32_MIN_CLUSTERS <= clusters <= FAT32_MAX_CLUSTERS:
            return sectors_per_cluster, fat_sectors, clusters
    raise DiskImageError(
        "partition is too small for a standards-compliant FAT32 filesystem "
        "(at least 65525 data clusters are required)")


def _boot_sector(partition, sectors_per_cluster, fat_sectors, total_sectors):
    sector = bytearray(SECTOR_SIZE)
    sector[0:3] = b"\xeb\x58\x90"
    sector[3:11] = b"MANTOS  "
    struct.pack_into("<H", sector, 11, SECTOR_SIZE)
    sector[13] = sectors_per_cluster
    struct.pack_into("<H", sector, 14, RESERVED_SECTORS)
    sector[16] = FAT_COUNT
    struct.pack_into("<H", sector, 17, 0)
    struct.pack_into("<H", sector, 19, 0)
    sector[21] = 0xF8
    struct.pack_into("<H", sector, 22, 0)
    struct.pack_into("<HH", sector, 24, 63, 255)
    struct.pack_into("<I", sector, 28, partition.start_lba)
    struct.pack_into("<I", sector, 32, total_sectors)
    struct.pack_into("<I", sector, 36, fat_sectors)
    struct.pack_into("<HH", sector, 40, 0, 0)
    struct.pack_into("<I", sector, 44, 2)
    struct.pack_into("<HH", sector, 48, 1, 6)
    sector[64] = 0x80
    sector[66] = 0x29
    struct.pack_into("<I", sector, 67, 0)
    sector[71:82] = b"NO NAME    "
    sector[82:90] = b"FAT32   "
    sector[510:512] = SIGNATURE
    return bytes(sector)


def _fsinfo_sector(cluster_count):
    sector = bytearray(SECTOR_SIZE)
    struct.pack_into("<I", sector, 0, 0x41615252)
    struct.pack_into("<I", sector, 484, 0x61417272)
    struct.pack_into("<I", sector, 488, cluster_count - 1)
    struct.pack_into("<I", sector, 492, 3)
    struct.pack_into("<I", sector, 508, 0xAA550000)
    return bytes(sector)


def format_fat32(path, index, sectors_per_cluster=None):
    """Erase and format one FAT32-type primary partition without touching the MBR.

    This does not install MantOS; use make_disk.py for a complete installation.
    """
    if sectors_per_cluster is not None and (
            not isinstance(sectors_per_cluster, int)
            or isinstance(sectors_per_cluster, bool)
            or sectors_per_cluster not in (1, 2, 4, 8, 16, 32, 64, 128)):
        raise DiskImageError("sectors per cluster must be a power of two from 1 through 128")
    with RawImage(path, writable=True) as image:
        mbr_sector, partitions = _read_table(image)
        partition = _find(partitions, index)
        if partition.partition_type not in FAT32_TYPES:
            raise DiskImageError("format-fat32 requires partition type 0x0B or 0x0C")
        total_sectors = partition.sector_count
        if sectors_per_cluster is None:
            spc, fat_sectors, clusters = _choose_geometry(total_sectors)
        else:
            spc = sectors_per_cluster
            fat_sectors, clusters = _fat_geometry(total_sectors, spc)
            if not FAT32_MIN_CLUSTERS <= clusters <= FAT32_MAX_CLUSTERS:
                raise DiskImageError("cluster geometry is outside the FAT32 range")

        boot = _boot_sector(partition, spc, fat_sectors, total_sectors)
        fsinfo = _fsinfo_sector(clusters)
        zero_sector = bytes(SECTOR_SIZE)
        partition_lba = partition.start_lba

        def write_relative(relative_lba, data):
            if not 0 <= relative_lba < total_sectors:
                raise DiskImageError("FAT32 metadata lies outside the partition")
            image.write_sector(partition_lba + relative_lba, data)

        write_relative(0, boot)
        write_relative(1, fsinfo)
        write_relative(6, boot)
        write_relative(7, fsinfo)

        first_fat = bytearray(SECTOR_SIZE)
        struct.pack_into("<III", first_fat, 0,
                         0x0FFFFFF8, 0xFFFFFFFF, 0x0FFFFFFF)
        fat_region_sectors = FAT_COUNT * fat_sectors
        for fat_index in range(FAT_COUNT):
            fat_start = RESERVED_SECTORS + fat_index * fat_sectors
            for sector_index in range(fat_sectors):
                data = first_fat if sector_index == 0 else zero_sector
                write_relative(fat_start + sector_index, data)

        data_start = RESERVED_SECTORS + fat_region_sectors
        for sector_index in range(spc):
            write_relative(data_start + sector_index, zero_sector)
        image.flush()

        if image.read_sector(0) != mbr_sector:
            raise DiskImageError("internal error: MBR changed during formatting")
    return {
        "index": index,
        "start_lba": partition.start_lba,
        "sector_count": total_sectors,
        "sectors_per_cluster": spc,
        "fat_sectors": fat_sectors,
        "cluster_count": clusters,
    }


def _integer(value):
    try:
        number = int(value, 0)
    except ValueError:
        raise argparse.ArgumentTypeError("expected a decimal or 0x-prefixed integer") from None
    if number < 0:
        raise argparse.ArgumentTypeError("value must be nonnegative")
    return number


def build_parser():
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)

    list_parser = subparsers.add_parser("list", help="list primary MBR partitions")
    list_parser.add_argument("image")

    create = subparsers.add_parser("create", help="create a primary MBR partition")
    create.add_argument("image")
    create.add_argument("index", type=_integer)
    create.add_argument("type", type=_integer, help="MBR type, e.g. 0x0c for FAT32 LBA")
    create.add_argument("start", type=_integer, help="absolute start LBA")
    create.add_argument("count", type=_integer, help="partition size in sectors")
    create.add_argument("--bootable", action="store_true")

    delete = subparsers.add_parser("delete", help="delete a primary MBR partition")
    delete.add_argument("image")
    delete.add_argument("index", type=_integer)

    resize = subparsers.add_parser("resize", help="change a primary partition's sector count")
    resize.add_argument("image")
    resize.add_argument("index", type=_integer)
    resize.add_argument("count", type=_integer)

    fmt = subparsers.add_parser(
        "format-fat32",
        help="erase and format an existing partition; does not install MantOS",
    )
    fmt.add_argument("image")
    fmt.add_argument("index", type=_integer)
    fmt.add_argument("--sectors-per-cluster", type=_integer)
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        if args.command == "list":
            partitions = list_partitions(args.image)
            if not partitions:
                print("No primary partitions")
            for partition in partitions:
                print(
                    f"{partition.index}: boot={'yes' if partition.bootable else 'no'} "
                    f"type=0x{partition.partition_type:02x} "
                    f"start={partition.start_lba} sectors={partition.sector_count} "
                    f"end={partition.end_lba}")
        elif args.command == "create":
            partition = create_partition(args.image, args.index, args.type,
                                         args.start, args.count, args.bootable)
            print(f"Created partition {partition.index}")
        elif args.command == "delete":
            delete_partition(args.image, args.index)
            print(f"Deleted partition {args.index}")
        elif args.command == "resize":
            partition = resize_partition(args.image, args.index, args.count)
            print(f"Resized partition {partition.index} to {partition.sector_count} sectors; "
                  "reformat the filesystem if its size changed")
        elif args.command == "format-fat32":
            result = format_fat32(args.image, args.index, args.sectors_per_cluster)
            print(
                f"Formatted partition {result['index']} as FAT32: "
                f"{result['cluster_count']} clusters, "
                f"{result['sectors_per_cluster']} sectors/cluster")
    except DiskImageError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    except OSError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
