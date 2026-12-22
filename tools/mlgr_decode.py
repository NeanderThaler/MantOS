#!/usr/bin/env python3
"""Decode bounded MLGR v1 diagnostic streams on Linux or another Python host.

The byte format is implemented in kernel/shared/src/log.rs.  This tool is read-only:
it never writes a log, disk image, or other storage.  Input is read in full only
up to --max-bytes (plus one byte to detect overflow), then decoded as events.
Malformed input is reported rather than silently discarded.  The command exits
0 for a completely valid stream, 1 when damage is reported, and 2 for input or
command-line errors.
"""

import argparse
from dataclasses import dataclass
import json
import struct
import sys
from typing import BinaryIO, Iterator, Optional


VERSION = 1
MAGIC = b"MLGR"
MAX_PAYLOAD_LEN = 240
HEADER_LEN = 31
CHECKSUM_LEN = 2
MAX_RECORD_LEN = HEADER_LEN + MAX_PAYLOAD_LEN + CHECKSUM_LEN
HEADER = struct.Struct("!4sBBIQBQI")
CHECKSUM = struct.Struct("!H")
DEFAULT_MAX_BYTES = 16 * 1024 * 1024


class RecordError(ValueError):
    """A single MLGR record does not satisfy the v1 codec contract."""

    def __init__(self, code: str):
        super().__init__(code)
        self.code = code


class InputTooLarge(ValueError):
    """The bounded input limit was exceeded."""


@dataclass(frozen=True)
class Record:
    run_id: int
    sequence: int
    stage: int
    elapsed_micros: int
    error_code: int
    payload: str
    offset: int = 0
    length: int = 0

    def as_dict(self) -> dict:
        return {
            "run_id": self.run_id,
            "sequence": self.sequence,
            "stage": self.stage,
            "elapsed_micros": self.elapsed_micros,
            "error_code": self.error_code,
            "payload": self.payload,
        }


@dataclass(frozen=True)
class StreamEvent:
    """One record, garbage span, invalid candidate, or torn tail."""

    kind: str
    offset: int
    length: int
    record: Optional[Record] = None
    error: Optional[str] = None

    def as_dict(self) -> dict:
        result = {
            "type": self.kind,
            "offset": self.offset,
            "length": self.length,
        }
        if self.record is not None:
            result["record"] = self.record.as_dict()
        if self.error is not None:
            result["error"] = self.error
        return result


def checksum(data: bytes) -> int:
    """CRC-16/CCITT-FALSE, matching the shared Rust implementation."""
    crc = 0xFFFF
    for byte in data:
        crc ^= byte << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) & 0xFFFF if crc & 0x8000 else (crc << 1) & 0xFFFF
    return crc


def encode_record(
    run_id: int,
    sequence: int,
    stage: int,
    elapsed_micros: int,
    error_code: int,
    payload: str,
) -> bytes:
    """Encode a synthetic record for tests and offline fixtures."""
    encoded_payload = payload.encode("utf-8")
    if run_id == 0 or not 1 <= run_id <= 0xFFFFFFFF:
        raise ValueError("run_id must be a nonzero u32")
    if not 0 <= sequence <= 0xFFFFFFFFFFFFFFFF:
        raise ValueError("sequence must be a u64")
    if not 0 <= stage <= 0xFF:
        raise ValueError("stage must be a u8")
    if not 0 <= elapsed_micros <= 0xFFFFFFFFFFFFFFFF:
        raise ValueError("elapsed_micros must be a u64")
    if not 0 <= error_code <= 0xFFFFFFFF:
        raise ValueError("error_code must be a u32")
    if len(encoded_payload) > MAX_PAYLOAD_LEN:
        raise ValueError("payload exceeds MLGR limit")
    body = HEADER.pack(
        MAGIC,
        VERSION,
        len(encoded_payload),
        run_id,
        sequence,
        stage,
        elapsed_micros,
        error_code,
    ) + encoded_payload
    return body + CHECKSUM.pack(checksum(body))


def decode_record(data: bytes, offset: int = 0) -> Record:
    """Decode exactly one record, rejecting truncation and trailing bytes."""
    if len(data) < HEADER_LEN + CHECKSUM_LEN:
        raise RecordError("truncated")
    if data[:4] != MAGIC:
        raise RecordError("bad_magic")
    magic, version, payload_len, run_id, sequence, stage, elapsed, error_code = HEADER.unpack_from(data)
    if version != VERSION:
        raise RecordError("unsupported_version")
    if payload_len > MAX_PAYLOAD_LEN:
        raise RecordError("payload_too_large")
    length = HEADER_LEN + payload_len + CHECKSUM_LEN
    if len(data) < length:
        raise RecordError("truncated")
    if len(data) != length:
        raise RecordError("trailing_bytes")
    if run_id == 0:
        raise RecordError("zero_run_id")
    expected = CHECKSUM.unpack_from(data, length - CHECKSUM_LEN)[0]
    if checksum(data[: length - CHECKSUM_LEN]) != expected:
        raise RecordError("bad_checksum")
    try:
        payload = data[HEADER_LEN : HEADER_LEN + payload_len].decode("utf-8")
    except UnicodeDecodeError:
        raise RecordError("invalid_utf8") from None
    return Record(run_id, sequence, stage, elapsed, error_code, payload, offset, length)


def _find_magic(data: bytes, start: int) -> int:
    return data.find(MAGIC, start)


