#!/usr/bin/env python3
"""Offline tests for tools/misc/mlgr_log_prepare.py."""

import io
from pathlib import Path
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mlgr_log_prepare as prepare
import mlgr_slot_decode as slots

START, RESERVED, FAT_SECTORS, LOG_CLUSTER = 64, 2, 1, 5
FAT = START + RESERVED
DATA = FAT + 2 * FAT_SECTORS


def card(slot_count=4):
    """A minimal card with two-sector clusters and the log in clusters 5 and 6."""
    image = bytearray(256 * 512)
    struct.pack_into("<B3xII", image, 446 + 32 + 4, 0x0C, START, 192)
    image[510:512] = b"\x55\xaa"
    boot = START * 512
    struct.pack_into("<HBHB", image, boot + 11, 512, 2, RESERVED, 2)
    struct.pack_into("<IHHI", image, boot + 36, FAT_SECTORS, 0, 0, 2)
    image[boot + 510 : boot + 512] = b"\x55\xaa"
    struct.pack_into("<I", image, FAT * 512 + 8, 0x0FFFFFFF)
    struct.pack_into("<2I", image, FAT * 512 + LOG_CLUSTER * 4, LOG_CLUSTER + 1, 0x0FFFFFFF)
    entry = DATA * 512
    image[entry : entry + 12] = b"MANTOS  LOG\x20"
    struct.pack_into("<HI", image, entry + 26, LOG_CLUSTER, slot_count * 512)
    log = (DATA + (LOG_CLUSTER - 2) * 2) * 512
    image[log : log + slot_count * 512] = prepare.log_bytes(77, slot_count)
    return image


class MlgrLogPrepareTest(unittest.TestCase):
    def test_create_writes_a_marker_and_never_replaces_a_file(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "MANTOS.LOG"
            prepare.create(path, 77, 4)
            data = path.read_bytes()
            events = list(slots.decode_slots(data))
            self.assertEqual([e.kind for e in events], ["record"] + ["unused"] * 3)
            self.assertEqual(events[0].record.run_id, 77)
            with self.assertRaises(FileExistsError):
                prepare.create(path, 78, 4)
            self.assertEqual(path.read_bytes(), data)

    def test_locate_reports_absolute_card_sectors(self):
        self.assertEqual(prepare.locate(io.BytesIO(card())), {
            "first_lba": DATA + (LOG_CLUSTER - 2) * 2,
            "slots": 4,
            "marker_run_id": 77,
            "next_slot": 1,
        })

    def test_locate_rejects_logs_the_native_image_cannot_use(self):
        fragmented = card()
        struct.pack_into("<I", fragmented, FAT * 512 + LOG_CLUSTER * 4, LOG_CLUSTER + 2)
        struct.pack_into("<I", fragmented, FAT * 512 + (LOG_CLUSTER + 2) * 4, 0x0FFFFFFF)
        unmarked = card()
        unmarked[(DATA + (LOG_CLUSTER - 2) * 2) * 512] = 0
        missing = card()
        missing[DATA * 512] = 0xE5
        for image, message in ((fragmented, "fragmented"), (unmarked, "marker"), (missing, "not found")):
            with self.subTest(message), self.assertRaisesRegex(prepare.LayoutError, message):
                prepare.locate(io.BytesIO(image))


if __name__ == "__main__":
    unittest.main()
