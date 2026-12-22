#!/usr/bin/env python3
"""Focused, offline tests for pi_preflight; no hardware access is used."""

import hashlib
import os
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import pi_preflight as preflight


class PreflightTests(unittest.TestCase):
    def setUp(self):
        self._temporary = tempfile.TemporaryDirectory(prefix="pi_preflight_test_")
        self.root = Path(self._temporary.name)
        self.firmware = self.root / "firmware"
        self.firmware.mkdir()
        self.contents = {
            name: (name.encode("ascii") + b"\n") for name in preflight.BASELINE_FILENAMES
        }
        for name, content in self.contents.items():
            (self.firmware / name).write_bytes(content)
        self.hashes = {
            name: hashlib.sha256(content).hexdigest()
            for name, content in self.contents.items()
        }
        self.candidate = self.root / "candidate.img"
        self.candidate.write_bytes(b"approved candidate\n")
        self.candidate_hash = hashlib.sha256(self.candidate.read_bytes()).hexdigest()
        self.board = {
            "model": preflight.EXPECTED_MODEL,
            "tryboot": 0,
            "kexec_pending": False,
        }

    def tearDown(self):
        self._temporary.cleanup()

    def validate(self, **overrides):
        arguments = {
            "firmware_dir": self.firmware,
            "expected_hashes": self.hashes,
            "candidate_path": self.candidate,
            "expected_candidate_size": self.candidate.stat().st_size,
            "expected_candidate_sha256": self.candidate_hash,
            "board_state": self.board,
        }
        arguments.update(overrides)
        return preflight.validate_preflight(**arguments)

    def assertRejected(self, message, **overrides):
        with self.assertRaisesRegex(preflight.PreflightError, message):
            self.validate(**overrides)

    def test_valid_snapshot(self):
        report = self.validate()
        self.assertEqual(report.candidate_size, self.candidate.stat().st_size)
        self.assertEqual(report.candidate_sha256, self.candidate_hash)
        self.assertEqual(
            tuple(name for name, _ in report.verified_hashes),
            preflight.BASELINE_FILENAMES,
        )

    def test_board_state_mapping_and_board_dataclass_are_supported(self):
        self.validate(board_state=preflight.BoardState(
            preflight.EXPECTED_MODEL, "0", "unavailable"
        ))
        self.validate(board_state={
            "model": preflight.EXPECTED_MODEL.encode("ascii") + b"\x00",
            "tryboot": b"\x00\x00\x00\x00",
            "kexec_pending": "unavailable",
        })

    def test_every_baseline_hash_is_required(self):
        for name in preflight.BASELINE_FILENAMES:
            with self.subTest(name=name):
                hashes = dict(self.hashes)
                del hashes[name]
                self.assertRejected("missing", expected_hashes=hashes)

    def test_extra_and_malformed_hashes_are_rejected(self):
        hashes = dict(self.hashes, autoboot_txt="0" * 64)
        self.assertRejected("unexpected", expected_hashes=hashes)
        hashes = dict(self.hashes, **{"kernel.img": "not-a-hash"})
        self.assertRejected("64 hexadecimal", expected_hashes=hashes)
        self.assertRejected("mapping", expected_hashes=[])

    def test_baseline_hash_mismatch_is_rejected(self):
        (self.firmware / "config.txt").write_bytes(b"drift\n")
        self.assertRejected("hash mismatch for config.txt")

    def test_missing_baseline_file_is_rejected(self):
        (self.firmware / "initramfs").unlink()
        self.assertRejected("does not exist")

    def test_candidate_size_hash_and_zero_length_are_checked(self):
        self.assertRejected("size mismatch", expected_candidate_size=1)
        self.assertRejected("hash mismatch", expected_candidate_sha256="0" * 64)
        self.assertRejected("positive integer", expected_candidate_size=0)
        self.candidate.write_bytes(b"")
        self.assertRejected("nonzero", expected_candidate_size=1)

    def test_retired_candidate_is_rejected(self):
        self.assertRejected(
            "retired",
            expected_candidate_sha256=preflight.RETIRED_CANDIDATE_SHA256,
        )
        original_hash_file = preflight._hash_regular_file

        def retired_digest(path, label):
            if Path(path) == self.candidate:
                return self.candidate.stat().st_size, preflight.RETIRED_CANDIDATE_SHA256
            return original_hash_file(path, label)

        with mock.patch.object(preflight, "_hash_regular_file", retired_digest):
            self.assertRejected("retired")

    def test_candidate_must_be_distinct_from_every_baseline_file(self):
        for name in preflight.BASELINE_FILENAMES:
            with self.subTest(name=name):
                self.assertRejected(
                    "distinct", candidate_path=self.firmware / name
                )

    def test_forbidden_firmware_entries_are_rejected(self):
        for name in preflight.FORBIDDEN_FIRMWARE_FILENAMES:
            with self.subTest(name=name):
                (self.firmware / name).write_bytes(b"unexpected")
                self.assertRejected("unexpected or reserved")
                (self.firmware / name).unlink()

    def test_unexpected_regular_firmware_file_is_allowed(self):
        (self.firmware / "README").write_bytes(b"snapshot metadata")
        self.validate()

    def test_symlinks_are_rejected_where_supported(self):
        (self.firmware / "kernel.img").unlink()
        try:
            os.symlink(self.candidate, self.firmware / "kernel.img")
        except (OSError, NotImplementedError) as exc:
            self.skipTest(f"symlinks unavailable: {exc}")
        self.assertRejected("symlink", expected_hashes=self.hashes)

    def test_candidate_symlink_is_rejected_where_supported(self):
        target = self.root / "target.img"
        target.write_bytes(self.candidate.read_bytes())
        self.candidate.unlink()
        try:
            os.symlink(target, self.candidate)
        except (OSError, NotImplementedError) as exc:
            self.skipTest(f"symlinks unavailable: {exc}")
        self.assertRejected("symlink")

    def test_non_regular_candidate_is_rejected(self):
        self.candidate.unlink()
        self.candidate.mkdir()
        self.assertRejected("regular file", expected_candidate_size=1)

    def test_board_model_tryboot_and_kexec_are_checked(self):
        for model in ("Raspberry Pi 4", "", None):
            with self.subTest(model=model):
                board = dict(self.board, model=model)
                self.assertRejected("model", board_state=board)
        for tryboot in (1, "1", b"\x00\x01", bytes(1), bytes(5), "", "not-a-number"):
            with self.subTest(tryboot=tryboot):
                board = dict(self.board, tryboot=tryboot)
                self.assertRejected("tryboot", board_state=board)
        for pending in (True, 1, "true", "pending"):
            with self.subTest(pending=pending):
                board = dict(self.board, kexec_pending=pending)
                self.assertRejected("kexec", board_state=board)
        for invalid in ("maybe", "none", None, -1, object()):
            with self.subTest(invalid=invalid):
                board = dict(self.board, kexec_pending=invalid)
                self.assertRejected("kexec_pending", board_state=board)

    def test_malformed_candidate_metadata_is_rejected(self):
        for size in (True, -1, 0, "12", None):
            with self.subTest(size=size):
                self.assertRejected(
                    "positive integer", expected_candidate_size=size
                )
        for digest in ("", "xyz", "0" * 63, 42):
            with self.subTest(digest=digest):
                self.assertRejected(
                    "64 hexadecimal", expected_candidate_sha256=digest
                )

    def test_candidate_cannot_use_reserved_name(self):
        reserved = self.root / "mt3b.new"
        reserved.write_bytes(self.candidate.read_bytes())
        self.assertRejected("forbidden", candidate_path=reserved)

    def test_candidate_outside_snapshot_must_not_alias_a_baseline_file(self):
        linked = self.root / "linked.img"
        os.link(self.firmware / "kernel.img", linked)
        self.assertRejected("distinct", candidate_path=linked)

    def test_candidate_cannot_already_be_in_firmware_directory(self):
        inside = self.firmware / "trial.img"
        inside.write_bytes(self.candidate.read_bytes())
        self.assertRejected("outside", candidate_path=inside)


if __name__ == "__main__":
    unittest.main()
