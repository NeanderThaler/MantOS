import unittest

from tools.select_tests import ALL, select


class SelectTests(unittest.TestCase):
    def test_documentation_needs_only_its_checks(self):
        self.assertEqual(select(["#documentation/kernel.md", "README.md"]), ["docs"])

    def test_a_pc_kernel_change_leaves_the_pi_alone(self):
        self.assertEqual(
            select(["kernel/x64/src/kernel_reload.rs"]),
            ["docs", "unit", "pc-build", "pc-regression"],
        )

    def test_a_tablet_change_needs_no_emulator(self):
        self.assertEqual(select(["kernel/arm/rust/src/tab/charger.rs"]), ["docs", "unit", "pi-build"])

    def test_a_pi_driver_runs_its_emulated_group(self):
        self.assertEqual(
            select(["kernel\\arm\\rust\\src\\usb_storage.rs"]),
            ["docs", "unit", "pi-build", "pi-system", "pi-storage"],
        )

    def test_an_emulated_pc_check_brings_its_build(self):
        self.assertEqual(select(["tools/fetch_qemu_test.py"]), ["docs", "pc-build", "pc-http"])

    def test_an_unknown_path_runs_everything(self):
        for path in ("Makefile", ".github/workflows/tests.yml", "tools/run_tests.sh", "new/file"):
            self.assertEqual(select([path, "README.md"]), ALL, path)


if __name__ == "__main__":
    unittest.main()
