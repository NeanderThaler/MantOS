#!/usr/bin/env python3
"""Cross-check MantOS YAML examples with an independent YAML parser."""

import importlib.util
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
try:
    import yaml
except ImportError:
    yaml = None

spec = importlib.util.spec_from_file_location("arm_build", ROOT / "kernel/arm/rust/build.py")
arm_build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(arm_build)


@unittest.skipIf(yaml is None, "PyYAML is not installed")
class ConfigurationTest(unittest.TestCase):
    def test_examples_and_generated_files_have_expected_values(self):
        examples = {
            path.name: yaml.safe_load(path.read_text())
            for path in (ROOT / "config").glob("*.yml")
        }
        generated = {
            name: yaml.safe_load(content)
            for name, content in arm_build.configuration_files(
                "192.168.178.36/24", "192.168.178.1", "192.168.178.1"
            ).items()
        }
        self.assertEqual(examples["keyboard.yml"], generated["keyboard.yml"])
        self.assertEqual(examples["startup.yml"]["programs"],
                         ["/bin/webserver", "/bin/telnetd"])
        self.assertEqual(generated["startup.yml"]["programs"],
                         ["/bin/status", "/bin/webserver", "/bin/telnetd"])
        self.assertEqual(generated["network.yml"], {
            "address": "192.168.178.36/24",
            "gateway": "192.168.178.1",
            "dns": "192.168.178.1",
        })
        self.assertEqual(examples["network.yml"]["fallback"], "10.0.2.15/24")
        self.assertEqual(examples["desktop.yml"]["screen"], {
            "width": 1920, "height": 1080,
        })


if __name__ == "__main__":
    unittest.main()
