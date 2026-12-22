#!/usr/bin/env python3
"""Decode preallocated 512-byte MLGR v1 slots without modifying the input.

A complete slot is either all zero (unused), or exactly one MLGR record at
byte zero followed by zero padding.  A short final slot is damage, including
when it contains only zero bytes.  The decoder is read-only and supports files
and stdin.  It exits 0 for valid input, 1 when any slot is damaged, and 2 for
input or command-line errors.
"""

import argparse
from dataclasses import dataclass
import json
import sys
from typing import Iterator, Optional

try:
    from . import mlgr_decode as mlgr
except ImportError:
    import mlgr_decode as mlgr


SLOT_SIZE = 512
DEFAULT_MAX_BYTES = mlgr.DEFAULT_MAX_BYTES
read_bounded = mlgr.read_bounded


@dataclass(frozen=True)
class SlotEvent:
    """The result for one slot, or for a final partial slot."""

    kind: str
    slot: int
    offset: int
    length: int
    record: Optional[mlgr.Record] = None
    error: Optional[str] = None

    def as_dict(self) -> dict:
        result = {
            "type": self.kind,
            "slot": self.slot,
            "offset": self.offset,
            "length": self.length,
        }
        if self.record is not None:
            result["record"] = self.record.as_dict()
            result["record_length"] = self.record.length
        if self.error is not None:
            result["error"] = self.error
        return result


def _decode_record_prefix(slot: bytes, offset: int) -> mlgr.Record:
    """Decode the record named by a slot header, without consuming padding."""
    if len(slot) < len(mlgr.MAGIC):
        if slot == mlgr.MAGIC[: len(slot)]:
            raise mlgr.RecordError("truncated")
        raise mlgr.RecordError("bad_magic")
    if slot[: len(mlgr.MAGIC)] != mlgr.MAGIC:
        raise mlgr.RecordError("bad_magic")
    if len(slot) < mlgr.HEADER_LEN + mlgr.CHECKSUM_LEN:
        raise mlgr.RecordError("truncated")

    _, version, payload_len, _, _, _, _, _ = mlgr.HEADER.unpack_from(slot)
    if version != mlgr.VERSION:
        raise mlgr.RecordError("unsupported_version")
    if payload_len > mlgr.MAX_PAYLOAD_LEN:
        raise mlgr.RecordError("payload_too_large")
    record_len = mlgr.HEADER_LEN + payload_len + mlgr.CHECKSUM_LEN
    if len(slot) < record_len:
        raise mlgr.RecordError("truncated")
    return mlgr.decode_record(slot[:record_len], offset)


def decode_slot(
    slot: bytes, slot_index: int = 0, offset: Optional[int] = None
) -> SlotEvent:
    """Return one slot event; never modify or repair the supplied bytes.

    Slot indices and offsets are zero-based.  For a short slot, malformed
    record prefixes retain their codec error (for example ``truncated``), while
    an otherwise complete record or an all-zero short slot reports
    ``partial_slot``.  Complete slots with invalid records report the codec
    error; valid records with nonzero padding report ``nonzero_padding``.
    """
    if not isinstance(slot, bytes):
        raise TypeError("MLGR slot input must be bytes")
    if offset is None:
        offset = slot_index * SLOT_SIZE
    length = len(slot)

    if length > SLOT_SIZE:
        return SlotEvent("damaged", slot_index, offset, length, error="invalid_slot_length")
    if length < SLOT_SIZE:
        if not any(slot):
            return SlotEvent("damaged", slot_index, offset, length, error="partial_slot")
        try:
            _decode_record_prefix(slot, offset)
        except mlgr.RecordError as exc:
            return SlotEvent("damaged", slot_index, offset, length, error=exc.code)
        return SlotEvent("damaged", slot_index, offset, length, error="partial_slot")

    if not any(slot):
        return SlotEvent("unused", slot_index, offset, length)

    try:
        record = _decode_record_prefix(slot, offset)
    except mlgr.RecordError as exc:
        return SlotEvent("damaged", slot_index, offset, length, error=exc.code)

    if any(slot[record.length :]):
        return SlotEvent("damaged", slot_index, offset, length, error="nonzero_padding")
    return SlotEvent("record", slot_index, offset, length, record=record)


def decode_slots(data: bytes) -> Iterator[SlotEvent]:
    """Yield events for all complete slots and any trailing partial slot."""
    if not isinstance(data, bytes):
        raise TypeError("MLGR input must be bytes")
    for offset in range(0, len(data), SLOT_SIZE):
        slot = data[offset : offset + SLOT_SIZE]
        yield decode_slot(slot, offset // SLOT_SIZE, offset)


def _print_human(event: SlotEvent) -> None:
    prefix = f"slot={event.slot} offset={event.offset} length={event.length}"
    if event.kind == "record":
        record = event.record
        assert record is not None
        print(
            f"{prefix} record record_length={record.length} "
            f"run_id={record.run_id} sequence={record.sequence} "
            f"stage={record.stage} elapsed_micros={record.elapsed_micros} "
            f"error_code={record.error_code} "
            f"payload={json.dumps(record.payload, ensure_ascii=True)}"
        )
    elif event.kind == "unused":
        print(f"{prefix} unused")
    else:
        print(f"{prefix} damaged error={event.error}")


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("path", help="MLGR slot file to read, or - for stdin")
    parser.add_argument(
        "--json",
        "--jsonl",
        dest="jsonl",
        action="store_true",
        help="emit one JSON object per slot (JSONL)",
    )
    parser.add_argument(
        "--max-bytes",
        type=mlgr.nonnegative,
        default=DEFAULT_MAX_BYTES,
        help=f"maximum input size (default: {DEFAULT_MAX_BYTES})",
    )
    args = parser.parse_args(argv)
    try:
        if args.path == "-":
            data = read_bounded(sys.stdin.buffer, args.max_bytes)
        else:
            with open(args.path, "rb") as stream:
                data = read_bounded(stream, args.max_bytes)
    except (OSError, mlgr.InputTooLarge) as exc:
        print(f"mlgr-slot: {exc}", file=sys.stderr)
        return 2

    damaged = False
    for event in decode_slots(data):
        damaged = damaged or event.kind == "damaged"
        if args.jsonl:
            print(json.dumps(event.as_dict(), ensure_ascii=True, separators=(",", ":")))
        else:
            _print_human(event)
    return 1 if damaged else 0


if __name__ == "__main__":
    raise SystemExit(main())
