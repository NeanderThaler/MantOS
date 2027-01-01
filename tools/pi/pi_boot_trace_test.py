from contextlib import redirect_stderr, redirect_stdout
import io
from pathlib import Path
import stat
import struct
import unittest
from unittest.mock import Mock, patch
import zlib

import pi_boot_trace as trace


def checkpoint(stage, *, magic=b"MTLG", version=1, outcome=1, error=255, run=42,
               sequence=None, elapsed=100, reserved=0):
    body = struct.pack(
        "<4sBBBBIIIII", magic, version, stage, outcome, error, run,
        stage if sequence is None else sequence, elapsed, 0x89ABCDEF, reserved,
    )
    return body + struct.pack("<I", zlib.crc32(body))


def snapshot(*records):
    return b"".join(records).ljust(512, b"\0")


class DecodeTests(unittest.TestCase):
    def test_complete_and_partial_prefixes(self):
        partial = snapshot(checkpoint(0), checkpoint(1, elapsed=11_999_999))
        records = trace.decode_trace(partial, expected_run=42)
        self.assertEqual(len(records), 2)
        self.assertEqual(records[-1], trace.Record(1, None, 11_999_999, 0x89ABCDEF, 42))
        with self.assertRaises(AttributeError):
            records[-1].stage = 3
        complete = snapshot(*(checkpoint(i) for i in range(7)))
        self.assertEqual([r.stage for r in trace.decode_trace(complete)], list(range(7)))

    def test_wrong_or_mixed_runs(self):
        with self.assertRaisesRegex(ValueError, "stale"):
            trace.decode_trace(snapshot(checkpoint(0)), expected_run=43)
        with self.assertRaisesRegex(ValueError, "mixed"):
            trace.decode_trace(snapshot(checkpoint(0), checkpoint(1, run=43)))

    def test_empty_truncated_oversized_torn_or_corrupt(self):
        first = checkpoint(0)
        valid = snapshot(first)
        for data in (
            b"", bytes(512), valid[:-1], valid + b"\0",
            snapshot(first, checkpoint(1)[:17]),
            snapshot(first, bytes(32), checkpoint(2)), valid[:-1] + b"\1",
        ):
            with self.subTest(data=data[:64]), self.assertRaises(ValueError):
                trace.decode_trace(data)
        damaged = bytearray(valid)
        damaged[20] ^= 1
        with self.assertRaisesRegex(ValueError, "checksum"):
            trace.decode_trace(bytes(damaged))

    def test_rejects_malformed_records_even_with_valid_crc(self):
        for fields in (
            dict(magic=b"NOPE"), dict(version=2), dict(outcome=0), dict(error=0),
            dict(outcome=2, error=8), dict(run=0), dict(sequence=2), dict(reserved=1),
            dict(elapsed=99), dict(elapsed=12_000_000),
        ):
            with self.subTest(fields=fields), self.assertRaises(ValueError):
                trace.decode_trace(snapshot(checkpoint(0), checkpoint(1, **fields)))

    def test_stage_order_and_terminal_checkpoints(self):
        for data in (
            snapshot(checkpoint(1)), snapshot(checkpoint(0), checkpoint(0)),
            snapshot(checkpoint(0, outcome=2, error=7), checkpoint(1)),
            snapshot(*(checkpoint(i) for i in range(8))),
        ):
            with self.assertRaises(ValueError):
                trace.decode_trace(data)


class CliTests(unittest.TestCase):
    def test_reports_latest_checkpoint_and_failing_error_zero(self):
        cases = (
            (snapshot(checkpoint(0)), 1, "incomplete", "stage 0 (entry)"),
            (snapshot(checkpoint(0), checkpoint(1, outcome=2, error=0)),
             1, "failed: usb::Error::Timeout", "stage 1 (device tree)"),
            (snapshot(*(checkpoint(i) for i in range(7))), 0, "complete", "stage 6 (frames)"),
            (snapshot(checkpoint(0, run=43)), 2, "invalid snapshot", "stale"),
        )
        for data, code, status, reason in cases:
            output = io.StringIO()
            with self.subTest(status=status), patch.object(trace, "read_snapshot", return_value=data):
                with redirect_stdout(output), redirect_stderr(output):
                    self.assertEqual(trace.main(["trace.bin", "--expect-run", "0x2a"]), code)
                self.assertTrue(output.getvalue().startswith(status))
                self.assertIn(reason, output.getvalue())

    def test_rejects_nonregular_links_and_oversized_before_open(self):
        with patch.object(trace.os, "open") as opened:
            for path in (Path("."), Path(__file__)):
                with self.assertRaises(ValueError):
                    trace.read_snapshot(path)
            with patch.object(Path, "lstat", return_value=Mock(st_mode=stat.S_IFLNK)):
                with self.assertRaisesRegex(ValueError, "symlink"):
                    trace.read_snapshot(Path("link"))
            opened.assert_not_called()

    def test_bounds_read_and_detects_growth(self):
        info = Mock(st_mode=stat.S_IFREG, st_size=512, st_file_attributes=0)
        with (
            patch.object(Path, "lstat", return_value=info),
            patch.object(trace.os, "open", return_value=123),
            patch.object(trace.os, "fstat", return_value=info),
            patch.object(trace.os, "read", return_value=snapshot(checkpoint(0)) + b"\0") as read,
            patch.object(trace.os, "close") as close,
        ):
            with self.assertRaisesRegex(ValueError, "513"):
                trace.decode_trace(trace.read_snapshot(Path("trace.bin")))
            read.assert_called_once_with(123, 513)
            close.assert_called_once_with(123)


if __name__ == "__main__":
    unittest.main()
