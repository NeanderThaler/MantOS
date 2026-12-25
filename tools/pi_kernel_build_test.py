#!/usr/bin/env python3

import os
from pathlib import Path
import subprocess
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pi_kernel_build as build
import pi_kernel_layout as layout
from pi_kernel_install_test import MockDisk


class PiKernelBuildTests(unittest.TestCase):
    def test_system_build_requires_a_valid_password_before_compilation(self):
        script = Path(__file__).resolve().parents[1] / "kernel/arm/rust/build.py"
        for password in (None, "", "short", "x" * 129):
            with self.subTest(password=password):
                environment = os.environ.copy()
                environment.pop("MANTOS_PASSWORD", None)
                if password is not None:
                    environment["MANTOS_PASSWORD"] = password
                result = subprocess.run(
                    [sys.executable, str(script), "--system"],
                    env=environment, capture_output=True, text=True,
                )
                self.assertEqual(result.returncode, 2)
                self.assertIn("MANTOS_PASSWORD", result.stderr)
                self.assertNotIn("Traceback", result.stderr)
                self.assertNotIn("Compiling", result.stdout + result.stderr)

    def test_build_command_uses_existing_system_builder_arguments(self):
        command = build.build_command(
            script="build.py", seconds=0, address="dhcp", test_modules=True,
        )
        self.assertEqual(command[:2], ["python3", "build.py"])
        self.assertEqual(command[2:], [
            "--system", "--seconds", "0", "--address", "dhcp",
            "--gateway", "192.168.178.1", "--dns", "192.168.178.1",
            "--test-modules",
        ])
        self.assertNotIn("--test-modules", build.build_arguments(test_modules=False))

    def test_invalid_build_arguments_are_rejected_before_execution(self):
        for options in (
            {"seconds": 9}, {"seconds": 86401}, {"seconds": True},
            {"address": "192.168.178.36/33"}, {"gateway": "not-an-ip"},
            {"dns": "not-an-ip"},
        ):
            with self.subTest(options=options), self.assertRaises(build.PiKernelBuildError):
                build.build_arguments(**options)

    def test_artifacts_become_verified_current_and_fallback_disk_paths(self):
        artifacts = {
            "current-kernel": b"current kernel",
            "current-module": b"current module",
            "fallback-kernel": b"fallback kernel",
            "fallback-module": b"fallback module",
        }
        current = ("current-v1", "current-kernel", {"a-module": "current-module"})
        fallback = ("fallback-v1", "fallback-kernel", {"a-module": "fallback-module"})
        disk = MockDisk()
        result = build.install_artifacts(
            disk, current, fallback, read_file=lambda path: artifacts[path],
        )
        self.assertEqual(result["current"]["version"], "current-v1")
        self.assertEqual(result["fallback"]["version"], "fallback-v1")
        self.assertEqual(
            disk.files[f"{layout.KERNEL_ROOT}/current/a-module"], b"current module",
        )
        self.assertEqual(
            disk.files[f"{layout.KERNEL_ROOT}/fallback/kernel.sys"], b"fallback kernel",
        )
        expected = layout.disk_files(build.layout_from_artifacts(
            current, fallback, read_file=lambda path: artifacts[path],
        ))
        self.assertEqual(
            {path: disk.files[path] for path in expected}, expected,
        )

    def test_artifact_and_layout_errors_do_not_write(self):
        disk = MockDisk()
        current = ("current-v1", "missing", {})
        fallback = ("fallback-v1", "fallback", {})
        with self.assertRaisesRegex(build.PiKernelBuildError, "cannot read build artifact"):
            build.install_artifacts(disk, current, fallback, read_file=lambda path: (_ for _ in ()).throw(OSError("missing")))
        self.assertEqual(disk.writes, [])

        artifacts = {"current": b"kernel", "fallback": b"kernel"}
        current = ("current-v1", "current", {"Bad_Name": "current"})
        fallback = ("fallback-v1", "fallback", {})
        with self.assertRaises(layout.LayoutError):
            build.install_artifacts(
                disk, current, fallback, read_file=lambda path: artifacts[path],
            )
        self.assertEqual(disk.writes, [])

        with self.assertRaisesRegex(build.PiKernelBuildError, "missing or empty"):
            build.layout_from_artifacts(
                ("current-v1", "current", {}), fallback,
                read_file=lambda path: b"",
            )


if __name__ == "__main__":
    unittest.main()
