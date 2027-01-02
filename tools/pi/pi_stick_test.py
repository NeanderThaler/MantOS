"""The emulated USB stick of the Pi's checks must not wait for the PC's disk."""

import importlib.util
import sys
import types
import unittest
from pathlib import Path
from unittest import mock

CHECK_SYSTEM = Path(__file__).resolve().parents[2] / "tools/checks/arm/check_system.py"


def load_check_system():
    """The check without the emulator libraries, which these tests do not need."""
    class Machine:
        def __init__(self, qemu, image, tree, card, directory, **options):
            self.options = options

    native = types.ModuleType("check_native_log")
    native.Machine = Machine
    native.ROOT = CHECK_SYSTEM.parents[3]
    native.PASSED = native.RETURN = native.TIMER = native.WATCHDOG_SECONDS = 0
    native.device_tree = lambda: b""
    probe = types.ModuleType("check_probe")
    probe.read_symbols = None
    selftest = types.ModuleType("check_selftest")
    selftest.patched = None
    spec = importlib.util.spec_from_file_location("check_system_under_test", CHECK_SYSTEM)
    module = importlib.util.module_from_spec(spec)
    with mock.patch.dict(sys.modules, {
        "check_native_log": native,
        "check_probe": probe,
        "check_selftest": selftest,
    }):
        spec.loader.exec_module(module)
    return module


class StickTest(unittest.TestCase):
    def test_flushes_of_the_stick_image_are_ignored(self):
        machine = load_check_system().System(
            "qemu", None, b"", Path("run"), storage=Path("stick.img"), card=False)
        extra = machine.options["extra"]
        drive = extra[extra.index("-drive") + 1].split(",")
        self.assertIn("id=stick", drive)
        self.assertIn("cache=unsafe", drive)
        self.assertEqual(drive[-1], "file=stick.img")


if __name__ == "__main__":
    unittest.main()
