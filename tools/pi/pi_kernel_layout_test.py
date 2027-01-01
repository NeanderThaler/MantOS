#!/usr/bin/env python3

import hashlib
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pi_kernel_layout as layout
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from kernel_set import parse_list


class PiKernelLayoutTests(unittest.TestCase):
    def setUp(self):
        self.current_kernel = b"current kernel"
        self.fallback_kernel = b"fallback kernel"
        self.current_modules = {"z-module": b"z-current", "a-module": b"a-current"}
        self.fallback_modules = {"a-module": b"a-fallback"}
        self.files = layout.make_layout(
            ("current-v1", self.current_kernel, self.current_modules),
            ("fallback-v1", self.fallback_kernel, self.fallback_modules),
        )

    def test_layout_has_independent_verified_sets_and_pc_manifest(self):
        report = layout.verify_layout(self.files)
        self.assertEqual(report["current"]["version"], "current-v1")
        self.assertEqual(report["fallback"]["version"], "fallback-v1")
        self.assertEqual(set(self.files["current"]), {
            "kernel.sys", "set.yml", "modules.yml", "a-module", "z-module",
        })
        self.assertEqual(set(self.files["fallback"]), {
            "kernel.sys", "set.yml", "modules.yml", "a-module",
        })
        info = parse_list(self.files["current"]["set.yml"])
        self.assertEqual(info["size"], len(self.current_kernel))
        self.assertEqual(info["sha256"], hashlib.sha256(self.current_kernel).hexdigest())
        manifest = layout.parse_modules_manifest(self.files["current"]["modules.yml"])
        self.assertEqual(list(manifest["modules"]), ["a-module", "z-module"])
        self.assertEqual(manifest["version"], "current-v1")
        paths = layout.disk_files(self.files)
        self.assertIn("/MantOS/kernel/current/kernel.sys", paths)
        self.assertIn("/MantOS/kernel/fallback/a-module", paths)
        self.assertEqual(len(paths), 9)

    def test_every_kernel_and_module_checksum_is_enforced(self):
        for folder, name in (
            ("current", "kernel.sys"),
            ("current", "a-module"),
            ("fallback", "kernel.sys"),
            ("fallback", "a-module"),
        ):
            with self.subTest(folder=folder, name=name):
                files = {key: dict(value) for key, value in self.files.items()}
                damaged = bytearray(files[folder][name])
                damaged[0] ^= 1
                files[folder][name] = bytes(damaged)
                with self.assertRaisesRegex(layout.LayoutError, "checksum"):
                    layout.verify_set(files[folder])

    def test_missing_unexpected_and_mismatched_files_are_rejected(self):
        files = dict(self.files["current"])
        del files["modules.yml"]
        with self.assertRaisesRegex(layout.LayoutError, "missing set files"):
            layout.verify_set(files)

        files = dict(self.files["current"])
        files["unexpected"] = b"not in manifest"
        with self.assertRaisesRegex(layout.LayoutError, "unexpected"):
            layout.verify_set(files)

        files = dict(self.files["current"])
        files["set.yml"] = files["set.yml"].replace(b"current-v1", b"other-v1")
        with self.assertRaisesRegex(layout.LayoutError, "versions differ"):
            layout.verify_set(files)

    def test_invalid_names_versions_and_duplicate_entries_are_rejected(self):
        with self.assertRaises(layout.LayoutError):
            layout.make_layout(
                ("bad:version", self.current_kernel, self.current_modules),
                ("fallback-v1", self.fallback_kernel, self.fallback_modules),
            )
        for name in ("Bad_Name", "-module"):
            with self.subTest(name=name), self.assertRaises(layout.LayoutError):
                layout.make_layout(
                    ("current-v1", self.current_kernel, {name: b"module"}),
                    ("fallback-v1", self.fallback_kernel, self.fallback_modules),
                )
        manifest = self.files["current"]["modules.yml"]
        entry = manifest.split(b"modules:\n", 1)[1].split(b"  z-module:", 1)[0]
        with self.assertRaises(layout.LayoutError):
            layout.parse_modules_manifest(manifest + entry)


if __name__ == "__main__":
    unittest.main()
