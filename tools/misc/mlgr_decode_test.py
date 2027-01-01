#!/usr/bin/env python3
"""Offline synthetic tests for tools/misc/mlgr_decode.py."""

import io
import json
from pathlib import Path
import random
import subprocess
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mlgr_decode as mlgr


class MlgrDecodeTest(unittest.TestCase):
    def test_concatenated_records_preserve_all_metadata(self):
        first = mlgr.encode_record(0x01020304, 7, 9, 5000, 0, "boot \u2603")
        second = mlgr.encode_record(0x01020304, 8, 10, 6000, 42, "done")
        events = list(mlgr.decode_stream(first + second))
        self.assertEqual([event.kind for event in events], ["record", "record"])
        self.assertEqual(events[0].offset, 0)
        self.assertEqual(events[0].length, len(first))
        self.assertEqual(events[0].record.run_id, 0x01020304)
        self.assertEqual(events[0].record.sequence, 7)
        self.assertEqual(events[0].record.stage, 9)
        self.assertEqual(events[0].record.elapsed_micros, 5000)
        self.assertEqual(events[0].record.error_code, 0)
        self.assertEqual(events[0].record.payload, "boot \u2603")
        self.assertEqual(events[1].offset, len(first))
        self.assertEqual(events[1].record.sequence, 8)
        self.assertEqual(events[1].record.error_code, 42)
        self.assertEqual(mlgr.checksum(b"123456789"), 0x29B1)

    def test_strict_record_rejects_trailing_and_truncated_bytes(self):
        encoded = mlgr.encode_record(1, 0, 0, 0, 0, "abc")
        with self.assertRaises(mlgr.RecordError) as caught:
            mlgr.decode_record(encoded + b"x")
        self.assertEqual(caught.exception.code, "trailing_bytes")
        for length in range(len(encoded)):
            with self.assertRaises(mlgr.RecordError) as caught:
                mlgr.decode_record(encoded[:length])
            self.assertEqual(caught.exception.code, "truncated")

    def test_garbage_bad_crc_and_later_record_are_reported(self):
        good = mlgr.encode_record(1, 1, 0, 0, 0, "good")
        bad = bytearray(mlgr.encode_record(2, 2, 0, 0, 0, "bad crc"))
        bad[mlgr.HEADER_LEN] ^= 1
        events = list(mlgr.decode_stream(b"junk" + bytes(bad) + good))
        self.assertEqual(events[0].kind, "garbage")
        self.assertEqual(events[0].length, 4)
        self.assertEqual(events[1].kind, "invalid")
        self.assertEqual(events[1].error, "bad_checksum")
        self.assertEqual(events[2].kind, "record")
        self.assertEqual(events[2].record.payload, "good")

    def test_invalid_headers_resynchronize_at_next_magic(self):
        bad_version = bytearray(mlgr.encode_record(1, 1, 0, 0, 0, "bad"))
        bad_version[4] = mlgr.VERSION + 1
        oversized = bytearray(mlgr.encode_record(1, 1, 0, 0, 0, ""))
        oversized[5] = mlgr.MAX_PAYLOAD_LEN + 1
        good = mlgr.encode_record(2, 2, 0, 0, 0, "good")
        events = list(mlgr.decode_stream(bytes(bad_version) + bytes(oversized) + good))
        self.assertEqual([event.kind for event in events], ["invalid", "invalid", "record"])
        self.assertEqual(events[0].error, "unsupported_version")
        self.assertEqual(events[1].error, "payload_too_large")
        self.assertEqual(events[2].record.payload, "good")

    def test_corrupted_length_recovers_at_next_magic(self):
        bad = mlgr.encode_record(1, 1, 0, 0, 0, "bad")
        good = mlgr.encode_record(2, 2, 0, 0, 0, "good")
        bad = bad[:5] + bytes([10]) + bad[6:]
        events = list(mlgr.decode_stream(bad + good))
        self.assertEqual([event.kind for event in events], ["invalid", "record"])
        self.assertEqual(events[0].error, "bad_checksum")
        self.assertEqual(events[0].length, len(bad))
        self.assertEqual(events[1].record.payload, "good")

    def test_torn_tails_cover_header_payload_and_checksum(self):
        encoded = mlgr.encode_record(1, 1, 0, 0, 0, "torn payload")
        self.assertEqual(list(mlgr.decode_stream(b"")), [])
        for length in range(1, len(encoded)):
            events = list(mlgr.decode_stream(encoded[:length]))
            self.assertEqual(len(events), 1, length)
            self.assertEqual(events[0].kind, "truncated", length)
            self.assertEqual(events[0].offset, 0)
            self.assertEqual(events[0].length, length)

    def test_torn_candidate_does_not_hide_later_valid_record(self):
        good = mlgr.encode_record(2, 2, 0, 0, 0, "good")
        # A valid magic with a falsely large declared payload is incomplete.
        header = bytearray(mlgr.HEADER.pack(
            mlgr.MAGIC, mlgr.VERSION, mlgr.MAX_PAYLOAD_LEN,
            1, 1, 0, 0, 0,
        ))
        events = list(mlgr.decode_stream(bytes(header) + good))
        self.assertEqual([event.kind for event in events], ["invalid", "record"])
        self.assertEqual(events[0].error, "truncated")
        self.assertEqual(events[1].record.payload, "good")

    def test_trailing_garbage_and_partial_magic(self):
        encoded = mlgr.encode_record(1, 1, 0, 0, 0, "ok")
        events = list(mlgr.decode_stream(encoded + b"junkM"))
        self.assertEqual([event.kind for event in events], ["record", "garbage", "truncated"])
        self.assertEqual(events[1].offset, len(encoded))
        self.assertEqual(events[1].length, 4)
        self.assertEqual(events[2].offset, len(encoded) + 4)
        self.assertEqual(events[2].length, 1)
        self.assertEqual(
            list(mlgr.decode_stream(b"not an mlgr stream")),
            [mlgr.StreamEvent("garbage", 0, 18)],
        )

    def test_invalid_utf8_and_zero_run_id_are_invalid_events(self):
        invalid_utf8 = bytearray(mlgr.encode_record(1, 1, 0, 0, 0, "x"))
        invalid_utf8[mlgr.HEADER_LEN] = 0xFF
        invalid_utf8[-2:] = mlgr.CHECKSUM.pack(mlgr.checksum(invalid_utf8[:-2]))
        zero_run = bytearray(mlgr.encode_record(1, 1, 0, 0, 0, ""))
        zero_run[6:10] = b"\0" * 4
        zero_run[-2:] = mlgr.CHECKSUM.pack(mlgr.checksum(zero_run[:-2]))
        events = list(mlgr.decode_stream(bytes(invalid_utf8) + bytes(zero_run)))
        self.assertEqual([event.error for event in events], ["invalid_utf8", "zero_run_id"])

    def test_bounded_read_detects_overflow(self):
        self.assertEqual(mlgr.read_bounded(io.BytesIO(b"1234"), 4), b"1234")
        with self.assertRaises(mlgr.InputTooLarge):
            mlgr.read_bounded(io.BytesIO(b"12345"), 4)
        with self.assertRaises(mlgr.InputTooLarge):
            mlgr.read_bounded(io.BytesIO(b"x"), 0)

    def test_bounded_read_handles_short_reads(self):
        class ShortReader:
            def __init__(self, data):
                self.stream = io.BytesIO(data)

            def read(self, maximum):
                return self.stream.read(min(maximum, 2))

        self.assertEqual(mlgr.read_bounded(ShortReader(b"12345"), 5), b"12345")
        with self.assertRaises(mlgr.InputTooLarge):
            mlgr.read_bounded(ShortReader(b"123456"), 5)

    def test_arbitrary_inputs_always_make_progress(self):
        generator = random.Random(0x4D4C4752)
        for _ in range(100):
            data = bytes(generator.randrange(256) for _ in range(generator.randrange(100)))
            offset = 0
            count = 0
            for event in mlgr.decode_stream(data):
                self.assertGreater(event.length, 0)
                self.assertEqual(event.offset, offset)
                offset += event.length
                count += 1
                self.assertLessEqual(count, len(data) + 1)
            self.assertEqual(offset, len(data))

    def test_cli_json_and_exit_status(self):
        script = Path(__file__).with_name("mlgr_decode.py")
        good = mlgr.encode_record(7, 9, 2, 100, 0, "ok")
        command = [sys.executable, str(script), "-", "--json"]
        valid = subprocess.run(command, input=good, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
        self.assertEqual(valid.returncode, 0, valid.stderr)
        output = json.loads(valid.stdout)
        self.assertEqual(output["type"], "record")
        self.assertEqual(output["record"]["run_id"], 7)
        damaged = subprocess.run(
            command, input=good + b"garbage", stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, check=False,
        )
        self.assertEqual(damaged.returncode, 1)
        self.assertEqual(json.loads(damaged.stdout.splitlines()[-1])["type"], "garbage")
        bounded = subprocess.run(
            [sys.executable, str(script), "-", "--max-bytes", "1"],
            input=good, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
        )
        self.assertEqual(bounded.returncode, 2)
        self.assertIn(b"exceeds 1 bytes", bounded.stderr)


if __name__ == "__main__":
    unittest.main()
