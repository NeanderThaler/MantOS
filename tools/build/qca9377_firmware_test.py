import hashlib
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest import mock
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent / "proprietary"))
import common
import fetch_proprietary
import qca9377_firmware as firmware


WLAN_NAME = "fwuAC430mu_wlan_w8.bin"
OTP_NAME = "fwuAC430mu_otp_w8.bin"
BOARD_NAME = "fwuAC430mu_bdata_w8.bin"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def make_container(elements):
    output = bytearray(
        firmware.MAGIC.ljust((len(firmware.MAGIC) + 3) & ~3, b"\0")
    )
    for ie_id, data in elements:
        output += struct.pack("<II", ie_id, len(data))
        output += data
        output += b"\0" * (-len(data) & 3)
    return bytes(output)


class FirmwareConversionTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(
            dir=Path(__file__).resolve().parent
        )
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)

        self.wlan = b"SGMT" + b"wlan fixture"
        self.otp = b"SGMT" + b"otp fixture"
        self.board = b"B" * firmware.BOARD_SIZE
        self.avm = {
            WLAN_NAME: self.wlan,
            OTP_NAME: self.otp,
            BOARD_NAME: self.board,
        }
        self.elements = [
            (firmware.IE_VERSION, b"old version"),
            (firmware.IE_FW_IMAGE, b"old firmware"),
            (firmware.IE_OTP_IMAGE, b"old otp"),
            (7, b"preserve me"),
        ]
        self.sdio = make_container(self.elements)
        self.expected_firmware = make_container(
            [
                (firmware.IE_VERSION, firmware.FIRMWARE_LABEL),
                (firmware.IE_FW_IMAGE, self.wlan),
                (firmware.IE_OTP_IMAGE, self.otp),
                (7, b"preserve me"),
            ]
        )

        self.sdio_path = self.root / "sdio.bin"
        self.sdio_path.write_bytes(self.sdio)
        self.archive_path = self.root / "avm.zip"
        self.write_archive(self.archive_path, self.avm)
        self.destination = self.root / "output"

        patches = [
            mock.patch.object(firmware, "SDIO_SIZE", len(self.sdio)),
            mock.patch.object(firmware, "SDIO_SHA256", digest(self.sdio)),
            mock.patch.object(
                firmware, "AVM_ARCHIVE_SIZE", self.archive_path.stat().st_size
            ),
            mock.patch.object(
                firmware,
                "AVM_ARCHIVE_SHA256",
                digest(self.archive_path.read_bytes()),
            ),
            mock.patch.dict(
                firmware.AVM_FILES,
                {
                    name: (len(data), digest(data))
                    for name, data in self.avm.items()
                },
                clear=True,
            ),
            mock.patch.dict(
                firmware.OUTPUTS,
                {
                    "firmware.bin": (
                        len(self.expected_firmware),
                        digest(self.expected_firmware),
                    ),
                    "board.bin": (len(self.board), digest(self.board)),
                },
                clear=True,
            ),
        ]
        for patcher in patches:
            patcher.start()
            self.addCleanup(patcher.stop)

    @staticmethod
    def write_archive(path, files):
        with zipfile.ZipFile(path, "w") as package:
            for name, data in files.items():
                package.writestr(name, data)

    def write_old_outputs(self):
        self.destination.mkdir(parents=True, exist_ok=True)
        (self.destination / "firmware.bin").write_bytes(b"old firmware")
        (self.destination / "board.bin").write_bytes(b"old board")

    def assert_old_outputs(self):
        self.assertEqual(
            (self.destination / "firmware.bin").read_bytes(), b"old firmware"
        )
        self.assertEqual(
            (self.destination / "board.bin").read_bytes(), b"old board"
        )

    def test_convert_replaces_avm_images_and_preserves_other_ies(self):
        converted, board = firmware.convert(self.sdio, self.avm)
        self.assertEqual(converted, self.expected_firmware)
        self.assertEqual(board, self.board)
        self.assertEqual(
            firmware.parse_container(converted),
            [
                (firmware.IE_VERSION, firmware.FIRMWARE_LABEL),
                (firmware.IE_FW_IMAGE, self.wlan),
                (firmware.IE_OTP_IMAGE, self.otp),
                (7, b"preserve me"),
            ],
        )

    def test_fetch_converts_verified_download_and_archive(self):
        self.write_old_outputs()
        with mock.patch.object(
            firmware, "download", return_value=self.sdio
        ) as download:
            firmware.fetch(self.destination, avm_archive=self.archive_path)
        download.assert_called_once_with(firmware.SDIO_URL)
        self.assertEqual(
            (self.destination / "firmware.bin").read_bytes(),
            self.expected_firmware,
        )
        self.assertEqual((self.destination / "board.bin").read_bytes(), self.board)

    def test_cache_holds_inputs_and_pair_and_needs_no_network_afterwards(self):
        cache = self.root / "cache"
        folder = cache / fetch_proprietary.DEVICES["pc"]
        folder.mkdir(parents=True)
        (folder / firmware.AVM_ARCHIVE_NAME).write_bytes(self.archive_path.read_bytes())
        with mock.patch.object(common, "download", return_value=self.sdio) as download:
            self.assertEqual(fetch_proprietary.fetch("pc", cache), folder)
        download.assert_called_once_with(firmware.SDIO_URL)
        self.assertEqual((folder / "firmware.bin").read_bytes(), self.expected_firmware)
        self.assertEqual((folder / OTP_NAME).read_bytes(), self.otp)

        (folder / "firmware.bin").write_bytes(b"damaged")
        with mock.patch.object(common, "download") as download:
            fetch_proprietary.fetch("pc", cache)
            self.assertEqual((folder / "firmware.bin").read_bytes(), self.expected_firmware)
            with mock.patch.object(firmware, "convert") as convert:
                fetch_proprietary.fetch("pc", cache)
        download.assert_not_called()
        convert.assert_not_called()

    def test_parse_container_rejects_malformed_and_truncated_inputs(self):
        header = firmware.MAGIC.ljust(12, b"\0")
        cases = {
            "bad magic": b"not a container",
            "truncated header": firmware.MAGIC,
            "truncated IE header": header + b"\x01",
            "truncated IE payload": header
            + struct.pack("<II", firmware.IE_FW_IMAGE, 20)
            + b"short",
            "truncated IE padding": header
            + struct.pack("<II", firmware.IE_FW_IMAGE, 1)
            + b"x",
            "no IEs": header,
        }
        for name, blob in cases.items():
            with self.subTest(name=name):
                with self.assertRaises(ValueError):
                    firmware.parse_container(blob)

    def test_parse_container_rejects_duplicate_ies(self):
        blob = make_container([(firmware.IE_FW_IMAGE, b"a")] * 2)
        with self.assertRaisesRegex(ValueError, "duplicate"):
            firmware.parse_container(blob)

    def test_convert_requires_version_firmware_and_otp_ies(self):
        for missing in (
            firmware.IE_VERSION,
            firmware.IE_FW_IMAGE,
            firmware.IE_OTP_IMAGE,
        ):
            elements = [item for item in self.elements if item[0] != missing]
            with self.subTest(missing=missing):
                with self.assertRaisesRegex(ValueError, "lacks IEs"):
                    firmware.convert(make_container(elements), self.avm)

    def test_convert_rejects_invalid_sgmt_images(self):
        for name in (WLAN_NAME, OTP_NAME):
            for value in (b"", b"NOT-SGMT", b"SGMT"):
                avm = dict(self.avm)
                avm[name] = value
                with self.subTest(name=name, value=value):
                    with self.assertRaisesRegex(ValueError, "SGMT"):
                        firmware.convert(self.sdio, avm)

    def test_convert_rejects_invalid_board_sizes(self):
        for value in (b"short", b"B" * (firmware.BOARD_SIZE + 1)):
            avm = dict(self.avm)
            avm[BOARD_NAME] = value
            with self.subTest(size=len(value)):
                with self.assertRaisesRegex(ValueError, "expected 8124"):
                    firmware.convert(self.sdio, avm)

    def test_archive_hash_mismatch_preserves_existing_outputs(self):
        self.write_old_outputs()
        with mock.patch.object(firmware, "AVM_ARCHIVE_SHA256", "0" * 64):
            with self.assertRaises(ValueError):
                firmware.fetch(
                    self.destination,
                    avm_archive=self.archive_path,
                    sdio=self.sdio_path,
                )
        self.assert_old_outputs()

    def test_archive_member_hash_mismatch_preserves_existing_outputs(self):
        self.write_old_outputs()
        files = {
            name: (len(data), digest(data)) for name, data in self.avm.items()
        }
        files[OTP_NAME] = (len(self.otp), "0" * 64)
        with mock.patch.dict(firmware.AVM_FILES, files, clear=True):
            with self.assertRaises(ValueError):
                firmware.fetch(
                    self.destination,
                    avm_archive=self.archive_path,
                    sdio=self.sdio_path,
                )
        self.assert_old_outputs()

    def test_output_hash_mismatch_preserves_existing_outputs(self):
        self.write_old_outputs()
        outputs = dict(firmware.OUTPUTS)
        outputs["firmware.bin"] = (len(self.expected_firmware), "0" * 64)
        with mock.patch.dict(firmware.OUTPUTS, outputs, clear=True):
            with self.assertRaises(ValueError):
                firmware.fetch(
                    self.destination,
                    avm_archive=self.archive_path,
                    sdio=self.sdio_path,
                )
        self.assert_old_outputs()

    def test_fetch_rejects_malformed_container_without_replacing_outputs(self):
        self.write_old_outputs()
        malformed = b"not a container"
        self.sdio_path.write_bytes(malformed)
        with mock.patch.object(firmware, "SDIO_SIZE", len(malformed)), mock.patch.object(
            firmware, "SDIO_SHA256", digest(malformed)
        ):
            with self.assertRaises(ValueError):
                firmware.fetch(
                    self.destination,
                    avm_archive=self.archive_path,
                    sdio=self.sdio_path,
                )
        self.assert_old_outputs()

    def test_missing_archive_member_is_rejected(self):
        files = dict(self.avm)
        del files[OTP_NAME]
        self.write_archive(self.archive_path, files)
        with mock.patch.object(
            firmware, "AVM_ARCHIVE_SIZE", self.archive_path.stat().st_size
        ), mock.patch.object(
            firmware,
            "AVM_ARCHIVE_SHA256",
            digest(self.archive_path.read_bytes()),
        ):
            with self.assertRaisesRegex(ValueError, "missing"):
                firmware.fetch(
                    self.destination,
                    avm_archive=self.archive_path,
                    sdio=self.sdio_path,
                )

    def test_invalid_zip_is_rejected(self):
        self.archive_path.write_bytes(b"not a zip")
        with mock.patch.object(
            firmware, "AVM_ARCHIVE_SIZE", self.archive_path.stat().st_size
        ), mock.patch.object(
            firmware,
            "AVM_ARCHIVE_SHA256",
            digest(self.archive_path.read_bytes()),
        ):
            with self.assertRaisesRegex(ValueError, "not a valid ZIP"):
                firmware.read_avm_archive(self.archive_path)

    def test_offline_mode_verifies_existing_pair_without_download(self):
        self.destination.mkdir(parents=True)
        (self.destination / "firmware.bin").write_bytes(self.expected_firmware)
        (self.destination / "board.bin").write_bytes(self.board)
        with mock.patch.object(firmware, "download") as download:
            firmware.fetch(self.destination, offline=True)
        download.assert_not_called()

    def test_offline_mode_rejects_missing_or_damaged_files(self):
        with self.assertRaises(FileNotFoundError):
            firmware.fetch(self.destination, offline=True)
        self.destination.mkdir(parents=True, exist_ok=True)
        (self.destination / "firmware.bin").write_bytes(self.expected_firmware)
        (self.destination / "board.bin").write_bytes(b"damaged")
        with self.assertRaises(ValueError):
            firmware.fetch(self.destination, offline=True)


if __name__ == "__main__":
    unittest.main()
