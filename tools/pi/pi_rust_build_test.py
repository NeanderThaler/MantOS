#!/usr/bin/env python3

import importlib.util
import os
from pathlib import Path
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("pi_rust_build", ROOT / "tools/build/arm_build.py")
build = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(build)


class PiRustBuildTests(unittest.TestCase):
    def test_desktop_has_an_explicit_three_section_image_limit(self):
        self.assertEqual(build.firmware_limit("mantos-system"), 2 << 20)
        self.assertEqual(build.firmware_limit("mantos-desktop"), 3 << 20)
        self.assertEqual(build.firmware_limit(None), 65536)
        self.assertEqual(build.firmware_limit(None, native_log=True), 262144)

    def test_desktop_program_selection_is_separate_from_status(self):
        status = build.program_names()
        desktop = build.program_names(desktop=True)
        self.assertIn("status", status)
        self.assertNotIn("desktop", status)
        self.assertEqual(
            set(desktop),
            {"desktop", "calculator", "explorer", "notepad", "taskmanager",
             "control-panel", "wifi", "msh", "hello", "load", "parent", "worker"},
        )
        self.assertNotIn("webserver", desktop)

    def test_desktop_settings_include_the_pc_desktop_configuration(self):
        with patch.dict(os.environ, {}, clear=True):
            status = build.settings_files("dhcp", None, None, ["/bin/status"])
            desktop = build.settings_files("dhcp", None, None, ["/bin/desktop"], desktop=True)
        self.assertNotIn("desktop.yml", status)
        self.assertEqual(
            desktop["desktop.yml"],
            (ROOT / "config/desktop.yml").read_text(encoding="utf-8"),
        )
        self.assertEqual(desktop["startup.yml"], "programs:\n  - /bin/desktop\n")


if __name__ == "__main__":
    unittest.main()
