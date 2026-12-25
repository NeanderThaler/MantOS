#!/usr/bin/env python3

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pi_kernel_install as install
import pi_kernel_layout as layout


class MockDisk:
    def __init__(self, root=True):
        self.directories = {layout.KERNEL_ROOT} if root else set()
        self.files = {}
        self.writes = []
        self.fail_mkdir = set()
        self.fail_write = set()
        self.fail_write_once = set()
        self.fail_delete = set()
        self.fail_rmdir = set()

    def is_directory(self, path):
        return path in self.directories

    def mkdir(self, path):
        if path in self.fail_mkdir:
            return False
        self.directories.add(path)
        return True

    def read(self, path):
        return self.files.get(path)

    def write(self, path, value):
        if path in self.fail_write or path in self.fail_write_once:
            self.fail_write_once.discard(path)
            return False
        self.files[path] = bytes(value)
        self.writes.append(path)
        return True

    def delete(self, path):
        if path in self.fail_delete:
            return False
        self.files.pop(path, None)
        return True

    def rmdir(self, path):
        if path in self.fail_rmdir:
            return False
        prefix = path + "/"
        if any(name.startswith(prefix) for name in self.files):
            return False
        self.directories.discard(path)
        return True

    def seed(self, folder, files):
        self.directories.add(f"{layout.KERNEL_ROOT}/{folder}")
        for name, value in files.items():
            self.files[f"{layout.KERNEL_ROOT}/{folder}/{name}"] = bytes(value)


def make_layout(version="new"):
    return layout.make_layout(
        (version + "-current", b"new current kernel", {"a-module": b"new current module"}),
        (version + "-fallback", b"new fallback kernel", {"a-module": b"new fallback module"}),
    )


class PiKernelInstallTests(unittest.TestCase):
    def test_paths_and_supplied_fallback_without_rotation(self):
        disk = MockDisk()
        files = make_layout()
        old_current = make_layout("old")
        disk.seed(layout.CURRENT, old_current[layout.CURRENT])
        result = install.PiKernelInstaller(disk).install(files)
        self.assertEqual(result["current"]["version"], "new-current")
        self.assertEqual(result["fallback"]["version"], "new-fallback")
        self.assertEqual(
            disk.files[f"{layout.KERNEL_ROOT}/current/kernel.sys"],
            b"new current kernel",
        )
        self.assertEqual(
            disk.files[f"{layout.KERNEL_ROOT}/fallback/kernel.sys"],
            b"new fallback kernel",
        )
        self.assertNotIn(f"{layout.KERNEL_ROOT}/boot.st8", disk.files)
        self.assertEqual(len(disk.writes), 8)

    def test_rotation_uses_valid_old_current_and_missing_current_uses_supplied(self):
        disk = MockDisk()
        old = make_layout("old")
        disk.seed(layout.CURRENT, old[layout.CURRENT])
        new = make_layout("new")
        install.PiKernelInstaller(disk).install(new, rotate_current=True)
        self.assertEqual(
            disk.files[f"{layout.KERNEL_ROOT}/fallback/kernel.sys"],
            b"new current kernel",
        )
        self.assertEqual(
            disk.files[f"{layout.KERNEL_ROOT}/fallback/a-module"],
            b"new current module",
        )

        empty = MockDisk()
        install.PiKernelInstaller(empty).install(new, rotate_current=True)
        self.assertEqual(
            empty.files[f"{layout.KERNEL_ROOT}/fallback/kernel.sys"],
            b"new fallback kernel",
        )

    def test_input_and_target_manifest_errors_do_not_write(self):
        disk = MockDisk()
        files = make_layout()
        files[layout.CURRENT]["kernel.sys"] += b"damage"
        with self.assertRaises(layout.LayoutError):
            install.PiKernelInstaller(disk).install(files)
        self.assertEqual(disk.writes, [])

        disk = MockDisk()
        old = make_layout("old")
        disk.seed(layout.CURRENT, old[layout.CURRENT])
        disk.files[f"{layout.KERNEL_ROOT}/current/kernel.sys"] = b"damaged"
        with self.assertRaises(layout.LayoutError):
            install.PiKernelInstaller(disk).install(make_layout(), rotate_current=True)
        self.assertEqual(disk.writes, [])

        disk = MockDisk()
        disk.seed(layout.CURRENT, old[layout.CURRENT])
        disk.files[f"{layout.KERNEL_ROOT}/current/modules.yml"] = b"not a manifest"
        with self.assertRaises(layout.LayoutError):
            install.PiKernelInstaller(disk).install(make_layout(), rotate_current=True)
        self.assertEqual(disk.writes, [])

    def test_missing_root_and_target_failures_are_reported(self):
        with self.assertRaisesRegex(install.InstallError, "missing target directory"):
            install.PiKernelInstaller(MockDisk(root=False)).install(make_layout())

        disk = MockDisk()
        disk.fail_mkdir.add(f"{layout.KERNEL_ROOT}/fallback")
        with self.assertRaisesRegex(install.InstallError, "cannot create|missing target directory"):
            install.PiKernelInstaller(disk).install(make_layout())
        self.assertEqual(disk.writes, [])

        disk = MockDisk()
        disk.fail_write_once.add(f"{layout.KERNEL_ROOT}/current/set.yml")
        with self.assertRaisesRegex(install.InstallError, "cannot write target file"):
            install.PiKernelInstaller(disk).install(make_layout())
        self.assertEqual(disk.files, {})
        self.assertEqual(disk.directories, {layout.KERNEL_ROOT})

    def test_write_failure_restores_old_current_and_fallback(self):
        disk = MockDisk()
        old = make_layout("old")
        disk.seed(layout.CURRENT, old[layout.CURRENT])
        disk.seed(layout.FALLBACK, old[layout.FALLBACK])
        before = dict(disk.files)
        disk.fail_write_once.add(f"{layout.KERNEL_ROOT}/current/modules.yml")

        with self.assertRaisesRegex(install.InstallError, "cannot write target file"):
            install.PiKernelInstaller(disk).install(make_layout(), rotate_current=True)

        self.assertEqual(disk.files, before)
        layout.verify_set({
            name: disk.files[f"{layout.KERNEL_ROOT}/current/{name}"]
            for name in old[layout.CURRENT]
        })
        layout.verify_set({
            name: disk.files[f"{layout.KERNEL_ROOT}/fallback/{name}"]
            for name in old[layout.FALLBACK]
        })

    def test_restore_readback_mismatch_is_reported(self):
        class BadRestoreDisk(MockDisk):
            def write(self, path, value):
                if path.endswith("/current/kernel.sys") and value == b"new current kernel":
                    return super().write(path, b"corrupt")
                return super().write(path, value)

        disk = BadRestoreDisk()
        old = make_layout("old")
        disk.seed(layout.CURRENT, old[layout.CURRENT])
        disk.fail_write_once.add(f"{layout.KERNEL_ROOT}/current/modules.yml")
        with self.assertRaisesRegex(install.InstallError, "rollback incomplete"):
            install.PiKernelInstaller(disk).install(make_layout(), rotate_current=True)

    def test_rollback_failure_is_reported_not_accepted(self):
        disk = MockDisk()
        disk.fail_write_once.add(f"{layout.KERNEL_ROOT}/current/kernel.sys")
        disk.fail_delete.add(f"{layout.KERNEL_ROOT}/current/a-module")

        with self.assertRaisesRegex(install.InstallError, "rollback incomplete"):
            install.PiKernelInstaller(disk).install(make_layout())
        self.assertIn(f"{layout.KERNEL_ROOT}/current/a-module", disk.files)


if __name__ == "__main__":
    unittest.main()