def _partial_magic_suffix(data: bytes, start: int = 0) -> Optional[int]:
    """Return the absolute offset of a final 1..3-byte magic prefix."""
    for length in range(min(len(data) - start, len(MAGIC) - 1), 0, -1):
        if data[len(data) - length :] == MAGIC[:length]:
            return len(data) - length
    return None


def _invalid_header(data: bytes, start: int, error: str) -> StreamEvent:
    """Report an invalid header and leave the next magic for the next event."""
    next_magic = _find_magic(data, start + 1)
    if next_magic >= 0:
        return StreamEvent("invalid", start, next_magic - start, error=error)
    suffix = _partial_magic_suffix(data, start)
    if suffix is not None and suffix != start:
        return StreamEvent("invalid", start, suffix - start, error=error)
    return StreamEvent("invalid", start, len(data) - start, error=error)


def decode_stream(data: bytes) -> Iterator[StreamEvent]:
    """Yield recovery events without allocation in the shared Rust codec.

    Valid records consume their declared length.  If a later magic lies inside
    a bad candidate, recovery ends at that magic instead of trusting its
    corrupted length; otherwise the final bytes are garbage or a torn tail.
    """
    if not isinstance(data, bytes):
        raise TypeError("MLGR input must be bytes")
    offset = 0
    while offset < len(data):
        remaining_len = len(data) - offset
        if remaining_len < 4 or data[offset : offset + 4] != MAGIC:
            next_magic = _find_magic(data, offset + 1)
            if next_magic >= 0:
                yield StreamEvent("garbage", offset, next_magic - offset)
                offset = next_magic
                continue
            suffix = _partial_magic_suffix(data, offset)
            if suffix is not None and suffix != offset:
                yield StreamEvent("garbage", offset, suffix - offset)
                offset = suffix
                continue
            if 0 < remaining_len < 4 and data[offset:] == MAGIC[:remaining_len]:
                yield StreamEvent("truncated", offset, remaining_len, error="truncated")
            else:
                yield StreamEvent("garbage", offset, remaining_len)
            offset = len(data)
            continue

        if remaining_len < HEADER_LEN + CHECKSUM_LEN:
            next_magic = _find_magic(data, offset + 1)
            if next_magic >= 0:
                yield StreamEvent("invalid", offset, next_magic - offset, error="truncated")
                offset = next_magic
            else:
                yield StreamEvent("truncated", offset, remaining_len, error="truncated")
                offset = len(data)
            continue

        version = data[offset + 4]
        payload_len = data[offset + 5]
        if version != VERSION:
            event = _invalid_header(data, offset, "unsupported_version")
            yield event
            offset += event.length
            continue
        if payload_len > MAX_PAYLOAD_LEN:
            event = _invalid_header(data, offset, "payload_too_large")
            yield event
            offset += event.length
            continue
        record_len = HEADER_LEN + payload_len + CHECKSUM_LEN
        if remaining_len < record_len:
            next_magic = _find_magic(data, offset + 1)
            if next_magic >= 0:
                yield StreamEvent("invalid", offset, next_magic - offset, error="truncated")
                offset = next_magic
            else:
                yield StreamEvent("truncated", offset, remaining_len, error="truncated")
                offset = len(data)
            continue

        try:
            record = decode_record(data[offset : offset + record_len], offset)
        except RecordError as exc:
            next_magic = _find_magic(data, offset + 1)
            consumed = (
                next_magic - offset
                if offset < next_magic < offset + record_len
                else record_len
            )
            yield StreamEvent("invalid", offset, consumed, error=exc.code)
            offset += consumed
        else:
            yield StreamEvent("record", offset, record_len, record=record)
            offset += record_len


def read_bounded(stream: BinaryIO, maximum: int) -> bytes:
    """Read to EOF without exceeding the bound, including on short reads."""
    chunks = []
    remaining = maximum
    while True:
        chunk = stream.read(min(remaining + 1, 64 * 1024))
        if not chunk:
            break
        chunks.append(chunk)
        if len(chunk) > remaining:
            raise InputTooLarge(f"input exceeds {maximum} bytes")
        remaining -= len(chunk)
    return b"".join(chunks)


def _print_human(event: StreamEvent) -> None:
    if event.kind == "record":
        record = event.record
        assert record is not None
        print(
            f"record offset={event.offset} length={event.length} "
            f"run_id={record.run_id} sequence={record.sequence} "
            f"stage={record.stage} elapsed_micros={record.elapsed_micros} "
            f"error_code={record.error_code} payload={json.dumps(record.payload, ensure_ascii=True)}"
        )
    elif event.kind == "invalid":
        print(f"invalid offset={event.offset} length={event.length} error={event.error}")
    else:
        print(f"{event.kind} offset={event.offset} length={event.length}")


def nonnegative(value: str) -> int:
    try:
        number = int(value, 10)
    except ValueError:
        raise argparse.ArgumentTypeError("must be a decimal integer") from None
    if number < 0:
        raise argparse.ArgumentTypeError("must be nonnegative")
    return number


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("path", help="MLGR file to read, or - for stdin")
    parser.add_argument("--json", action="store_true", help="emit one JSON object per event")
    parser.add_argument(
        "--max-bytes",
        type=nonnegative,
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
    except (OSError, InputTooLarge) as exc:
        print(f"mlgr: {exc}", file=sys.stderr)
        return 2

    damaged = False
    for event in decode_stream(data):
        damaged = damaged or event.kind != "record"
        if args.json:
            print(json.dumps(event.as_dict(), ensure_ascii=True, separators=(",", ":")))
        else:
            _print_human(event)
    return 1 if damaged else 0


if __name__ == "__main__":
    raise SystemExit(main())
