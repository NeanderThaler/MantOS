import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from validate_elf import ElfValidationError, PT_DYNAMIC, PT_LOAD, USER_START, validate_elf


FILE_OFFSET = 0x100


def make_image():
    data = bytearray(FILE_OFFSET + 8)
    identifier = b"\x7fELF" + bytes([2, 1, 1, 0]) + bytes(8)
    struct.pack_into(
        "<16sHHIQQQIHHHHHH",
        data,
        0,
        identifier,
        2,
        62,
        1,
        USER_START,
        64,
        0,
        0,
        64,
        56,
        1,
        64,
        0,
        0,
    )
    struct.pack_into(
        "<IIQQQQQQ",
        data,
        64,
        PT_LOAD,
        5,
        FILE_OFFSET,
        USER_START,
        USER_START,
        4,
        8,
        0x100,
    )
    return data


class ValidateElfTests(unittest.TestCase):
    def test_accepts_static_image(self):
        validate_elf(make_image())

    def test_rejects_dynamic_segment(self):
        data = make_image()
        struct.pack_into("<H", data, 56, 2)
        struct.pack_into(
            "<IIQQQQQQ", data, 64 + 56, PT_DYNAMIC, 0, 0, 0, 0, 0, 0, 0
        )
        with self.assertRaises(ElfValidationError):
            validate_elf(data)

    def test_rejects_file_data_outside_image(self):
        data = make_image()
        struct.pack_into("<Q", data, 64 + 8, len(data))
        with self.assertRaises(ElfValidationError):
            validate_elf(data)

    def test_rejects_entry_outside_executable_segment(self):
        data = make_image()
        struct.pack_into("<Q", data, 24, USER_START + 0x1000)
        with self.assertRaises(ElfValidationError):
            validate_elf(data)

    def test_rejects_overlapping_segments(self):
        data = make_image()
        struct.pack_into("<H", data, 56, 2)
        struct.pack_into(
            "<IIQQQQQQ",
            data,
            64 + 56,
            PT_LOAD,
            5,
            FILE_OFFSET,
            USER_START + 4,
            USER_START + 4,
            4,
            4,
            0,
        )
        with self.assertRaises(ElfValidationError):
            validate_elf(data)


if __name__ == "__main__":
    unittest.main()
