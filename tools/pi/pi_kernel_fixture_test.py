#!/usr/bin/env python3

from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

import pi_kernel_fixture as fixture
import pi_kernel_layout as layout
import pi_kernel_slots as slots
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from kernel_set import STATE_PATH, decode_state
from pi_kernel_install import PiKernelInstaller
from pi_kernel_install_test import MockDisk


class PiKernelFixtureTests(unittest.TestCase):
    def test_complete_sets_and_boot_state_are_consistent(self):
        files = fixture.fixture_files()
        self.assertEqual(len(files), 9)
        for folder in (layout.CURRENT, layout.FALLBACK):
            prefix = f"{layout.KERNEL_ROOT}/{folder}/"
            values = {
                name: data
                for path, data in files.items()
                if path.startswith(prefix)
                for name in [path[len(prefix):]]
            }
            layout.verify_set(values)
        self.assertEqual(decode_state(files[STATE_PATH]), slots.initial_state())
        self.assertEqual(len(files[STATE_PATH]), 512)

    def test_rust_source_is_deterministic_and_contains_both_folders(self):
        files = fixture.fixture_files()
        source = fixture.rust_source(files)
        self.assertEqual(source, fixture.rust_source(files))
        self.assertIn('RamEntry::directory("current"', source)
        self.assertIn('RamEntry::directory("fallback"', source)
        self.assertIn('RamEntry::file("kernel.sys"', source)
        self.assertIn('RamEntry::file("modules.yml"', source)
        self.assertIn('pub static FALLBACK_ROOT', source)
        self.assertIn(fixture.DEFAULT_CURRENT[0], source)
        self.assertIn(fixture.DEFAULT_FALLBACK[0], source)

    def test_mock_disk_exposes_the_same_fixture_to_existing_planners(self):
        files = fixture.fixture_files()
        disk = MockDisk()
        for folder in (layout.CURRENT, layout.FALLBACK):
            disk.seed(folder, {
                path.rsplit("/", 1)[1]: data
                for path, data in files.items()
                if path.startswith(f"{layout.KERNEL_ROOT}/{folder}/")
            })
        disk.files[STATE_PATH] = files[STATE_PATH]
        installer = PiKernelInstaller(disk)
        self.assertEqual(installer.read_set(layout.CURRENT)["kernel.sys"], fixture.DEFAULT_CURRENT[1])
        self.assertEqual(installer.read_set(layout.FALLBACK)["kernel.sys"], fixture.DEFAULT_FALLBACK[1])
        self.assertEqual(slots.SlotPlanner(disk).read(), slots.initial_state())

    def test_cli_lists_fixture_without_writing_files(self):
        output = StringIO()
        with redirect_stdout(output):
            self.assertEqual(fixture.main([]), 0)
        text = output.getvalue()
        self.assertIn(f"{layout.KERNEL_ROOT}/current/kernel.sys", text)
        self.assertIn(f"{layout.KERNEL_ROOT}/fallback/modules.yml", text)
        self.assertIn(STATE_PATH, text)


if __name__ == "__main__":
    unittest.main()
