#!/usr/bin/env python3

import hashlib
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from pi_kernel_disk import Fat32Disk
from pi_kernel_install import InstallError, PiKernelInstaller
import pi_kernel_layout as layout


ROOT = Path(__file__).resolve().parents[1]


def make_layout(version):
    return layout.make_layout(
        (version + "-current", (version + " current kernel").encode(),
         {"a-module": (version + " current module").encode()}),
        (version + "-fallback", (version + " fallback kernel").encode(),
         {"a-module": (version + " fallback module").encode()}),
    )


class Fat32DiskTests(unittest.TestCase):
    def setUp(self):
        self.disk = Fat32Disk()
        self.disk.mkdir("/MantOS")
        self.disk.mkdir(layout.KERNEL_ROOT)

    def tearDown(self):
        self.disk.close()

    def test_real_installer_installs_and_verifies_both_sets(self):
        files = make_layout("disk")
        result = PiKernelInstaller(self.disk).install(files)
        self.assertEqual(result["current"]["version"], "disk-current")
        self.assertEqual(result["fallback"]["version"], "disk-fallback")
        installer = PiKernelInstaller(self.disk)
        for folder in (layout.CURRENT, layout.FALLBACK):
            installed = installer.read_set(folder)
            self.assertEqual(installed, files[folder])
            for name, value in files[folder].items():
                path = f"{layout.KERNEL_ROOT}/{folder}/{name}"
                self.assertEqual(self.disk.read(path), value)
                self.assertEqual(hashlib.sha256(self.disk.read(path)).digest(),
                                 hashlib.sha256(value).digest())

    def test_unsafe_paths_are_rejected_without_touching_host_files(self):
        outside = self.disk.image.parent / "outside"
        paths = (
            "../outside", "/../outside", "/MantOS/../../outside",
            "/MantOS\\outside", "relative", "/MantOS/", "/MantOS//current",
            "/MantOS:outside", "/MantOS/\x00",
        )
        for path in paths:
            with self.subTest(path=path):
                with self.assertRaises(ValueError):
                    self.disk.read(path)
                with self.assertRaises(ValueError):
                    self.disk.write(path, b"bad")
                with self.assertRaises(ValueError):
                    self.disk.delete(path)
                with self.assertRaises(ValueError):
                    self.disk.mkdir(path)
                with self.assertRaises(ValueError):
                    self.disk.rmdir(path)
        self.assertFalse(outside.exists())

    def test_installer_failure_rolls_back_real_fat_files(self):
        old = make_layout("old")
        PiKernelInstaller(self.disk).install(old)
        before = {
            path: self.disk.read(path)
            for folder in (layout.CURRENT, layout.FALLBACK)
            for path in (
                f"{layout.KERNEL_ROOT}/{folder}/{name}" for name in old[folder]
            )
        }
        original_write = self.disk.write
        failed = []

        def fail_once(path, value):
            if path == f"{layout.KERNEL_ROOT}/current/modules.yml" and not failed:
                failed.append(path)
                return False
            return original_write(path, value)

        self.disk.write = fail_once
        with self.assertRaisesRegex(InstallError, "cannot write target file"):
            PiKernelInstaller(self.disk).install(make_layout("new"), rotate_current=True)
        self.assertEqual(failed, [f"{layout.KERNEL_ROOT}/current/modules.yml"])
        for path, value in before.items():
            self.assertEqual(self.disk.read(path), value)
        for folder in (layout.CURRENT, layout.FALLBACK):
            PiKernelInstaller(self.disk).read_set(folder)

    def test_existing_image_is_never_formatted_or_replaced(self):
        (ROOT / "target").mkdir(exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=ROOT / "target", delete=False) as stream:
            image = Path(stream.name)
            stream.write(b"do not change")
        try:
            with self.assertRaisesRegex(ValueError, "refusing to overwrite"):
                Fat32Disk(image)
            self.assertEqual(image.read_bytes(), b"do not change")
        finally:
            image.unlink()


if __name__ == "__main__":
    unittest.main()
