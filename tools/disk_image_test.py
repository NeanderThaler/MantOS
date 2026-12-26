import contextlib
import io
import os
from pathlib import Path
import struct
import tempfile
import unittest

from tools import disk_image as disk


class DiskImageTest(unittest.TestCase):
    def setUp(self):
        self.tempdir = tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent)
        self.addCleanup(self.tempdir.cleanup)
        self.image = Path(self.tempdir.name) / "disk.img"
        with self.image.open("wb") as output:
            output.truncate(140000 * disk.SECTOR_SIZE)
        mbr = bytearray(disk.SECTOR_SIZE)
        mbr[510:512] = disk.SIGNATURE
        with disk.RawImage(self.image, writable=True) as raw:
            raw.write_sector(0, bytes(mbr))
        disk.create_partition(
            self.image, 0, 0x0C, 2048, 131072, bootable=True)

    def sector(self, lba):
        with disk.RawImage(self.image) as image:
            return image.read_sector(lba)

    def test_list_create_resize_and_delete_preserve_mbr(self):
        partitions = disk.list_partitions(self.image)
        self.assertEqual(len(partitions), 1)
        self.assertEqual(partitions[0].index, 0)
        self.assertTrue(partitions[0].bootable)
        self.assertEqual(partitions[0].partition_type, 0x0C)

        partition = disk.create_partition(
            self.image, 2, 0x83, 139000, 500)
        self.assertFalse(partition.bootable)
        disk.resize_partition(self.image, 0, 130000)
        resized = disk.list_partitions(self.image)[0]
        self.assertEqual(resized.sector_count, 130000)
        self.assertEqual(resized.start_lba, 2048)

        before = self.sector(0)
        disk.delete_partition(self.image, 0)
        after = self.sector(0)
        self.assertEqual(after[446:462], bytes(16))
        self.assertEqual(after[462:478], before[462:478])
        self.assertEqual(after[510:512], disk.SIGNATURE)

    def test_invalid_partition_requests_leave_image_unchanged(self):
        before = self.sector(0)
        cases = [
            lambda: disk.create_partition(self.image, 4, 0x0C, 200000, 100),
            lambda: disk.create_partition(self.image, 1, 0x100, 200000, 100),
            lambda: disk.create_partition(self.image, 1, 0x0C, 0, 100),
            lambda: disk.create_partition(self.image, 1, 0x0C, 200000, 0),
            lambda: disk.create_partition(self.image, 1, 0x0F, 200000, 100),
            lambda: disk.create_partition(self.image, 1, 0xEE, 200000, 100),
            lambda: disk.create_partition(self.image, 1, 0x0C, 2000, 100),
            lambda: disk.create_partition(self.image, 1, 0x0C, 200000, 1000),
            lambda: disk.create_partition(self.image, 0, 0x0C, 200000, 100),
            lambda: disk.delete_partition(self.image, 2),
            lambda: disk.resize_partition(self.image, 0, 0),
            lambda: disk.resize_partition(self.image, 0, 139000),
        ]
        for operation in cases:
            with self.subTest(operation=operation):
                with self.assertRaises(disk.DiskImageError):
                    operation()
        self.assertEqual(self.sector(0), before)

    def test_format_fat32_creates_readable_filesystem_structures(self):
        mbr_before = self.sector(0)
        result = disk.format_fat32(self.image, 0)
        self.assertGreaterEqual(result["cluster_count"], disk.FAT32_MIN_CLUSTERS)
        self.assertEqual(self.sector(0), mbr_before)

        boot = self.sector(2048)
        self.assertEqual(boot[0:3], b"\xeb\x58\x90")
        self.assertEqual(boot[510:512], disk.SIGNATURE)
        self.assertEqual(struct.unpack_from("<H", boot, 11)[0], 512)
        self.assertEqual(struct.unpack_from("<H", boot, 19)[0], 0)
        self.assertEqual(struct.unpack_from("<I", boot, 32)[0], 131072)
        spc = boot[13]
        reserved = struct.unpack_from("<H", boot, 14)[0]
        fat_count = boot[16]
        fat_sectors = struct.unpack_from("<I", boot, 36)[0]
        root_cluster = struct.unpack_from("<I", boot, 44)[0]
        self.assertEqual(reserved, disk.RESERVED_SECTORS)
        self.assertEqual(fat_count, disk.FAT_COUNT)
        self.assertEqual(root_cluster, 2)

        data_start = reserved + fat_count * fat_sectors
        clusters = (131072 - data_start) // spc
        self.assertEqual(clusters, result["cluster_count"])
        self.assertGreaterEqual(clusters, disk.FAT32_MIN_CLUSTERS)
        for fat_index in range(fat_count):
            fat_lba = 2048 + reserved + fat_index * fat_sectors
            fat = self.sector(fat_lba)
            self.assertEqual(
                struct.unpack_from("<III", fat, 0),
                (0x0FFFFFF8, 0xFFFFFFFF, 0x0FFFFFFF))
            self.assertEqual(fat[12:], bytes(500))

        self.assertEqual(self.sector(2048 + 6), boot)
        for relative in (1, 7):
            fsinfo = self.sector(2048 + relative)
            self.assertEqual(fsinfo, disk._fsinfo_sector(clusters))
            self.assertEqual(struct.unpack_from("<I", fsinfo, 0)[0], 0x41615252)
            self.assertEqual(struct.unpack_from("<I", fsinfo, 484)[0], 0x61417272)
            self.assertEqual(struct.unpack_from("<I", fsinfo, 488)[0], clusters - 1)
            self.assertEqual(struct.unpack_from("<I", fsinfo, 492)[0], 3)
            self.assertEqual(fsinfo[510:512], disk.SIGNATURE)

        root = self.sector(2048 + data_start)
        self.assertEqual(root, bytes(512))

    def test_format_rejects_non_fat32_and_invalid_geometry(self):
        disk.create_partition(self.image, 1, 0x83, 139000, 500)
        before = self.image.read_bytes()
        with self.assertRaises(disk.DiskImageError):
            disk.format_fat32(self.image, 1)
        with self.assertRaises(disk.DiskImageError):
            disk.format_fat32(self.image, 0, sectors_per_cluster=3)
        with self.assertRaises(disk.DiskImageError):
            disk.format_fat32(self.image, 0, sectors_per_cluster=128)
        with self.assertRaises(disk.DiskImageError):
            disk.format_fat32(self.image, 0, sectors_per_cluster=True)
        self.assertEqual(self.image.read_bytes(), before)

    def test_large_sparse_image_geometry_is_supported(self):
        spc, fat_sectors, clusters = disk._choose_geometry(disk.MAX_U32)
        self.assertIn(spc, (1, 2, 4, 8, 16, 32, 64, 128))
        self.assertGreaterEqual(clusters, disk.FAT32_MIN_CLUSTERS)
        self.assertLessEqual(clusters, disk.FAT32_MAX_CLUSTERS)
        self.assertLessEqual((clusters + 2) * 4, fat_sectors * 512)

    def test_bad_signature_and_invalid_image_size_are_rejected(self):
        with disk.RawImage(self.image, writable=True) as raw:
            raw.write_sector(0, bytes(512))
        with self.assertRaisesRegex(disk.DiskImageError, "signature"):
            disk.list_partitions(self.image)
        self.image.write_bytes(b"short")
        with self.assertRaises(disk.DiskImageError):
            disk.list_partitions(self.image)

    def test_cli_round_trip_and_invalid_input(self):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            result = disk.main(["list", os.fspath(self.image)])
        self.assertEqual(result, 0)
        self.assertIn("type=0x0c", output.getvalue())
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit) as invalid_integer:
                disk.main(["resize", os.fspath(self.image), "0", "bad"])
            self.assertEqual(invalid_integer.exception.code, 2)
            self.assertEqual(disk.main(["delete", os.fspath(self.image), "4"]), 2)


if __name__ == "__main__":
    unittest.main()
