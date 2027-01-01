#!/usr/bin/env python3
"""Offline synthetic tests for tools/misc/mlgr_slot_decode.py."""

import io
import json
from pathlib import Path
import subprocess
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mlgr_decode as mlgr
import mlgr_slot_decode as slots


def slot(record: bytes) -> bytes:
    return record + bytes(slots.SLOT_SIZE - len(record))


class MlgrSlotDecodeTest(unittest.TestCase):
    def test_valid_append_like_slots_and_unused_slots(self):
        first = mlgr.encode_record(1, 10, 2, 100, 0, "boot")
        second = mlgr.encode_record(1, 11, 3, 200, 7, "done \u2603")
        data = slot(first) + bytes(slots.SLOT_SIZE) + slot(second)
        events = list(slots.decode_slots(data))
        self.assertEqual([event.kind for event in events], ["record", "unused", "record"])
        self.assertEqual([event.slot for event in events], [0, 1, 2])
        self.assertEqual([event.offset for event in events], [0, 512, 1024])
        self.assertEqual(events[0].record.run_id, 1)
        self.assertEqual(events[0].record.sequence, 10)
        self.assertEqual(events[0].record.stage, 2)
        self.assertEqual(events[0].record.elapsed_micros, 100)
        self.assertEqual(events[0].record.error_code, 0)
        self.assertEqual(events[0].record.payload, "boot")
        self.assertEqual(events[0].record.length, len(first))
        self.assertEqual(events[2].record.payload, "done \u2603")
        self.assertEqual(events[1].as_dict()["type"], "unused")

    def test_empty_input_has_no_slots(self):
        self.assertEqual(list(slots.decode_slots(b"")), [])

    def test_torn_writes_and_trailing_partial_slots_are_damage(self):
        encoded = mlgr.encode_record(1, 1, 0, 0, 0, "t" * mlgr.MAX_PAYLOAD_LEN)
        encoded += bytes(slots.SLOT_SIZE - mlgr.MAX_RECORD_LEN - 1)
        for length in range(1, slots.SLOT_SIZE):
            event = slots.decode_slot(encoded[:length])
            self.assertEqual(event.kind, "damaged", length)
            self.assertEqual(event.slot, 0)
            self.assertEqual(event.length, length)
        event = slots.decode_slot(encoded + bytes(slots.SLOT_SIZE - len(encoded) - 1))
        self.assertEqual(event.error, "partial_slot")
        self.assertEqual(event.kind, "damaged")
        all_zero_tail = slots.decode_slot(bytes(17))
        self.assertEqual(all_zero_tail.error, "partial_slot")
        events = list(slots.decode_slots(slot(encoded) + b"ML"))
        self.assertEqual([item.kind for item in events], ["record", "damaged"])
        self.assertEqual(events[1].slot, 1)
        self.assertEqual(events[1].offset, slots.SLOT_SIZE)
        self.assertEqual(events[1].error, "truncated")

    def test_bad_magic_version_crc_utf8_and_zero_run_id_are_reported(self):
        good = mlgr.encode_record(1, 1, 0, 0, 0, "x")
        bad_magic = b"XXXX" + good[4:]
        bad_version = bytearray(good)
        bad_version[4] = mlgr.VERSION + 1
        bad_crc = bytearray(good)
        bad_crc[-1] ^= 1
        bad_utf8 = bytearray(good)
        bad_utf8[mlgr.HEADER_LEN] = 0xFF
        bad_utf8[-2:] = mlgr.CHECKSUM.pack(mlgr.checksum(bad_utf8[:-2]))
        zero_run = bytearray(good)
        zero_run[6:10] = bytes(4)
        zero_run[-2:] = mlgr.CHECKSUM.pack(mlgr.checksum(zero_run[:-2]))
        cases = [
            (bad_magic, "bad_magic"),
            (bytes(bad_version), "unsupported_version"),
            (bytes(bad_crc), "bad_checksum"),
            (bytes(bad_utf8), "invalid_utf8"),
            (bytes(zero_run), "zero_run_id"),
        ]
        for encoded, error in cases:
            with self.subTest(error=error):
                event = slots.decode_slot(slot(encoded))
                self.assertEqual(event.kind, "damaged")
                self.assertEqual(event.error, error)

    def test_truncated_header_and_oversized_payload_are_damaged(self):
        short_header = mlgr.MAGIC + bytes([mlgr.VERSION, 0]) + bytes(10)
        event = slots.decode_slot(short_header)
        self.assertEqual(event.error, "truncated")
        oversized = bytearray(mlgr.encode_record(1, 1, 0, 0, 0, ""))
        oversized[5] = mlgr.MAX_PAYLOAD_LEN + 1
        event = slots.decode_slot(slot(bytes(oversized)))
        self.assertEqual(event.error, "payload_too_large")

    def test_nonzero_padding_is_never_accepted_or_repaired(self):
        encoded = mlgr.encode_record(1, 1, 0, 0, 0, "ok")
        padded = bytearray(slot(encoded))
        padded[len(encoded)] = 1
        original = bytes(padded)
        event = slots.decode_slot(original)
        self.assertEqual(event.kind, "damaged")
        self.assertEqual(event.error, "nonzero_padding")
        self.assertEqual(padded, bytearray(original))
        second = bytearray(slot(encoded))
        second[-1] = 0x80
        self.assertEqual(slots.decode_slot(bytes(second)).error, "nonzero_padding")

    def test_multiple_slots_continue_after_damage(self):
        good = mlgr.encode_record(1, 1, 0, 0, 0, "good")
        damaged = bytearray(slot(good))
        damaged[-1] = 1
        data = slot(good) + bytes(damaged) + bytes(slots.SLOT_SIZE) + slot(good)
        events = list(slots.decode_slots(data))
        self.assertEqual(
            [event.kind for event in events],
            ["record", "damaged", "unused", "record"],
        )
        self.assertEqual(events[-1].record.sequence, 1)

    def test_invalid_slot_length_is_rejected_without_slicing(self):
        event = slots.decode_slot(bytes(slots.SLOT_SIZE + 1))
        self.assertEqual(event.kind, "damaged")
        self.assertEqual(event.error, "invalid_slot_length")
        with self.assertRaises(TypeError):
            list(slots.decode_slots(bytearray(slots.SLOT_SIZE)))

    def test_bounded_read_detects_overflow_and_short_reads(self):
        self.assertEqual(slots.read_bounded(io.BytesIO(b"1234"), 4), b"1234")
        with self.assertRaises(mlgr.InputTooLarge):
            slots.read_bounded(io.BytesIO(b"12345"), 4)
        with self.assertRaises(mlgr.InputTooLarge):
            slots.read_bounded(io.BytesIO(b"x"), 0)

        class ShortReader:
            def __init__(self, data):
                self.stream = io.BytesIO(data)

            def read(self, maximum):
                return self.stream.read(min(maximum, 2))

        self.assertEqual(slots.read_bounded(ShortReader(b"12345"), 5), b"12345")
        with self.assertRaises(mlgr.InputTooLarge):
            slots.read_bounded(ShortReader(b"123456"), 5)

    def test_cli_human_jsonl_and_exit_status(self):
        script = Path(__file__).with_name("mlgr_slot_decode.py")
        encoded = mlgr.encode_record(7, 9, 2, 100, 0, "ok")
        good = slot(encoded)
        command = [sys.executable, str(script), "-", "--jsonl"]
        valid = subprocess.run(
            command, input=good, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False
        )
        self.assertEqual(valid.returncode, 0, valid.stderr)
        output = json.loads(valid.stdout)
        self.assertEqual(output["type"], "record")
        self.assertEqual(output["slot"], 0)
        self.assertEqual(output["offset"], 0)
        self.assertEqual(output["record"]["run_id"], 7)
        self.assertEqual(output["record"]["sequence"], 9)
        self.assertEqual(output["record_length"], len(encoded))
        unused = subprocess.run(
            command, input=bytes(slots.SLOT_SIZE), stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, check=False,
        )
        self.assertEqual(unused.returncode, 0)
        self.assertEqual(json.loads(unused.stdout)["type"], "unused")
        damaged_data = bytearray(good)
        damaged_data[-1] = 1
        damaged = subprocess.run(
            command, input=bytes(damaged_data), stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, check=False,
        )
        self.assertEqual(damaged.returncode, 1)
        self.assertEqual(json.loads(damaged.stdout)["error"], "nonzero_padding")
        human = subprocess.run(
            [sys.executable, str(script), "-"], input=good,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
        )
        self.assertEqual(human.returncode, 0)
        self.assertIn(b"slot=0", human.stdout)
        self.assertIn(b"payload=\"ok\"", human.stdout)
        bounded = subprocess.run(
            [sys.executable, str(script), "-", "--max-bytes", "1"],
            input=good, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
        )
        self.assertEqual(bounded.returncode, 2)
        self.assertIn(b"exceeds 1 bytes", bounded.stderr)

    def test_cli_file_input_and_missing_file(self):
        script = Path(__file__).with_name("mlgr_slot_decode.py")
        source = Path(__file__)
        result = subprocess.run(
            [sys.executable, str(script), str(source), "--json"],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
        )
        self.assertEqual(result.returncode, 1)
        first = json.loads(result.stdout.splitlines()[0])
        self.assertEqual(first["type"], "damaged")
        self.assertEqual(first["slot"], 0)
        missing_path = source.with_name("mlgr_slot_decode_absent_input.bin")
        missing = subprocess.run(
            [sys.executable, str(script), str(missing_path)], stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, check=False,
        )
        self.assertEqual(missing.returncode, 2)
        self.assertIn(b"mlgr-slot:", missing.stderr)


if __name__ == "__main__":
    unittest.main()
