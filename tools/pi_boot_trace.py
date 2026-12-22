#!/usr/bin/env python3
"""Decode a local 512-byte MantOS Ethernet boot trace snapshot."""

import argparse
from dataclasses import dataclass
import os
from pathlib import Path
import stat
import struct
import sys
import zlib


SIZE = 512
RECORD = struct.Struct("<4sBBBBIIIIII")
STAGES = ("entry", "device tree", "mailbox", "USB host", "enumerate", "NIC", "frames")
ERRORS = (
    "Timeout", "Disconnected", "Stall", "Transfer", "Descriptor", "Unsupported", "Buffer", "Link",
)


@dataclass(frozen=True)
class Record:
    stage: int
    error: int | None
    elapsed_us: int
    detail: int
    run_id: int


def decode_trace(data: bytes, expected_run: int | None = None) -> list[Record]:
    """Validate the entire snapshot, including padding after the last checkpoint."""
    if len(data) != SIZE:
        raise ValueError(f"expected exactly {SIZE} bytes, got {len(data)}")

    records = []
    for slot, offset in enumerate(range(0, SIZE, RECORD.size)):
        raw = data[offset : offset + RECORD.size]
        if not any(raw):
            if any(data[offset:]):
                raise ValueError(f"gap or torn trace at slot {slot}: nonzero trailing data")
            break
        if slot >= len(STAGES) or (records and records[-1].error is not None):
            raise ValueError(f"unexpected data after terminal checkpoint at slot {slot}")

        magic, version, stage, outcome, error, run_id, seq, elapsed, detail, reserved, crc = (
            RECORD.unpack(raw)
        )
        if zlib.crc32(raw[:28]) != crc:
            raise ValueError(f"CRC32 checksum mismatch at slot {slot}")
        if magic != b"MTLG" or version != 1:
            raise ValueError(f"bad magic or unsupported version at slot {slot}")
        if stage != slot or seq != slot:
            raise ValueError(f"unexpected stage {stage} or sequence {seq} at slot {slot}")
        if reserved:
            raise ValueError(f"nonzero reserved field at stage {stage}")
        if not run_id:
            raise ValueError(f"zero run ID at stage {stage}")
        if records and run_id != records[0].run_id:
            raise ValueError(f"mixed run IDs at stage {stage}")
        if expected_run is not None and run_id != expected_run:
            raise ValueError(f"stale trace: expected run {expected_run}, got {run_id}")
        if elapsed >= 12_000_000 or (records and elapsed < records[-1].elapsed_us):
            raise ValueError(f"invalid elapsed time at stage {stage}: {elapsed} us")
        if outcome == 1 and error == 0xFF:
            error = None
        elif outcome != 2 or error >= len(ERRORS):
            raise ValueError(f"invalid outcome or USB error code at stage {stage}")
        records.append(Record(stage, error, elapsed, detail, run_id))

    if not records:
        raise ValueError("empty trace: no checkpoints")
    return records


def read_snapshot(path: Path) -> bytes:
    """Read only a local regular file, never a device or a link."""
    if str(path).startswith(("//", "\\\\")):
        raise ValueError("expected a local snapshot, not a network or device path")
    if os.name == "nt":
        reserved = os.path.isreserved(path) if hasattr(os.path, "isreserved") else path.is_reserved()
        if reserved or ":" in str(path)[len(path.drive):]:
            raise ValueError("device names and alternate streams are not allowed")
    elif os.path.abspath(path).split(os.sep, 2)[1] in ("dev", "proc", "sys"):
        raise ValueError("device and kernel paths are not allowed")

    for component in (*reversed(path.parents), path):
        info = component.lstat()
        attrs = getattr(info, "st_file_attributes", 0)
        if stat.S_ISLNK(info.st_mode) or attrs & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError(f"symlink or reparse point not allowed: {component}")
    if not stat.S_ISREG(info.st_mode):
        raise ValueError("expected a regular snapshot file")
    if info.st_size != SIZE:
        raise ValueError(f"expected exactly {SIZE} bytes, got {info.st_size}")

    flags = os.O_RDONLY | getattr(os, "O_BINARY", 0)
    flags |= getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    fd = os.open(path, flags)
    try:
        opened = os.fstat(fd)
        if (not stat.S_ISREG(opened.st_mode) or opened.st_size != SIZE
                or not os.path.samestat(info, opened)):
            raise ValueError("snapshot changed while opening")
        return os.read(fd, SIZE + 1)
    finally:
        os.close(fd)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path)
    parser.add_argument("--all", action="store_true", help="show every checkpoint before the summary")
    parser.add_argument(
        "--expect-run", type=lambda value: int(value, 0), help="expected run ID (decimal or 0x...)"
    )
    args = parser.parse_args(argv)
    try:
        records = decode_trace(read_snapshot(args.path), args.expect_run)
    except (OSError, ValueError) as exc:
        print(f"invalid snapshot: {exc}", file=sys.stderr)
        return 2

    if args.all:
        for record in records:
            result = "OK" if record.error is None else ERRORS[record.error]
            print(f"{record.elapsed_us:8d} us  {record.stage} {STAGES[record.stage]:12} "
                  f"{result:12} 0x{record.detail:08x}")
    last = records[-1]
    if last.error is not None:
        status = f"failed: usb::Error::{ERRORS[last.error]} ({last.error})"
    else:
        status = "complete" if last.stage == len(STAGES) - 1 else "incomplete"
    print(
        f"{status}: run {last.run_id}, stage {last.stage} ({STAGES[last.stage]}), "
        f"elapsed {last.elapsed_us} us, detail 0x{last.detail:08x}"
    )
    return 0 if status == "complete" else 1


if __name__ == "__main__":
    sys.exit(main())
