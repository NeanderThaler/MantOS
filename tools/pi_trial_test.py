"""Offline transaction tests using disposable firmware snapshots only."""

import hashlib
import os
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import pi_preflight as pf
import pi_trial as trial


class TrialTests(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory(prefix="pi_trial_test_")
        self.addCleanup(fixture.cleanup)
        root = Path(fixture.name)
        self.fw = root / "firmware"
        self.fw.mkdir()
        for name in pf.BASELINE_FILENAMES:
            (self.fw / name).write_bytes(name.encode() + b"\n")
        self.alt = self.fw / "tryboot.txt"
        self.alt.write_bytes(b"[all]\nkernel=kernelpi.img\n")
        self.original = self.snapshot()
        self.hashes = {k: hashlib.sha256(v).hexdigest() for k, v in self.original.items()}
        self.candidate = root / "candidate.img"
        self.candidate.write_bytes(b"\0approved\r\n")
        self.size = self.candidate.stat().st_size
        self.digest = hashlib.sha256(self.candidate.read_bytes()).hexdigest()
        self.args = self.fw, self.hashes, self.size, self.digest
        self.board = pf.BoardState(pf.EXPECTED_MODEL, 0, False)

    def snapshot(self):
        return {p.name: p.read_bytes() for p in self.fw.iterdir()}

    def stage(self):
        trial.stage(self.fw, self.hashes, self.candidate, self.size, self.digest, self.board)

    def assertBlocked(self, *args):
        before = self.snapshot()
        for action in (trial.status, trial.restore):
            with self.assertRaises(pf.PreflightError):
                action(*args)
            self.assertEqual(self.snapshot(), before)

    def test_roundtrip(self):
        self.assertEqual(trial.status(*self.args), "baseline")
        self.stage()
        expected = dict(self.original)
        expected["mt3b.bak"] = expected["tryboot.txt"]
        expected["mt3b.img"] = self.candidate.read_bytes()
        expected["tryboot.txt"] = (
            b"[all]\narm_64bit=0\nauto_initramfs=0\nkernel_address=0x8000\nkernel=mt3b.img\n"
        )
        self.candidate.unlink()
        self.assertEqual(trial.status(*self.args), "staged")
        self.assertEqual(self.snapshot(), expected)
        trial.restore(*self.args)
        trial.restore(*self.args)
        self.assertEqual(self.snapshot(), self.original)

    def test_stage_requires_clean_preflight(self):
        self.board = pf.BoardState(pf.EXPECTED_MODEL, 1, False)
        with self.assertRaises(pf.PreflightError):
            self.stage()
        self.assertEqual(self.snapshot(), self.original)
        self.board = pf.BoardState(pf.EXPECTED_MODEL, 0, False)
        self.candidate.write_bytes(b"replaced")
        with self.assertRaises(pf.PreflightError):
            self.stage()
        self.assertEqual(self.snapshot(), self.original)

    def test_interrupted_before_either_switch(self):
        for restoring in (False, True):
            if restoring:
                self.stage()
            previous = self.alt.read_bytes()
            with mock.patch.object(os, "replace", side_effect=OSError("interrupted")):
                with self.assertRaises(pf.PreflightError):
                    if restoring:
                        trial.restore(*self.args)
                    else:
                        self.stage()
            before = self.snapshot()
            self.assertEqual(trial.status(*self.args), "partial")
            self.assertEqual(self.snapshot(), before)
            self.assertEqual(self.alt.read_bytes(), previous)
            trial.restore(*self.args)
            self.assertEqual(self.snapshot(), self.original)

    def test_copy_drift_prevents_switch(self):
        copy = trial.shutil.copyfileobj

        def drift(source, output):
            copy(source, output)
            (self.fw / "config.txt").write_bytes(b"changed")

        self.stage()
        with mock.patch.object(trial.shutil, "copyfileobj", drift):
            with self.assertRaises(pf.PreflightError):
                trial.restore(*self.args)
        self.assertEqual(self.alt.read_bytes(), trial.TRIAL_CONFIG)
        self.assertBlocked(*self.args)

    def test_interrupted_cleanup_leaves_linux_and_backup(self):
        self.stage()
        with mock.patch.object(Path, "unlink", side_effect=OSError("interrupted")):
            with self.assertRaises(pf.PreflightError):
                trial.restore(*self.args)
        self.assertEqual(self.alt.read_bytes(), self.original["tryboot.txt"])
        self.assertEqual(trial.status(*self.args), "partial")
        trial.restore(*self.args)
        self.assertEqual(self.snapshot(), self.original)

    def test_interruption_after_backup_and_unrecognized_short_write(self):
        with mock.patch.object(os, "fsync", side_effect=OSError("interrupted")):
            with self.assertRaises(pf.PreflightError):
                self.stage()
        self.assertEqual(trial.status(*self.args), "partial")
        trial.restore(*self.args)
        self.assertEqual(self.snapshot(), self.original)
        with mock.patch.object(trial.shutil, "copyfileobj", return_value=None):
            with self.assertRaises(pf.PreflightError):
                self.stage()
        self.assertEqual(self.alt.read_bytes(), self.original["tryboot.txt"])
        self.assertFalse((self.fw / "mt3b.img").exists())
        self.assertBlocked(*self.args)

    def test_snapshot_drift_blocks_restore(self):
        self.stage()
        for name in (*pf.BASELINE_FILENAMES, "mt3b.img", "mt3b.bak"):
            with self.subTest(name=name):
                path = self.fw / name
                saved = path.read_bytes()
                path.write_bytes(b"unknown")
                self.assertBlocked(*self.args)
                path.write_bytes(saved)
        (self.fw / "mt3b.bak").unlink()
        self.assertBlocked(*self.args)

    def test_invalid_or_different_approval_blocks_restore(self):
        self.stage()
        for size in (True, 0, "12", self.size + 1):
            self.assertBlocked(self.fw, self.hashes, size, self.digest)
        for digest in (None, "abc", "0" * 64, pf.RETIRED_CANDIDATE_SHA256):
            self.assertBlocked(self.fw, self.hashes, self.size, digest)

    def test_unrelated_and_case_collisions(self):
        for name in ("mt3b.bak", "MT3B.IMG", "mt3b.new", "autoboot.txt"):
            with self.subTest(name=name):
                path = self.fw / name
                path.write_bytes(b"not ours")
                with self.assertRaises(pf.PreflightError):
                    self.stage()
                self.assertBlocked(*self.args)
                path.unlink()
                self.assertEqual(self.snapshot(), self.original)

    def test_hard_links_rejected_even_if_bytes_match(self):
        link = self.fw.parent / "linked"
        os.link(self.alt, link)
        with self.assertRaises(pf.PreflightError):
            self.stage()
        self.assertEqual(self.snapshot(), self.original)
        link.unlink()
        self.stage()
        os.link(self.fw / "mt3b.bak", link)
        self.assertBlocked(*self.args)

    def test_symlink_rejected_even_if_bytes_match(self):
        self.stage()
        image = self.fw / "mt3b.img"
        image.unlink()
        try:
            image.symlink_to(self.candidate.absolute())
        except (OSError, NotImplementedError) as exc:
            self.skipTest(f"symlinks unavailable: {exc}")
        self.assertBlocked(*self.args)
        self.assertTrue(image.is_symlink())


if __name__ == "__main__":
    unittest.main()
